//! Signed-in devices: tokens and the cookie, who signed one in and who is watching, the guards every
//! route takes, and the list of devices.

use std::{net::IpAddr, ops::Deref};

use axum::{
    Json,
    extract::{FromRequestParts, Request, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{AUTHORIZATION, COOKIE, HeaderName, ORIGIN},
        request::Parts,
    },
    response::{IntoResponse, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use data_encoding::BASE64URL_NOPAD;
use secrecy::ExposeSecret;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use tower_http::csrf::{CsrfLayer, ProtectionError};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Household},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id},
    clock::{DAY, HOUR, MINUTE},
    db::random,
    logging::Secret,
    tries,
    visitor::Visitor,
};

const UNUSED: i64 = 90 * DAY;
const LONGEST: i64 = 365 * DAY;
/// So long unused, and a grown-up's profile on a household's device goes back to the picker.
const PROFILE_UNUSED: i64 = 4 * HOUR;
const PASSWORD_COUNTS_FOR: i64 = 15 * MINUTE;
const SEC_FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");
/// The `switch_number` of the screen a request comes from.
pub const SWITCH_NUMBER: HeaderName = HeaderName::from_static("rustfin-switch-number");
/// There, with any value, when the app made the request by itself and nobody pressed anything.
pub const BACKGROUND: HeaderName = HeaderName::from_static("rustfin-background");

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(my_devices))
        .routes(routes!(sign_out_my_device))
        .routes(routes!(all_devices))
        .routes(routes!(sign_out_any_device))
}

pub type TokenHash = [u8; 32];

/// The start of a sign-in's token.
pub const SESSION_TOKEN: &str = "rf_s_";

/// `prefix` says what kind of token it is, in the form the log knows: `rf_<letter>_`.
pub fn new_token(prefix: &str) -> (Secret, TokenHash) {
    let token = format!("{prefix}{}", BASE64URL_NOPAD.encode(&random::<32>()));
    let hash = Sha256::digest(&token).into();
    (token.into(), hash)
}

/// A sign-in or an API key, as the database had it when the request came. Two people are behind it: who
/// signed the device in, and who is watching. They are the same, except on a household's device.
#[derive(Clone)]
pub struct Session {
    /// The public ID of this sign-in, or of the API key.
    pub id: String,
    pub token_hash: TokenHash,
    pub address: IpAddr,
    /// The household that signed this device in. None: one person did, or it is an API key.
    pub household: Option<Household>,
    /// Who is watching. Everything counts as asked by them, and never by the household. None: the
    /// household's device shows the picker.
    pub person: Option<Account>,
    /// None for an API key.
    pub switch_number: Option<i64>,
    /// None for an API key: nobody typed a password for it. Zero after a switch.
    confirmed_at: Option<i64>,
    /// None: never.
    used_at: Option<i64>,
    /// Someone's profile was unused for too long. `person` is none already, but not in the database.
    is_left: bool,
}

/// Someone who is signed in, or who is watching on a household's device. A route that only needs that
/// takes this. An admin route takes `Admin` or `ConfirmedAdmin`.
#[derive(Clone)]
pub struct SignedIn {
    pub account: Account,
    pub session: Session,
}

/// Any sign-in and any API key, also a household's device that shows the picker or got another
/// person since its screen was loaded. Only for asking who is there, and for signing out.
pub struct Anyone(pub Session);

/// Whoever is watching right now, and API keys, for a picture in a page: browsers send no header of ours with
/// that. It never counts as use, because the page can be one that is out of date.
pub struct Viewer(pub SignedIn);

/// As `OrKey<SignedIn>`, for what a player sends by itself. It never counts as use, or a player that nobody closed
/// would keep a profile open for ever.
pub struct ByItself(pub SignedIn);

/// A device that a household signed in, whoever is watching, and also when nobody is.
pub struct OnHousehold {
    pub session: Session,
    pub household: Household,
}

/// An admin.
pub struct Admin(SignedIn);

/// Lets API keys in too: `OrKey<SignedIn>` or `OrKey<Admin>`. Of the other guards only `Viewer`, `ByItself` and `Anyone`
/// do, so a route is closed to keys unless it says one of these. There is none for the guards that ask for a password.
pub struct OrKey<G>(pub G);

/// Someone who typed their own password on this device in the last 15 minutes.
pub struct Confirmed(SignedIn);

/// An admin who typed their own password on this device in the last 15 minutes. For accounts,
/// rights and everything about security.
pub struct ConfirmedAdmin(Admin);

impl Deref for Admin {
    type Target = SignedIn;

    fn deref(&self) -> &SignedIn {
        &self.0
    }
}

impl Deref for Confirmed {
    type Target = SignedIn;

    fn deref(&self) -> &SignedIn {
        &self.0
    }
}

impl Deref for ConfirmedAdmin {
    type Target = SignedIn;

    fn deref(&self) -> &SignedIn {
        &self.0
    }
}

/// Finds whose request this is. `from_any_screen`: also when it doesn't say who its screen showed, or
/// shows someone who isn't watching any more.
async fn load(parts: &mut Parts, app: &App, from_any_screen: bool) -> Result<Session, Response> {
    let visitor = Visitor::from_request_parts(parts, app)
        .await
        .map_err(IntoResponse::into_response)?;
    let session = async {
        let hash = sent_token(&parts.headers, &visitor).ok_or_else(not_signed_in)?;
        let now = app.clock.now();
        let find = async || {
            let found = find(&mut *app.db.acquire().await?, &hash, visitor.address, now).await?;
            found.ok_or_else(not_signed_in)
        };
        let mut session = find().await?;
        if session.is_left {
            // The number: someone can have opened a profile since it was read.
            sqlx::query(
                "UPDATE sessions SET watching_id = NULL WHERE id = ? AND switch_number = ?",
            )
            .bind(&session.id)
            .bind(session.switch_number)
            .execute(&app.db)
            .await?;
            session = find().await?;
        }
        // First, so a screen that is out of date doesn't keep someone else's profile open.
        if !from_any_screen {
            session.check_number(parts.headers.get(SWITCH_NUMBER))?;
        }
        if session.is_key() || !parts.headers.contains_key(BACKGROUND) {
            session.save_use(app, now).await?;
        }
        Ok(session)
    };
    session.await.map_err(Failure::into_response)
}

