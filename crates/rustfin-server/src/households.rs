//! Households: adding one, the picker with its profiles, opening and leaving one, and PINs.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
};
use axum_extra::extract::CookieJar;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change, Role},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    db,
    logging::Secret,
    passwords::{ADMIN_PIN_DIGITS, NewPin},
    sessions::{self, Confirmed, ConfirmedAdmin, OnHousehold, Session},
    sign_in::{self, Me},
    tries,
    visitor::Visitor,
};

/// So many wrong PINs in a row, and only the password opens the profile.
const MOST_WRONG_PINS: u32 = 100;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(add))
        .routes(routes!(profiles))
        .routes(routes!(open))
        .routes(routes!(leave))
        .routes(routes!(set_pin))
        .routes(routes!(remove_pin))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewHousehold {
    /// Nobody else may have it, whatever its upper and lower case.
    #[schema(min_length = 1, max_length = 64)]
    name: String,
    /// At least 8 characters, and hard to guess. Everyone in the household can know it.
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

/// Add a household: a name and a password that sign in a device for several people, who then pick who is
/// watching. It never watches itself. For admins, after their own password.
///
/// It is an account without a role. `changeAccount` puts people in it and changes its name, and it is
/// switched off, switched on, given a reset link and removed like any other account.
#[utoipa::path(
    post,
    path = "/households",
    operation_id = "addHousehold",
    request_body = NewHousehold,
    responses(
        (status = 201, description = "The new household", body = Account),
        (status = 409, description = "Someone has this name", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(new): Input<NewHousehold>,
) -> Result<(StatusCode, Json<Account>), Failure> {
    let name = accounts::clean_name(&new.name)?;
    let password = app.passwords.make(&new.password, &name, Role::Regular);
    let password = password.await?;
    let mut change = Change::start(&app, &by).await?;
    let id = accounts::insert(&mut change, &name, None, None).await;
    let id = id.map_err(accounts::name_taken)?;
    accounts::set_password(&mut change, &id, &password, None).await?;
    let household = change.account(&id).await?;
    change.save(What::AccountAdded, (&id, &name)).await?;
    Ok((StatusCode::CREATED, Json(household)))
}

/// What a profile wants before it opens.
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum Asks {
    Nothing,
    Password,
    PinOrPassword,
}

/// A person who belongs to the household and is switched on, as the picker needs them.
#[derive(FromRow)]
struct Profile {
    id: String,
    name: String,
    is_admin: bool,
    rating_cap: Option<u8>,
    password_stamp: Option<String>,
    pin_stamp: Option<String>,
    pin_wrong: u32,
    /// Someone in the household has a rating cap.
    has_kids: bool,
}

impl Profile {
    fn is_grown_up(&self) -> bool {
        self.rating_cap.is_none()
    }

    fn asks(&self) -> Asks {
        let guarded = self.is_admin || self.pin_stamp.is_some();
        if !guarded && !(self.is_grown_up() && self.has_kids) {
            Asks::Nothing
        } else if self.pin_stamp.is_some() && self.pin_wrong < MOST_WRONG_PINS {
            Asks::PinOrPassword
        } else {
            Asks::Password
        }
    }
}

/// `id`: only that one.
async fn find(
    db: &mut SqliteConnection,
    household: &str,
    id: Option<&str>,
) -> sqlx::Result<Vec<Profile>> {
    sqlx::query_as(
        "SELECT id, name, role = 'admin' AS is_admin, rating_cap, password_stamp, pin_stamp, pin_wrong,
             EXISTS (SELECT 1 FROM accounts WHERE household_id = ?1 AND rating_cap IS NOT NULL) AS has_kids
         FROM accounts
         WHERE household_id = ?1 AND (?2 IS NULL OR id = ?2)
             AND id NOT IN (SELECT account_id FROM account_off)
         ORDER BY name_key",
    )
    .bind(household)
    .bind(id)
    .fetch_all(db)
    .await
}

async fn find_one(
    db: &mut SqliteConnection,
    household: &str,
    id: &str,
) -> Result<Profile, Failure> {
    let found = find(db, household, Some(id)).await?.pop();
    found.ok_or_else(|| {
        Failure::from(ErrorCode::NotFound).message("There is no such profile in this household.")
    })
}

/// Someone who can be picked.
#[derive(Serialize, ToSchema)]
struct ListedProfile {
    id: String,
    name: String,
    asks: Asks,
}

/// The household's profiles that can be opened from here. Only on a device that is signed in with a
/// household.
///
/// Everyone in it who is switched on. While a kids' profile is open, only those without a rating cap:
/// nobody else can let someone out of it.
#[utoipa::path(
    get,
    path = "/profiles",
    operation_id = "listProfiles",
    responses((status = 200, description = "The profiles, by name", body = Vec<ListedProfile>), GuardErrors, CommonErrors)
)]
async fn profiles(
    by: OnHousehold,
    State(app): State<App>,
) -> Result<Json<Vec<ListedProfile>>, Failure> {
    let mut profiles = find(&mut *app.db.acquire().await?, &by.household.id, None).await?;
    if by.session.is_locked() {
        profiles.retain(Profile::is_grown_up);
    }
    let listed = profiles.into_iter().map(|profile| ListedProfile {
        asks: profile.asks(),
        id: profile.id,
        name: profile.name,
    });
    Ok(Json(listed.collect()))
}