impl FromRequestParts<App> for Anyone {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        load(parts, app, true).await.map(Self)
    }
}

impl FromRequestParts<App> for Viewer {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        parts
            .headers
            .insert(BACKGROUND, HeaderValue::from_static("1"));
        let session = load(parts, app, true).await?;
        let person = session.into_person().map_err(Failure::into_response)?;
        Ok(Self(person))
    }
}

impl FromRequestParts<App> for OnHousehold {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let session = load(parts, app, false).await?;
        let Some(household) = session.household.clone() else {
            let failure = Failure::from(ErrorCode::Forbidden)
                .message("Only a device that is signed in with a household has profiles.");
            return Err(failure.into_response());
        };
        Ok(Self { session, household })
    }
}

impl FromRequestParts<App> for OrKey<SignedIn> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let session = load(parts, app, false).await?;
        let person = session.into_person().map_err(Failure::into_response)?;
        Ok(Self(person))
    }
}

impl FromRequestParts<App> for ByItself {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        parts
            .headers
            .insert(BACKGROUND, HeaderValue::from_static("1"));
        let OrKey(by) = OrKey::<SignedIn>::from_request_parts(parts, app).await?;
        Ok(Self(by))
    }
}

impl FromRequestParts<App> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let OrKey(by) = OrKey::<Self>::from_request_parts(parts, app).await?;
        by.session.refuse_key().map_err(Failure::into_response)?;
        Ok(by)
    }
}

impl FromRequestParts<App> for OrKey<Admin> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let OrKey(by) = OrKey::<SignedIn>::from_request_parts(parts, app).await?;
        by.admin().map(Self).map_err(Failure::into_response)
    }
}

impl FromRequestParts<App> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let by = SignedIn::from_request_parts(parts, app).await?;
        by.admin().map_err(Failure::into_response)
    }
}

impl FromRequestParts<App> for Confirmed {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let by = SignedIn::from_request_parts(parts, app).await?;
        by.typed_password(app).map_err(Failure::into_response)?;
        Ok(Self(by))
    }
}

impl FromRequestParts<App> for ConfirmedAdmin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Response> {
        let admin = Admin::from_request_parts(parts, app).await?;
        admin.typed_password(app).map_err(Failure::into_response)?;
        Ok(Self(admin))
    }
}

impl Session {
    pub fn is_key(&self) -> bool {
        self.confirmed_at.is_none()
    }

    pub fn refuse_key(&self) -> Result<(), Failure> {
        if self.is_key() {
            return Err(Failure::from(ErrorCode::Forbidden)
                .message("An API key can't do this. Sign in to do it."));
        }
        Ok(())
    }

    /// For a household's device: a kids' profile is open on it. Worked out every time, and never saved:
    /// the rating cap can change while the profile is open.
    pub fn is_locked(&self) -> bool {
        let cap = self.person.as_ref().and_then(|person| person.rating_cap);
        cap.is_some()
    }

    fn into_person(self) -> Result<SignedIn, Failure> {
        let account = self.person.clone().ok_or_else(|| {
            Failure::from(ErrorCode::ProfileNeeded).message("Pick who is watching first.")
        })?;
        Ok(SignedIn {
            account,
            session: self,
        })
    }

    /// `sent`: the number of the screen the request came from. Only a household's device has to send it.
    fn check_number(&self, sent: Option<&HeaderValue>) -> Result<(), Failure> {
        let is_right = match (sent, self.switch_number) {
            (None, _) => self.household.is_none(),
            (Some(sent), Some(number)) => sent.as_bytes() == number.to_string().as_bytes(),
            (Some(_), None) => false,
        };
        if is_right {
            Ok(())
        } else {
            Err(profile_changed())
        }
    }

    async fn save_use(&self, app: &App, now: i64) -> sqlx::Result<()> {
        // A household's more often: a profile must not close 4 hours after a use that wasn't written.
        let every = if self.household.is_some() {
            MINUTE
        } else {
            HOUR
        };
        // Also when it is in the future, after the clock was set back.
        if self
            .used_at
            .is_some_and(|at| (0..every).contains(&(now - at)))
        {
            return Ok(());
        }
        let query = if self.is_key() {
            sqlx::query("UPDATE api_keys SET used_at = ? WHERE id = ?").bind(now)
        } else {
            sqlx::query("UPDATE sessions SET used_at = ?, network = ? WHERE id = ?")
                .bind(now)
                .bind(tries::network(self.address))
        };
        query.bind(&self.id).execute(&app.db).await?;
        Ok(())
    }

    /// Looks again, and refuses if this sign-in has ended or someone else is watching by now.
    pub async fn again(&self, db: &mut SqliteConnection, now: i64) -> Result<Self, Failure> {
        let found = find(db, &self.token_hash, self.address, now).await?;
        let session = found.ok_or_else(not_signed_in)?;
        if session.is_left || session.switch_number != self.switch_number {
            return Err(profile_changed());
        }
        Ok(session)
    }

    /// Opens someone's profile on this household's device, or the picker. Whoever may do that was
    /// checked in the same write. The device gets a new token with it, because rights can go up.
    pub async fn switch(
        &self,
        db: &mut SqliteConnection,
        to: Option<&str>,
        typed_password: bool,
        now: i64,
    ) -> Result<(Secret, Self), Failure> {
        let (token, hash) = new_token(SESSION_TOKEN);
        sqlx::query(
            "UPDATE sessions SET watching_id = ?, old_token_hash = token_hash, token_hash = ?, used_at = ?
             WHERE id = ?",
        )
        .bind(to)
        .bind(&hash[..])
        .bind(now)
        .bind(&self.id)
        .execute(&mut *db)
        .await?;
        if typed_password {
            // Not in the write above: there a trigger clears it.
            sqlx::query("UPDATE sessions SET confirmed_at = ? WHERE id = ?")
                .bind(now)
                .bind(&self.id)
                .execute(&mut *db)
                .await?;
        }
        let session = find(db, &hash, self.address, now).await?;
        Ok((token, session.ok_or_else(not_signed_in)?))
    }
}

impl SignedIn {
    fn admin(self) -> Result<Admin, Failure> {
        if !self.account.is_admin() {
            return Err(admins_only());
        }
        Ok(Admin(self))
    }

    fn typed_password(&self, app: &App) -> Result<(), Failure> {
        let ago = self.session.confirmed_at.map(|at| app.clock.now() - at);
        // Also not after the clock was set back: a time in the future says nothing.
        if !ago.is_some_and(|ago| (0..PASSWORD_COUNTS_FOR).contains(&ago)) {
            return Err(Failure::from(ErrorCode::PasswordNeeded)
                .message("Type your own password again to do this."));
        }
        Ok(())
    }

    /// Looks again: the person as they are now, or a refusal if this sign-in has ended or someone
    /// else is watching.
    pub async fn again(&self, db: &mut SqliteConnection, now: i64) -> Result<Self, Failure> {
        self.session.again(db, now).await?.into_person()
    }
}

pub fn not_signed_in() -> Failure {
    Failure::from(ErrorCode::Unauthorized).message("Sign in first.")
}

fn profile_changed() -> Failure {
    Failure::from(ErrorCode::ProfileChanged)
        .message("Someone else may be watching on this device by now. Load this again.")
}

pub fn admins_only() -> Failure {
    Failure::from(ErrorCode::Forbidden).message("Only an admin can do this.")
}

#[derive(FromRow)]
struct Row {
    id: String,
    account_id: String,
    watching_id: Option<String>,
    switch_number: Option<i64>,
    confirmed_at: Option<i64>,
    used_at: Option<i64>,
    is_old: bool,
}

/// The sign-in or API key this token belongs to. None when it has ended or the account that signed in
/// is off.
pub async fn find(
    db: &mut SqliteConnection,
    token_hash: &TokenHash,
    address: IpAddr,
    now: i64,
) -> Result<Option<Session>, Failure> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, account_id, watching_id, switch_number, confirmed_at, used_at,
             token_hash <> ?1 AS is_old
         FROM sessions
         WHERE (token_hash = ?1 OR old_token_hash = ?1) AND used_at > ?2 AND created_at > ?3
         UNION ALL
         SELECT id, account_id, NULL, NULL, NULL, used_at, FALSE FROM api_keys WHERE token_hash = ?1",
    )
    .bind(&token_hash[..])
    .bind(now - UNUSED)
    .bind(now - LONGEST)
    .fetch_optional(&mut *db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let is_on = |account: &Account| account.off.is_empty();
    let is_key = row.confirmed_at.is_none();
    let signed_in = accounts::find(db, &row.account_id).await?;
    let signed_in = signed_in.filter(|who| is_on(who) && (who.has_password || !is_key));
    let Some(signed_in) = signed_in else {
        return Ok(None);
    };
    if row.is_old {
        return Err(profile_changed());
    }
    let (household, mut person) = if signed_in.role.is_some() {
        (None, Some(signed_in))
    } else {
        let watching = match &row.watching_id {
            Some(id) => accounts::find(db, id).await?.filter(is_on),
            None => None,
        };
        (Some(signed_in.into()), watching)
    };
    let is_unused = row.used_at.is_some_and(|at| now - at >= PROFILE_UNUSED);
    let is_left = household.is_some()
        && is_unused
        && person
            .as_ref()
            .is_some_and(|person| person.rating_cap.is_none());
    if is_left {
        person = None;
    }
    Ok(Some(Session {
        id: row.id,
        token_hash: *token_hash,
        address,
        household,
        person,
        switch_number: row.switch_number,
        confirmed_at: row.confirmed_at,
        used_at: row.used_at,
        is_left,
    }))
}

/// For a video pass, by the public ID of the sign-in or API key: its switch number, which a key has none
/// of. None: it has ended.
pub async fn switch_number(
    db: &mut SqliteConnection,
    id: &str,
    now: i64,
) -> sqlx::Result<Option<Option<i64>>> {
    sqlx::query_scalar(
        "SELECT switch_number FROM sessions WHERE id = ?1 AND used_at > ?2 AND created_at > ?3
         UNION ALL SELECT NULL FROM api_keys WHERE id = ?1",
    )
    .bind(id)
    .bind(now - UNUSED)
    .bind(now - LONGEST)
    .fetch_optional(db)
    .await
}

/// Playing counts as use of the profile it was started from, so that doesn't close during a film. Only on
/// a household's device: no other has a profile that closes.
pub async fn save_watching(
    db: &mut SqliteConnection,
    id: &str,
    switch_number: Option<i64>,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET used_at = ? WHERE id = ? AND switch_number = ? AND watching_id IS NOT NULL",
    )
    .bind(now)
    .bind(id)
    .bind(switch_number)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn remove_ended(db: &SqlitePool, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sessions WHERE used_at <= ? OR created_at <= ?")
        .bind(now - UNUSED)
        .bind(now - LONGEST)
        .execute(db)
        .await?;
    Ok(())
}

fn sent_token(headers: &HeaderMap, visitor: &Visitor) -> Option<TokenHash> {
    if let Some(header) = headers.get(AUTHORIZATION) {
        let (scheme, token) = header.to_str().ok()?.split_once(' ')?;
        let is_bearer = scheme.eq_ignore_ascii_case("bearer");
        return is_bearer.then(|| Sha256::digest(token.trim()).into());
    }
    let jar = CookieJar::from_headers(headers);
    let cookie = jar.get(cookie_name(visitor.https))?;
    Some(Sha256::digest(cookie.value()).into())
}