/// What the profile asks for. Leave both out when it asks for nothing.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Opening {
    #[schema(value_type = Option<String>, format = Password, max_length = 8)]
    pin: Option<Secret>,
    /// The password of the profile's own person, never the household's.
    #[schema(value_type = Option<String>, format = Password, max_length = 256)]
    password: Option<Secret>,
}

/// Leave everything out, except on a kids' profile.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Leaving {
    /// The grown-up of this household who lets someone out: the ID of their profile.
    grown_up: Option<String>,
    /// That person's.
    #[schema(value_type = Option<String>, format = Password, max_length = 8)]
    pin: Option<Secret>,
    /// That person's.
    #[schema(value_type = Option<String>, format = Password, max_length = 256)]
    password: Option<Secret>,
}

/// Who is watching now.
#[derive(Serialize, ToSchema)]
struct Switched {
    /// The old one stopped working: send this one from now on. It is shown only now. None: the new one
    /// came as a cookie, because the old one did too.
    token: Option<String>,
    #[serde(flatten)]
    me: Me,
}

/// Open a profile on this device. Only on a device that is signed in with a household.
///
/// Every answer of `listProfiles` says what it asks for. An admin's profile always asks, and so does
/// one with a PIN and, in a household with a kids' profile, everyone's without a rating cap. While a
/// kids' profile is open, only a profile without a rating cap opens, with its own PIN or password.
///
/// A password that was typed for this counts for what asks for the password again. A PIN doesn't. After
/// 5 wrong PINs for one profile, on all devices together, the next one waits, but the password doesn't.
/// After 100 in a row the PIN is off until that person types their password anywhere.
#[utoipa::path(
    post,
    path = "/profiles/{id}/open",
    operation_id = "openProfile",
    params(("id" = String, Path)),
    request_body = Opening,
    responses(
        (status = 200, description = "It is open", body = Switched),
        (status = 404, description = "No such profile in this household, or it is switched off", body = ApiError),
        (status = 429, description = "Too many wrong PINs or passwords. Retry-After says how many seconds to wait", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn open(
    by: OnHousehold,
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Id(id): Id,
    Input(sent): Input<Opening>,
) -> Result<(CookieJar, Json<Switched>), Failure> {
    let typed = Typed::read(sent.pin, sent.password)?;
    let switched = switch(&app, &by, Some(&id), typed, Some(&id)).await?;
    Ok(answer(switched, &headers, &visitor))
}

/// Go back to the picker. Only on a device that is signed in with a household.
///
/// From a kids' profile that takes a grown-up: someone in the household who is switched on and has no
/// rating cap, with their own PIN or password. The limits on wrong ones are those of `openProfile`.
#[utoipa::path(
    post,
    path = "/profiles/leave",
    operation_id = "leaveProfile",
    request_body = Leaving,
    responses(
        (status = 200, description = "Nobody is watching now", body = Switched),
        (status = 404, description = "No such grown-up in this household, or they are switched off", body = ApiError),
        (status = 429, description = "Too many wrong PINs or passwords. Retry-After says how many seconds to wait", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn leave(
    by: OnHousehold,
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<Leaving>,
) -> Result<(CookieJar, Json<Switched>), Failure> {
    let typed = Typed::read(sent.pin, sent.password)?;
    if typed.is_some() && sent.grown_up.is_none() {
        return Err(accounts::wrong_input("Say whose PIN or password this is."));
    }
    let switched = switch(&app, &by, sent.grown_up.as_deref(), typed, None).await?;
    Ok(answer(switched, &headers, &visitor))
}

fn answer(
    (token, session): (Secret, Session),
    headers: &HeaderMap,
    visitor: &Visitor,
) -> (CookieJar, Json<Switched>) {
    let me = session.into();
    // A page must never get to read what is in the cookie.
    if !headers.contains_key(AUTHORIZATION) {
        let cookie = sessions::cookie(&token, visitor.https);
        return (cookie, Json(Switched { token: None, me }));
    }
    #[expect(clippy::disallowed_methods, reason = "this is how the app gets it")]
    let token = Some(token.expose_secret().to_owned());
    (CookieJar::new(), Json(Switched { token, me }))
}

enum Typed {
    Pin(Secret),
    Password(Secret),
}

impl Typed {
    fn read(pin: Option<Secret>, password: Option<Secret>) -> Result<Option<Self>, Failure> {
        match (pin, password) {
            (Some(_), Some(_)) => Err(accounts::wrong_input("Send a PIN or a password, not both.")),
            (Some(pin), None) => Ok(Some(Self::Pin(pin))),
            (None, password) => Ok(password.map(Self::Password)),
        }
    }
}

/// The stamp of a PIN or password that was right a moment ago.
enum Proof {
    Pin(String),
    Password(Option<String>),
}

impl Proof {
    /// Whether it still is, and of this very profile.
    fn is_of(&self, profile: &Profile) -> bool {
        match self {
            Self::Pin(stamp) => profile.pin_stamp.as_ref() == Some(stamp),
            Self::Password(stamp) => profile.password_stamp == *stamp,
        }
    }
}

/// Opens the profile `to`, or the picker. `key`: whose PIN or password was typed, if any.
async fn switch(
    app: &App,
    by: &OnHousehold,
    key: Option<&str>,
    typed: Option<Typed>,
    to: Option<&str>,
) -> Result<(Secret, Session), Failure> {
    // Also before the check, so nobody uses up tries on a profile that wouldn't open anyway.
    let mut db = app.db.acquire().await?;
    may_switch(&mut db, by, &by.session, key, to, |_| typed.is_some()).await?;
    drop(db);
    let proof = match (typed, key) {
        (Some(Typed::Pin(pin)), Some(key)) => Some(Proof::Pin(check_pin(app, key, &pin).await?)),
        (Some(Typed::Password(password)), Some(key)) => {
            let login = sign_in::check_here(app, &by.session, key, &password).await?;
            let login = login.ok_or_else(|| {
                Failure::from(ErrorCode::WrongPassword)
                    .message("That is not the password of this profile.")
            })?;
            Some(Proof::Password(login.password_stamp))
        }
        _ => None,
    };

    let mut change = db::change(&app.db).await?;
    let now = app.clock.now();
    let session = by.session.again(&mut change, now).await?;
    may_switch(&mut change, by, &session, key, to, |profile| {
        proof.as_ref().is_some_and(|proof| proof.is_of(profile))
    })
    .await?;
    if let Some(Proof::Pin(_)) = proof {
        sqlx::query("UPDATE accounts SET pin_wrong = 0 WHERE id = ?")
            .bind(key)
            .execute(&mut *change)
            .await?;
    }
    // Only when it is the password of whoever is watching from now on.
    let typed_password = to.is_some() && matches!(proof, Some(Proof::Password(_)));
    let switched = session.switch(&mut change, to, typed_password, now).await?;
    change.commit().await?;
    Ok(switched)
}

/// The rules for every switch, with everything as the database has it now.
async fn may_switch(
    db: &mut SqliteConnection,
    by: &OnHousehold,
    session: &Session,
    key: Option<&str>,
    to: Option<&str>,
    is_proven: impl Fn(&Profile) -> bool,
) -> Result<(), Failure> {
    let key = match key {
        Some(id) => Some(find_one(db, &by.household.id, id).await?),
        None => None,
    };
    let key = key.as_ref();
    if session.is_locked() && !key.is_some_and(Profile::is_grown_up) {
        return Err(Failure::from(ErrorCode::Forbidden)
            .message("Only a grown-up of this household can do this from a kids' profile."));
    }
    let asks = to.is_some() && key.is_some_and(|key| key.asks() != Asks::Nothing);
    if (session.is_locked() || asks) && !key.is_some_and(is_proven) {
        return Err(Failure::from(ErrorCode::SecretNeeded)
            .message("Type the PIN or the password of this profile."));
    }
    Ok(())
}

/// Checks a PIN within the limits on wrong tries, and returns its stamp. The count is in the database, so
/// neither another device nor a restart gives a new start.
async fn check_pin(app: &App, id: &str, typed: &Secret) -> Result<String, Failure> {
    let mut change = db::change(&app.db).await?;
    let now = app.clock.now();
    let found: Option<(String, String, u32, i64)> = sqlx::query_as(
        "SELECT pin_hash, pin_stamp, pin_wrong, pin_wrong_at FROM accounts
         WHERE id = ? AND pin_wrong < ? AND pin_hash IS NOT NULL",
    )
    .bind(id)
    .bind(MOST_WRONG_PINS)
    .fetch_optional(&mut *change)
    .await?;
    let Some((hash, stamp, wrong, wrong_at)) = found else {
        return Err(Failure::from(ErrorCode::PinOff)
            .message("No PIN works for this profile right now. Type the password."));
    };
    // The clock can be set back, and nobody should wait for it to catch up.
    let wait = tries::wait(wrong, wrong_at.min(now), now);
    if wait > 0 {
        return Err(Failure::from(ErrorCode::TooManyRequests)
            .message("Too many wrong PINs. Wait a little, or type the password.")
            .retry_after(std::time::Duration::from_millis(wait as u64)));
    }
    // It counts as wrong until it turns out right, so many sent at the same moment don't all pass.
    sqlx::query("UPDATE accounts SET pin_wrong = pin_wrong + 1, pin_wrong_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(&mut *change)
        .await?;
    change.commit().await?;

    match app.passwords.check(typed, Some(hash), "").await {
        Ok(Some(_)) => Ok(stamp),
        Ok(None) => {
            Err(Failure::from(ErrorCode::WrongPin).message("That is not the PIN of this profile."))
        }
        Err(busy) => {
            // Nobody looked at it.
            sqlx::query(
                "UPDATE accounts SET pin_wrong = pin_wrong - 1, pin_wrong_at = ?
                 WHERE id = ? AND pin_wrong > 0",
            )
            .bind(wrong_at)
            .bind(id)
            .execute(&app.db)
            .await?;
            Err(busy)
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PinChange {
    /// 4 to 8 digits, for an admin at least 6. Not one digit or pair repeated, and not counting up or
    /// down.
    #[schema(value_type = String, format = Password, min_length = 4, max_length = 8)]
    pin: Secret,
}

/// Set your PIN, or change it. After your own password.
///
/// It opens your profile on a household's device, and always asks from then on. It never signs anyone in,
/// and never counts where your password is asked for again.
#[utoipa::path(
    post,
    path = "/me/pin",
    operation_id = "setMyPin",
    request_body = PinChange,
    responses(
        (status = 204, description = "Set"),
        (status = 409, description = "You became an admin at the same moment, and need a longer PIN", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn set_pin(
    by: Confirmed,
    State(app): State<App>,
    Input(sent): Input<PinChange>,
) -> Result<StatusCode, Failure> {
    let rule = by.account.password_rule();
    let pin = app.passwords.make_pin(&sent.pin, rule).await?;
    let mut change = Change::start(&app, &by).await?;
    save_pin(&mut change, &by.account.id, &pin).await?;
    let me = (&*by.account.id, &*by.account.name);
    change.save(What::PinSet, me).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Looks at the role again: it can have changed since the PIN was judged.
async fn save_pin(db: &mut SqliteConnection, id: &str, pin: &NewPin) -> Result<(), Failure> {
    let saved = sqlx::query(
        "UPDATE accounts SET pin_hash = ?1, pin_stamp = ?2, pin_digits = ?3, pin_wrong = 0
         WHERE id = ?4 AND (role <> 'admin' OR ?3 >= ?5)",
    )
    .bind(&pin.hash)
    .bind(&pin.stamp)
    .bind(pin.digits as i64)
    .bind(id)
    .bind(ADMIN_PIN_DIGITS as i64)
    .execute(db)
    .await?;
    if saved.rows_affected() == 0 {
        return Err(Failure::from(ErrorCode::Conflict)
            .message("You became an admin just now. Try again with a PIN of at least 6 digits."));
    }
    Ok(())
}

/// Take someone's PIN away. For admins, after their own password.
///
/// The profile then asks for the password, or for nothing: see `openProfile`.
#[utoipa::path(
    delete,
    path = "/accounts/{id}/pin",
    operation_id = "removePin",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The account as it is now, also when it had no PIN", body = Account),
        (status = 404, description = "No such account", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_pin(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<Account>, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name = change.account(&id).await?.name;
    accounts::clear_pin(&mut change, &id).await?;
    let account = change.account(&id).await?;
    change.save(What::PinRemoved, (&id, &name)).await?;
    Ok(Json(account))
}