/// Browsers drop a `Secure` cookie on plain `http://`, and `__Host-` ones too. So there are two.
fn cookie_name(https: bool) -> &'static str {
    if https {
        "__Host-rustfin"
    } else {
        "rustfin_http"
    }
}

/// Signs this browser in for as long as a sign-in can last.
pub fn cookie(token: &Secret, https: bool) -> CookieJar {
    #[expect(clippy::disallowed_methods, reason = "this is how the browser gets it")]
    let token = token.expose_secret().to_owned();
    set_cookie(token, https, LONGEST / DAY)
}

pub fn no_cookie(https: bool) -> CookieJar {
    set_cookie(String::new(), https, 0)
}

fn set_cookie(value: String, https: bool, days: i64) -> CookieJar {
    let cookie = Cookie::build((cookie_name(https), value))
        .http_only(true)
        .same_site(SameSite::Strict)
        .path("/")
        .secure(https)
        .max_age(time::Duration::days(days));
    CookieJar::new().add(cookie)
}

/// An app on another address sends a token, and its requests are no forgeries: no other website can
/// know the token. So what the browser adds must not get it refused, and must not sign it in either.
pub async fn a_token_hides_the_cookie(mut request: Request) -> Request {
    let headers = request.headers_mut();
    if headers.contains_key(AUTHORIZATION) {
        for name in [COOKIE, ORIGIN, SEC_FETCH_SITE] {
            headers.remove(name);
        }
    }
    request
}

type Refuse = fn(ProtectionError) -> Response;

/// Refuses a change that another website made the browser send, cookie and all.
pub fn only_from_our_pages(public_address: Option<&str>) -> CsrfLayer<Refuse> {
    let layer = CsrfLayer::new()
        // It never reads or sets a cookie, and apps in a web view call it from odd addresses.
        .with_insecure_bypass(|_, address| address.path() == "/tokens");
    let layer = match public_address {
        // For a proxy that changes `Host`: then our own page looks like another website.
        Some(address) => layer
            .add_trusted_origin(address)
            .expect("the settings only take a website's exact address"),
        None => layer,
    };
    layer.with_rejection_response(|_| {
        Failure::from(ErrorCode::Forbidden)
            .message("This change came from another website. If it came from Rustfin's own page, set http.public_address to the address you use.")
            .into_response()
    })
}

/// A name a person knows the device by, from the browser's or app's User-Agent.
pub fn device_name(user_agent: Option<&str>) -> String {
    // In this order: Edge and Opera also say Chrome, and Chrome also says Safari.
    const BROWSERS: [(&str, &str); 7] = [
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ];
    // Phones and tablets first: they also name the system theirs comes from.
    const SYSTEMS: [(&str, &str); 7] = [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("CrOS", "ChromeOS"),
        ("Linux", "Linux"),
    ];
    let agent = user_agent.unwrap_or_default();
    let known = |list: [(&str, &'static str); 7]| {
        let found = list.into_iter().find(|(mark, _)| agent.contains(mark));
        found.map(|(_, name)| name)
    };
    match (known(BROWSERS), known(SYSTEMS)) {
        (Some(browser), Some(system)) => format!("{browser} on {system}"),
        (Some(name), None) => name.to_owned(),
        // An app: the first word, without its version.
        _ => {
            let app = agent.split(['/', ' ']).next().unwrap_or_default();
            let app: String = app.chars().take(40).collect();
            if app.is_empty() {
                "Unknown device".to_owned()
            } else {
                app
            }
        }
    }
}

/// A device that is signed in.
#[derive(FromRow, Serialize, ToSchema)]
struct Device {
    id: String,
    name: String,
    /// Whose password signed it in: a person's or a household's.
    account_id: String,
    account_name: String,
    /// Who was watching when it was last used. None: a household's device that shows the picker.
    watching_id: Option<String>,
    watching_name: Option<String>,
    /// Milliseconds since 1970.
    signed_in_at: i64,
    /// Milliseconds since 1970, up to an hour behind.
    last_used_at: i64,
    /// The one this request came from.
    this_one: bool,
}

/// `account`: only that one's.
async fn devices(app: &App, by: &SignedIn, account: Option<&str>) -> Result<Vec<Device>, Failure> {
    let now = app.clock.now();
    let devices = sqlx::query_as(
        "SELECT s.id, s.device AS name, a.id AS account_id, a.name AS account_name,
             w.id AS watching_id, w.name AS watching_name,
             s.created_at AS signed_in_at, s.used_at AS last_used_at, s.id = ? AS this_one
         FROM sessions s JOIN accounts a ON a.id = s.account_id
             LEFT JOIN accounts w ON w.id = iif(a.is_household, s.watching_id, a.id)
         WHERE s.used_at > ? AND s.created_at > ? AND (?4 IS NULL OR a.id = ?4)
         ORDER BY s.used_at DESC",
    )
    .bind(&by.session.id)
    .bind(now - UNUSED)
    .bind(now - LONGEST)
    .bind(account)
    .fetch_all(&app.db)
    .await?;
    Ok(devices)
}

/// `account`: only if it is that one's.
async fn sign_out_device(
    app: &App,
    by: &SignedIn,
    id: &str,
    account: Option<&str>,
) -> Result<StatusCode, Failure> {
    let mut change = accounts::Change::start(app, by).await?;
    let owner: Option<(String, String)> = sqlx::query_as(
        "SELECT a.id, a.name FROM sessions s JOIN accounts a ON a.id = s.account_id
         WHERE s.id = ?1 AND (?2 IS NULL OR a.id = ?2)",
    )
    .bind(id)
    .bind(account)
    .fetch_optional(&mut **change)
    .await?;
    let Some((owner, name)) = owner else {
        return Err(Failure::from(ErrorCode::NotFound).message("That device is not signed in."));
    };
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(id)
        .execute(&mut **change)
        .await?;
    change.save(What::SignOut, (&owner, &name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The devices that are signed in with your own password. Not a household's, also when you are watching
/// on one.
#[utoipa::path(
    get,
    path = "/me/devices",
    operation_id = "listMyDevices",
    responses((status = 200, description = "The devices, the last used first", body = Vec<Device>), GuardErrors, CommonErrors)
)]
async fn my_devices(by: SignedIn, State(app): State<App>) -> Result<Json<Vec<Device>>, Failure> {
    devices(&app, &by, Some(&by.account.id)).await.map(Json)
}

/// Sign one of your devices out, of those in `listMyDevices`.
#[utoipa::path(
    delete,
    path = "/me/devices/{id}",
    operation_id = "signOutMyDevice",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Signed out"),
        (status = 404, description = "Not one of your devices", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn sign_out_my_device(
    by: SignedIn,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    sign_out_device(&app, &by, &id, Some(&by.account.id)).await
}

/// Everyone's devices, those of households too. For admins.
#[utoipa::path(
    get,
    path = "/devices",
    operation_id = "listDevices",
    responses((status = 200, description = "The devices, the last used first", body = Vec<Device>), GuardErrors, CommonErrors)
)]
async fn all_devices(by: Admin, State(app): State<App>) -> Result<Json<Vec<Device>>, Failure> {
    devices(&app, &by, None).await.map(Json)
}

/// Sign anyone's device out. For admins.
#[utoipa::path(
    delete,
    path = "/devices/{id}",
    operation_id = "signOutDevice",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Signed out"),
        (status = 404, description = "No such device", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn sign_out_any_device(
    by: Admin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    sign_out_device(&app, &by, &id, None).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        settings::Http,
        testing::{ADMIN_PASSWORD, PASSWORD, TestServer, Tv},
    };

    /// Anyone may call these. Everything else asks who is there.
    const OPEN: [&str; 14] = [
        "GET /v1/server",
        "GET /v1/openapi.json",
        "GET /v1/setup",
        "POST /v1/setup",
        "POST /v1/setup/backups",
        "POST /v1/setup/restore",
        "POST /v1/setup/restore/start",
        "POST /v1/setup/restore/cancel",
        "POST /v1/sign-in",
        "POST /v1/tokens",
        "POST /v1/check-link",
        "POST /v1/join",
        "POST /v1/reset-password",
        "POST /v1/outside-access/check/answer",
    ];
    /// Everyone who is signed in may call these. Everything else is for admins.
    const FOR_EVERYONE: [&str; 29] = [
        "GET /v1/live",
        "GET /v1/me",
        "POST /v1/me/password",
        "POST /v1/me/confirm",
        "POST /v1/me/pin",
        "GET /v1/me/devices",
        "DELETE /v1/me/devices/{id}",
        "POST /v1/sign-out",
        "GET /v1/libraries",
        "GET /v1/titles",
        "GET /v1/titles/{id}",
        "GET /v1/titles/{id}/episodes",
        "GET /v1/titles/{id}/poster/{version}",
        "GET /v1/titles/{id}/backdrop/{version}",
        "GET /v1/titles/{id}/still/{version}",
        "GET /v1/me/settings",
        "PATCH /v1/me/settings",
        "GET /v1/me/api-keys",
        "POST /v1/me/api-keys",
        "DELETE /v1/me/api-keys/{id}",
        "POST /v1/me/playback",
        "GET /v1/me/playback/{id}",
        "DELETE /v1/me/playback/{id}",
        "POST /v1/me/playback/{id}/pass",
        "PUT /v1/me/playback/{id}/position",
        "GET /v1/me/continue",
        "PUT /v1/titles/{id}/watched",
        "GET /v1/me/device/abilities",
        "PUT /v1/me/device/abilities",
    ];
    /// These ask for the password again, although they are for everyone.
    const AFTER_PASSWORD: [&str; 4] = [
        "POST /v1/me/pin",
        "GET /v1/me/api-keys",
        "POST /v1/me/api-keys",
        "DELETE /v1/me/api-keys/{id}",
    ];
    /// Only for a device that is signed in with a household, whoever is watching.
    const FOR_HOUSEHOLDS: [&str; 3] = [
        "GET /v1/profiles",
        "POST /v1/profiles/{id}/open",
        "POST /v1/profiles/leave",
    ];
    /// These work without the switch number, and for a household also while nobody is picked.
    const FROM_ANY_SCREEN: [&str; 2] = ["GET /v1/me", "POST /v1/sign-out"];
    /// These work without the switch number too, but not while nobody is picked: they are for pictures in a page.
    const PICTURES: [&str; 3] = [
        "GET /v1/titles/{id}/poster/{version}",
        "GET /v1/titles/{id}/backdrop/{version}",
        "GET /v1/titles/{id}/still/{version}",
    ];
    /// An API key may call these, and nothing else.
    const FOR_KEYS: [&str; 26] = [
        "GET /v1/live",
        "GET /v1/me",
        "GET /v1/libraries",
        "GET /v1/titles",
        "GET /v1/titles/{id}",
        "GET /v1/titles/{id}/episodes",
        "GET /v1/titles/{id}/poster/{version}",
        "GET /v1/titles/{id}/backdrop/{version}",
        "GET /v1/titles/{id}/still/{version}",
        "GET /v1/me/settings",
        "PATCH /v1/me/settings",
        "GET /v1/jobs",
        "POST /v1/jobs/{name}/start",
        "GET /v1/updates",
        "GET /v1/https",
        "GET /v1/outside-access",
        "GET /v1/outside-access/check",
        "POST /v1/me/playback",
        "GET /v1/me/playback/{id}",
        "DELETE /v1/me/playback/{id}",
        "POST /v1/me/playback/{id}/pass",
        "PUT /v1/me/playback/{id}/position",
        "GET /v1/me/continue",
        "PUT /v1/titles/{id}/watched",
        "GET /v1/playback",
        "DELETE /v1/playback/{id}",
    ];
    /// An admin may call these without typing their password again.
    const WITHOUT_PASSWORD: [&str; 19] = [
        "GET /v1/https",
        "GET /v1/outside-access",
        "GET /v1/outside-access/check",
        "POST /v1/outside-access/check",
        "GET /v1/warnings",
        "GET /v1/accounts",
        "GET /v1/devices",
        "DELETE /v1/devices/{id}",
        "GET /v1/libraries/details",
        "POST /v1/libraries/{id}/look",
        "GET /v1/tmdb",
        "GET /v1/activity",
        "GET /v1/logs",
        "GET /v1/settings",
        "GET /v1/jobs",
        "POST /v1/jobs/{name}/start",
        "GET /v1/updates",
        "GET /v1/playback",
        "DELETE /v1/playback/{id}",
    ];

    #[tokio::test]
    async fn every_route_is_guarded() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let sam = server.sign_in("sam", PASSWORD).await;
        let (key, _) = server.add_key(&admin).await;
        let household = server.add_household(&admin, "home").await;
        let alex = server.ask(&admin, "GET /v1/me", Value::Null).await;
        let alex = alex.body["account"]["id"].as_str().unwrap().to_owned();
        server
            .change(&admin, &alex, json!({"household_id": household}))
            .await;
        let kid = server.add(&admin, "robin", "regular").await;
        let kids = json!({"household_id": household, "rating_cap": 6});
        server.change(&admin, &kid, kids).await;
        let answer = server
            .ask(&admin, "POST /v1/me/pin", json!({"pin": "271828"}))
            .await;
        assert_eq!(answer.status, 204);
        let picker = server.tv("home").await;
        let mut kids = server.tv("home").await;
        let opened = server.switch(&mut kids, &kid, json!({})).await;
        assert_eq!(opened.status, 200);
        // Never typed their password on this device.
        let mut with_pin = server.tv("home").await;
        let pin = json!({"pin": "271828"});
        assert_eq!(server.switch(&mut with_pin, &alex, pin).await.status, 200);
        server.app.clock.move_on(Duration::from_secs(15 * 60));
        // Or the call for live updates would never end.
        server.app.live.stop();

        let description: Value = serde_json::from_str(crate::api::openapi()).unwrap();
        let mut listed = [&OPEN[..], &FOR_EVERYONE, &FOR_HOUSEHOLDS, &WITHOUT_PASSWORD].concat();
        let mut listed_for_keys = FOR_KEYS.to_vec();
        // Signing out comes last: it ends the sign-ins that the other calls need.
        let paths = description["paths"].as_object().unwrap().iter();
        let (last, first): (Vec<_>, Vec<_>) =
            paths.partition(|(path, _)| path.ends_with("/sign-out"));
        for (path, methods) in first.into_iter().chain(last) {
            for (method, route) in methods.as_object().unwrap() {
                let route_name = format!("{} {path}", method.to_uppercase());
                let is = |list: &[&str]| list.contains(&&*route_name);
                listed.retain(|name| *name != route_name);
                listed_for_keys.retain(|name| *name != route_name);
                // The description says the same: `{}` means nobody has to sign in.
                assert_eq!(route["security"] == json!([{}]), is(&OPEN), "{route_name}");
                if is(&OPEN) {
                    continue;
                }
                let call = route_name.replace("{id}", "none").replace("{name}", "none");
                let ask = async |token: &str| {
                    let answer = server.ask(token, &call, Value::Null).await;
                    (answer.status, answer.body["error"].clone())
                };
                let on = async |tv: &Tv| {
                    // Signing out would end it for the calls after this one.
                    if call.ends_with("sign-out") {
                        return (204, Value::Null);
                    }
                    let answer = server.ask_tv(tv, &call, Value::Null).await;
                    (answer.status, answer.body["error"].clone())
                };
                let signed_out = server.ask_with(&call, Value::Null, &[]).await;
                assert_eq!(signed_out.status, 401, "{call}");
                assert_eq!(ask("rf_s_made-up").await.0, 401, "{call}");
                // The key of an admin, so only that it is a key can get it refused.
                let (status, error) = ask(&key).await;
                if is(&FOR_KEYS) {
                    assert!(!matches!(status, 401 | 403), "{call}: {status}");
                } else {
                    assert_eq!(
                        (status, error),
                        (403, "forbidden".into()),
                        "{call} with a key"
                    );
                }
                let refused = |code: &str| (403, Value::from(code));
                if !is(&FROM_ANY_SCREEN) && !is(&PICTURES) {
                    // On every one of the household's devices, a screen has to say whom it shows.
                    for tv in [&picker, &kids, &with_pin] {
                        assert_eq!(ask(&tv.token).await, refused("profile_changed"), "{call}");
                    }
                }
                if is(&FOR_HOUSEHOLDS) {
                    for token in [&sam, &admin] {
                        assert_eq!(ask(token).await, refused("forbidden"), "{call}");
                    }
                    for tv in [&picker, &kids, &with_pin] {
                        let (status, _) = on(tv).await;
                        assert!(!matches!(status, 401 | 403), "{call}: {status}");
                    }
                    continue;
                }
                if is(&FROM_ANY_SCREEN) {
                    assert!(on(&picker).await.0 < 300, "{call}");
                } else {
                    assert_eq!(on(&picker).await, refused("profile_needed"), "{call}");
                }
                if is(&FOR_EVERYONE) {
                    for answer in [ask(&sam).await, on(&kids).await, on(&with_pin).await] {
                        let asks = answer == refused("password_needed");
                        assert_eq!(asks, is(&AFTER_PASSWORD), "{call}");
                        let others = answer.0 == 401 || answer.0 == 403;
                        assert_eq!(others, asks, "{call}: {answer:?}");
                    }
                    continue;
                }
                for answer in [ask(&sam).await, on(&kids).await] {
                    assert_eq!(answer, refused("forbidden"), "{call}");
                }
                for answer in [ask(&admin).await, on(&with_pin).await] {
                    let asks = answer == refused("password_needed");
                    assert_eq!(asks, !is(&WITHOUT_PASSWORD), "{call}: {answer:?}");
                }
            }
        }
        listed.extend(listed_for_keys);
        assert_eq!(listed, [""; 0], "listed here, but not in the description");
    }

    #[tokio::test]
    async fn a_password_typed_on_this_device_counts_for_15_minutes() {
        let server = TestServer::new().await;
        let (here, there) = (server.admin().await, server.admin().await);
        let change = async |token: &str| {
            let new = json!({"name": "", "role": "regular"});
            server.ask(token, "POST /v1/accounts", new).await.status
        };
        let minutes = |n: u64| Duration::from_secs(n * 60);
        server.app.clock.move_on(minutes(14));
        assert_eq!(change(&here).await, 422, "allowed: only the name is wrong");
        server.app.clock.move_on(minutes(1));
        assert_eq!(change(&here).await, 403);
        let confirm = async |password: &str| {
            let sent = json!({"password": password});
            let answer = server.ask(&here, "POST /v1/me/confirm", sent).await;
            (answer.status, answer.body["error"].clone())
        };
        assert_eq!(confirm("wrong").await, (403, "wrong_password".into()));
        assert_eq!(change(&here).await, 403);
        assert_eq!(confirm(ADMIN_PASSWORD).await, (204, Value::Null));
        assert_eq!(change(&here).await, 422);
        assert_eq!(change(&there).await, 403, "typed on another device");
    }

    #[tokio::test]
    async fn a_sign_in_ends_after_90_days_unused_or_a_year() {
        let server = TestServer::new().await;
        let day = |n: u64| Duration::from_secs(n * 24 * 60 * 60);
        let (used, unused) = (server.admin().await, server.admin().await);
        let status = async |token: &str| server.ask(token, "GET /v1/me", Value::Null).await.status;
        for _ in 0..4 {
            server.app.clock.move_on(day(89));
            assert_eq!(status(&used).await, 200);
        }
        assert_eq!(status(&unused).await, 401);
        server.app.clock.move_on(day(9));
        assert_eq!(status(&used).await, 401, "a year old");

        let count = async || -> i64 {
            let count = sqlx::query_scalar("SELECT count(*) FROM sessions");
            count.fetch_one(&server.app.db).await.unwrap()
        };
        let new = server.admin().await;
        assert_eq!(count().await, 3);
        remove_ended(&server.app.db, server.app.clock.now())
            .await
            .unwrap();
        assert_eq!(count().await, 1);
        assert_eq!(status(&new).await, 200);
    }

    /// Switching off signs out, so this can't come from our own routes. A restored database can hold it.
    #[tokio::test]
    async fn an_account_that_is_off_has_no_working_sign_in() {
        let server = TestServer::new().await;
        let token = server.admin().await;
        sqlx::raw_sql(
            "DROP TRIGGER off_signs_out;
             INSERT INTO account_off SELECT id, 'restore_review' FROM accounts",
        )
        .execute(&server.app.db)
        .await
        .unwrap();
        let answer = server.ask(&token, "GET /v1/me", Value::Null).await;
        assert_eq!(answer.status, 401);
    }

    #[tokio::test]
    async fn when_a_device_was_last_used_is_written_at_most_once_an_hour() {
        let server = TestServer::new().await;
        let token = server.admin().await;
        let used_after = async |minutes: u64| {
            server.app.clock.move_on(Duration::from_secs(minutes * 60));
            let device = server.ask(&token, "GET /v1/me/devices", Value::Null).await;
            device.body[0]["last_used_at"].as_i64().unwrap()
        };
        let at_first = used_after(0).await;
        assert_eq!(used_after(59).await, at_first);
        assert!(used_after(1).await >= at_first + HOUR);
    }

    #[tokio::test]
    async fn people_see_and_sign_out_their_own_devices_and_admins_everyones() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let phone = server.sign_in("sam", PASSWORD).await;
        let tv = server.sign_in("sam", PASSWORD).await;
        let list = async |token: &str, path: &str| {
            let answer = server.ask(token, &format!("GET {path}"), Value::Null).await;
            answer.body.as_array().unwrap().clone()
        };
        let mine = list(&phone, "/v1/me/devices").await;
        assert_eq!(mine.len(), 2);
        assert!(mine.iter().all(|device| device["account_name"] == "sam"));
        let other = mine.iter().find(|device| device["this_one"] == false);
        let other = other.unwrap()["id"].as_str().unwrap();
        assert_eq!(list(&admin, "/v1/devices").await.len(), 3);

        let admins = list(&admin, "/v1/me/devices").await;
        let admins = admins[0]["id"].as_str().unwrap();
        let sign_out = async |token: &str, path: &str| {
            let what = format!("DELETE {path}");
            server.ask(token, &what, Value::Null).await.status
        };
        for not_mine in [admins, "none", "%FF"] {
            let path = format!("/v1/me/devices/{not_mine}");
            assert_eq!(sign_out(&phone, &path).await, 404);
        }
        assert_eq!(
            sign_out(&phone, &format!("/v1/me/devices/{other}")).await,
            204
        );
        assert_eq!(server.ask(&tv, "GET /v1/me", Value::Null).await.status, 401);
        let left = list(&phone, "/v1/me/devices").await;
        let left = left[0]["id"].as_str().unwrap();
        assert_eq!(sign_out(&admin, &format!("/v1/devices/{left}")).await, 204);
        assert_eq!(
            server.ask(&phone, "GET /v1/me", Value::Null).await.status,
            401
        );
        assert_eq!(
            server.ask(&admin, "GET /v1/me", Value::Null).await.status,
            200
        );
    }

    #[tokio::test]
    async fn the_web_app_gets_a_cookie_and_other_apps_a_token() {
        let settings = Http {
            public_address: Some("https://tv.example.com".into()),
            ..Http::default()
        };
        let server = TestServer::with(&settings).await;
        let alex = json!({"name": "Alex ", "password": ADMIN_PASSWORD});
        for (host, name, flags) in [
            (
                "192.168.1.2:8420",
                "rustfin_http",
                "HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000",
            ),
            (
                "tv.example.com",
                "__Host-rustfin",
                "HttpOnly; SameSite=Strict; Secure; Path=/; Max-Age=31536000",
            ),
        ] {
            let headers = &[("host", host)];
            let answer = server
                .ask_with("POST /v1/sign-in", alex.clone(), headers)
                .await;
            assert_eq!(answer.status, 200);
            assert!(
                !answer.body.to_string().contains("rf_s_"),
                "{}",
                answer.body
            );
            let cookie = answer.headers["set-cookie"].to_str().unwrap();
            let (cookie, rest) = cookie.split_once("; ").unwrap();
            assert!(cookie.starts_with(&format!("{name}=rf_s_")), "{cookie}");
            assert_eq!(rest, flags);

            let me = async |headers: &[(&str, &str)]| {
                server
                    .ask_with("GET /v1/me", Value::Null, headers)
                    .await
                    .status
            };
            assert_eq!(me(&[("host", host), ("cookie", cookie)]).await, 200);
            // A page at the same address with another port can't plant a sign-in under the other name.
            let other = if host.starts_with("tv") {
                "192.168.1.2"
            } else {
                "tv.example.com"
            };
            assert_eq!(me(&[("host", other), ("cookie", cookie)]).await, 401);
            for authorization in ["Bearer rf_s_wrong", "Bearer", "Basic YTpi", ""] {
                let sent = [
                    ("host", host),
                    ("cookie", cookie),
                    ("authorization", authorization),
                ];
                assert_eq!(
                    me(&sent).await,
                    401,
                    "the cookie counts beside {authorization:?}"
                );
            }

            let sent = [("host", host), ("cookie", cookie)];
            let answer = server
                .ask_with("POST /v1/sign-out", Value::Null, &sent)
                .await;
            assert_eq!(answer.status, 204);
            let gone = answer.headers["set-cookie"].to_str().unwrap();
            assert!(
                gone.starts_with(&format!("{name}=;")) && gone.contains("Max-Age=0"),
                "{gone}"
            );
            assert_eq!(me(&sent).await, 401);
        }
        let answer = server.ask_with("POST /v1/tokens", alex, &[]).await;
        assert!(answer.body["token"].as_str().unwrap().starts_with("rf_s_"));
        assert!(!answer.headers.contains_key("set-cookie"));
        let saved: Vec<String> = sqlx::query_scalar("SELECT hex(token_hash) FROM sessions")
            .fetch_all(&server.app.db)
            .await
            .unwrap();
        let token = answer.body["token"].as_str().unwrap();
        assert_eq!(
            saved,
            [data_encoding::HEXUPPER.encode(&Sha256::digest(token))]
        );
    }

    #[tokio::test]
    async fn a_change_from_another_website_is_refused() {
        let settings = Http {
            public_address: Some("https://tv.example.com".into()),
            ..Http::default()
        };
        let server = TestServer::with(&settings).await;
        let sent = json!({"name": "alex", "password": ADMIN_PASSWORD});
        let host = ("host", "192.168.1.2:8420");
        let cookie = server
            .ask_with("POST /v1/sign-in", sent.clone(), &[host])
            .await;
        let cookie = cookie.headers["set-cookie"].to_str().unwrap().to_owned();
        let cookie = ("cookie", cookie.split(';').next().unwrap());
        let token = format!("Bearer {}", server.admin().await);
        let token = ("authorization", &*token);
        let (site, origin) = ("sec-fetch-site", "origin");
        for (headers, allowed) in [
            (&[(origin, "http://192.168.1.2:8420"), cookie][..], true),
            (&[(origin, "http://192.168.1.2:8989"), cookie], false),
            (&[(origin, "https://evil.example"), cookie], false),
            (&[(origin, "null"), cookie], false),
            (
                &[(site, "same-origin"), (origin, "https://a.example"), cookie],
                true,
            ),
            (
                &[
                    (site, "same-site"),
                    (origin, "http://192.168.1.2:8420"),
                    cookie,
                ],
                false,
            ),
            (&[(site, "cross-site"), cookie], false),
            // Behind a proxy that changes `Host`.
            (&[(origin, "https://tv.example.com"), cookie], true),
            // Another app, in a web view.
            (
                &[
                    (origin, "capacitor://localhost"),
                    (site, "cross-site"),
                    token,
                ],
                true,
            ),
            (&[(origin, "https://evil.example"), token, cookie], true),
        ] {
            let headers = [&[host], headers].concat();
            let empty = json!({"name": ""});
            let answer = server.ask_with("POST /v1/libraries", empty, &headers).await;
            // 422: it got as far as the name.
            let expected = if allowed { 422 } else { 403 };
            assert_eq!(answer.status, expected, "{headers:?}");
            if !allowed {
                let message = answer.body["message"].as_str().unwrap();
                assert!(message.contains("http.public_address"), "{message}");
            }
        }
        let elsewhere = [
            host,
            (origin, "capacitor://localhost"),
            (site, "cross-site"),
        ];
        let answer = server
            .ask_with("POST /v1/tokens", sent.clone(), &elsewhere)
            .await;
        assert_eq!(answer.status, 200);
        let answer = server.ask_with("POST /v1/sign-in", sent, &elsewhere).await;
        assert_eq!(answer.status, 403);
    }

    #[test]
    fn devices_get_a_name_people_know() {
        for (agent, name) in [
            (
                "Mozilla/5.0 (X11; Linux x86_64; rv:162.0) Gecko/20100101 Firefox/162.0",
                "Firefox on Linux",
            ),
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 27_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Mobile/15E148 Safari/604.1",
                "Safari on iPhone",
            ),
            (
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36 Edg/160.0.0.0",
                "Edge on Windows",
            ),
            ("MyTvApp/1.2 (some box)", "MyTvApp"),
            ("", "Unknown device"),
        ] {
            assert_eq!(device_name(Some(agent)), name);
        }
        assert_eq!(device_name(None), "Unknown device");
        assert_eq!(device_name(Some(&"é".repeat(500))).chars().count(), 40);
    }
}
