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
    let proof = check(app, by, key, typed, to).await?;
    save(app, by, key, proof, to).await
}

/// The first half: takes a while, on purpose.
async fn check(
    app: &App,
    by: &OnHousehold,
    key: Option<&str>,
    typed: Option<Typed>,
    to: Option<&str>,
) -> Result<Option<Proof>, Failure> {
    // The rules come first, so nobody uses up the tries of a profile that wouldn't open anyway.
    let mut db = app.db.acquire().await?;
    may_switch(&mut db, by, &by.session, key, to, |_| typed.is_some()).await?;
    drop(db);
    let (Some(typed), Some(key)) = (typed, key) else {
        return Ok(None);
    };
    let proof = match typed {
        Typed::Pin(pin) => Proof::Pin(check_pin(app, key, &pin).await?),
        Typed::Password(password) => {
            let login = sign_in::check_here(app, &by.session, key, &password).await?;
            let login = login.ok_or_else(|| {
                Failure::from(ErrorCode::WrongPassword)
                    .message("That is not the password of this profile.")
            })?;
            Proof::Password(login.password_stamp)
        }
    };
    Ok(Some(proof))
}

/// The second half, in one write: everything has to be true still.
async fn save(
    app: &App,
    by: &OnHousehold,
    key: Option<&str>,
    proof: Option<Proof>,
    to: Option<&str>,
) -> Result<(Secret, Session), Failure> {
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

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, time::Duration};

    use axum::extract::{ConnectInfo, FromRequestParts};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        clock::{HOUR, MINUTE},
        testing::{ADMIN_PASSWORD, Answer, HOUSEHOLD_PASSWORD, PASSWORD, TestServer, Tv},
    };

    const PIN: &str = "271828";
    const NEW_PASSWORD: &str = "nine red kites over the hill";

    /// A server with a household. In it: alex, an admin; sam, a grown-up; robin and kim, two kids'
    /// profiles without a password.
    struct Home {
        server: TestServer,
        admin: String,
        household: String,
        /// Account IDs by name.
        ids: HashMap<&'static str, String>,
    }

    impl Home {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let household = server.add_household(&admin, "home").await;
            let me = server.ask(&admin, "GET /v1/me", Value::Null).await.body;
            let alex = me["account"]["id"].as_str().unwrap().to_owned();
            let sam = server.add(&admin, "sam", "regular").await;
            for id in [&alex, &sam] {
                let new = json!({"household_id": household});
                server.change(&admin, id, new).await;
            }
            let mut home = Self {
                ids: HashMap::from([("alex", alex), ("sam", sam)]),
                server,
                admin,
                household,
            };
            for (name, cap) in [("robin", 6), ("kim", 12)] {
                let id = home.add(name, Some(cap)).await;
                home.ids.insert(name, id);
            }
            home
        }

        /// Adds a person without a password to the household.
        async fn add(&self, name: &str, cap: Option<u8>) -> String {
            let new = json!({"name": name, "role": "regular", "rating_cap": cap, "household_id": self.household});
            let answer = self.server.ask(&self.admin, "POST /v1/accounts", new).await;
            assert_eq!(answer.status, 201, "{}", answer.body);
            answer.body["id"].as_str().unwrap().to_owned()
        }

        async fn tv(&self) -> Tv {
            self.server.tv("home").await
        }

        async fn open(&self, tv: &mut Tv, name: &str, body: Value) -> (u16, String) {
            result(self.server.switch(tv, &self.ids[name], body).await)
        }

        async fn leave(&self, tv: &mut Tv, name: &str, mut body: Value) -> (u16, String) {
            body["grown_up"] = json!(self.ids[name]);
            result(self.server.switch(tv, "", body).await)
        }

        /// By an admin, to someone. `call` has the method, and what comes after the account.
        async fn admin_does(&self, call: &str, name: &str, body: Value) -> Answer {
            let (method, rest) = call.split_once(' ').unwrap();
            let what = format!("{method} /v1/accounts/{}{rest}", self.ids[name]);
            self.server.ask(&self.admin, &what, body).await
        }

        async fn set_pin(&self, name: &str, password: &str, pin: &str) {
            let token = self.server.sign_in(name, password).await;
            let sent = json!({"pin": pin});
            let answer = self.server.ask(&token, "POST /v1/me/pin", sent).await;
            assert_eq!(answer.status, 204, "{}", answer.body);
        }

        async fn wrong_pins(&self, name: &str) -> i64 {
            sqlx::query_scalar("SELECT pin_wrong FROM accounts WHERE name = ?")
                .bind(name)
                .fetch_one(&self.server.app.db)
                .await
                .unwrap()
        }

        fn wait(&self, milliseconds: i64) {
            let time = Duration::from_millis(milliseconds as u64);
            self.server.app.clock.move_on(time);
        }
    }

    /// The status, and the error's code.
    fn result(answer: Answer) -> (u16, String) {
        let error = answer.body["error"].as_str().unwrap_or_default();
        (answer.status, error.to_owned())
    }

    fn refused(code: &str) -> (u16, String) {
        (403, code.to_owned())
    }

    fn done() -> (u16, String) {
        (200, String::new())
    }

    fn pin(pin: &str) -> Value {
        json!({"pin": pin})
    }

    fn password(password: &str) -> Value {
        json!({"password": password})
    }

    /// What the picker shows: names, and what each asks.
    async fn list(server: &TestServer, tv: &Tv) -> Value {
        let answer = server.ask_tv(tv, "GET /v1/profiles", Value::Null).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let profiles = answer.body.as_array().unwrap().iter();
        let line = |profile: &Value| json!([profile["name"], profile["asks"]]);
        profiles.map(line).collect()
    }

    /// The device as a route gets it, for what happens between the two halves of a switch.
    async fn guard(server: &TestServer, tv: &Tv) -> OnHousehold {
        let peer = std::net::SocketAddr::from(([192, 168, 77, 5], 1));
        let request = axum::http::Request::get("/")
            .header("authorization", format!("Bearer {}", tv.token))
            .header("rustfin-switch-number", &tv.number)
            .extension(ConnectInfo(peer));
        let mut parts = request.body(()).unwrap().into_parts().0;
        let guard = OnHousehold::from_request_parts(&mut parts, &server.app);
        guard.await.ok().unwrap()
    }

    #[tokio::test]
    async fn a_child_opens_no_grown_ups_profile_and_nobody_elses_secret_helps() {
        let home = Home::new().await;
        home.set_pin("alex", ADMIN_PASSWORD, PIN).await;
        let mut tv = home.tv().await;
        assert_eq!(
            list(&home.server, &tv).await,
            json!([
                ["alex", "pin_or_password"],
                ["kim", "nothing"],
                ["robin", "nothing"],
                ["sam", "password"],
            ])
        );
        for (name, body, expected) in [
            ("alex", json!({}), refused("secret_needed")),
            ("sam", json!({}), refused("secret_needed")),
            (
                "sam",
                password(HOUSEHOLD_PASSWORD),
                refused("wrong_password"),
            ),
            ("sam", password(ADMIN_PASSWORD), refused("wrong_password")),
            ("alex", password(PASSWORD), refused("wrong_password")),
            // Alex's PIN, and sam has none.
            ("sam", pin(PIN), refused("pin_off")),
            ("alex", pin("271829"), refused("wrong_pin")),
            (
                "alex",
                json!({"pin": PIN, "password": ADMIN_PASSWORD}),
                (422, "unprocessable_entity".into()),
            ),
        ] {
            assert_eq!(home.open(&mut tv, name, body.clone()).await, expected);
            assert_eq!(home.server.watching(&mut tv).await, "", "{name} {body}");
        }
        for (name, body) in [
            ("sam", password(PASSWORD)),
            ("alex", pin(PIN)),
            ("alex", password(ADMIN_PASSWORD)),
            ("robin", json!({})),
        ] {
            assert_eq!(home.open(&mut tv, name, body).await, done());
            assert_eq!(home.server.watching(&mut tv).await, name);
        }
    }

    #[tokio::test]
    async fn only_a_grown_up_gets_out_of_a_kids_profile_but_signing_out_always_works() {
        let home = Home::new().await;
        home.set_pin("sam", PASSWORD, "2580").await;
        // A child's own secret is no way out either.
        let link = home
            .admin_does("POST /reset-link", "kim", Value::Null)
            .await;
        let secret = link.body["path"].as_str().unwrap().split_once('#').unwrap();
        let sent = json!({"secret": secret.1, "password": NEW_PASSWORD});
        home.server
            .ask_with("POST /v1/reset-password", sent, &[])
            .await;

        let mut tv = home.tv().await;
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        assert_eq!(
            list(&home.server, &tv).await,
            json!([["alex", "password"], ["sam", "pin_or_password"]])
        );
        for name in ["robin", "kim"] {
            assert_eq!(
                home.open(&mut tv, name, json!({})).await,
                refused("forbidden")
            );
        }
        let kims = password(NEW_PASSWORD);
        assert_eq!(
            home.open(&mut tv, "kim", kims.clone()).await,
            refused("forbidden")
        );
        assert_eq!(home.leave(&mut tv, "kim", kims).await, refused("forbidden"));
        assert_eq!(
            result(home.server.switch(&mut tv, "", json!({})).await),
            refused("forbidden")
        );
        assert_eq!(
            home.leave(&mut tv, "sam", json!({})).await,
            refused("secret_needed")
        );
        assert_eq!(
            home.leave(&mut tv, "sam", password(ADMIN_PASSWORD)).await,
            refused("wrong_password")
        );
        let nobodys = home.server.switch(&mut tv, "", pin("2580")).await;
        assert_eq!(nobodys.status, 422);
        assert_eq!(home.server.watching(&mut tv).await, "robin");

        assert_eq!(home.leave(&mut tv, "sam", pin("2580")).await, done());
        assert_eq!(home.server.watching(&mut tv).await, "");
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        assert_eq!(
            home.open(&mut tv, "alex", password(ADMIN_PASSWORD)).await,
            done()
        );
        // From a grown-up's profile everyone gets back to the picker.
        assert_eq!(
            result(home.server.switch(&mut tv, "", json!({})).await),
            done()
        );

        // Someone who is switched off lets nobody out, and is not on the picker.
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        home.admin_does("POST /switch-off", "sam", Value::Null)
            .await;
        for body in [pin("2580"), password(PASSWORD)] {
            let not_found = (404, "not_found".into());
            assert_eq!(
                home.leave(&mut tv, "sam", body.clone()).await,
                not_found.clone()
            );
            assert_eq!(home.open(&mut tv, "sam", body).await, not_found);
        }
        assert_eq!(list(&home.server, &tv).await, json!([["alex", "password"]]));
        // Without the switch number.
        let out = home
            .server
            .ask(&tv.token, "POST /v1/sign-out", Value::Null)
            .await;
        assert_eq!(out.status, 204);
        let me = home.server.ask(&tv.token, "GET /v1/me", Value::Null).await;
        assert_eq!(me.status, 401);
    }

    #[tokio::test]
    async fn a_household_only_opens_its_own_people() {
        let home = Home::new().await;
        let other = home.server.add_household(&home.admin, "cabin").await;
        let mut there = home.server.tv("cabin").await;
        assert_eq!(list(&home.server, &there).await, json!([]));
        assert_eq!(
            home.open(&mut there, "robin", json!({})).await,
            (404, "not_found".into())
        );
        let to_itself = home.server.switch(&mut there, &other, json!({})).await;
        assert_eq!(to_itself.status, 404);
        // No password: only the household's devices open it.
        let sent = json!({"name": "robin", "password": ""});
        let direct = home.server.ask_with("POST /v1/tokens", sent, &[]).await;
        assert_eq!(direct.status, 401);
    }

    #[tokio::test]
    async fn without_a_kids_profile_only_admins_and_people_with_a_pin_are_asked() {
        let home = Home::new().await;
        for name in ["robin", "kim"] {
            home.admin_does("DELETE ", name, Value::Null).await;
        }
        home.add("guest", None).await;
        let mut tv = home.tv().await;
        let asks = |sam: &str| json!([["alex", "password"], ["guest", "nothing"], ["sam", sam]]);
        assert_eq!(list(&home.server, &tv).await, asks("nothing"));
        assert_eq!(home.open(&mut tv, "sam", json!({})).await, done());
        home.set_pin("sam", PASSWORD, "2580").await;
        assert_eq!(list(&home.server, &tv).await, asks("pin_or_password"));
        assert_eq!(
            home.open(&mut tv, "sam", json!({})).await,
            refused("secret_needed")
        );
        let removed = home.admin_does("DELETE /pin", "sam", Value::Null).await;
        assert_eq!(removed.body["has_pin"], false);
        assert_eq!(list(&home.server, &tv).await, asks("nothing"));
    }

    /// Everything is checked again in the write that opens the profile.
    #[tokio::test]
    async fn what_changes_while_a_secret_is_checked_counts() {
        for (what, expected) in [
            ("nothing", None),
            ("POST /switch-off", Some(ErrorCode::NotFound)),
            ("move away", Some(ErrorCode::NotFound)),
            ("new pin", Some(ErrorCode::SecretNeeded)),
            ("another tab", Some(ErrorCode::ProfileChanged)),
            ("household off", Some(ErrorCode::Unauthorized)),
        ] {
            let home = Home::new().await;
            home.set_pin("sam", PASSWORD, "2580").await;
            let mut tv = home.tv().await;
            assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
            let by = guard(&home.server, &tv).await;
            let (app, sam) = (&home.server.app, Some(&*home.ids["sam"]));
            let typed = Some(Typed::Pin("2580".into()));
            let proof = check(app, &by, sam, typed, sam).await.unwrap();
            match what {
                "nothing" => {}
                "move away" => {
                    let nowhere = json!({"household_id": null});
                    let moved = home.admin_does("PATCH ", "sam", nowhere).await;
                    assert_eq!(moved.status, 200);
                }
                "new pin" => home.set_pin("sam", PASSWORD, "3690").await,
                "another tab" => {
                    let left = home.leave(&mut tv, "alex", password(ADMIN_PASSWORD)).await;
                    assert_eq!(left, done());
                }
                "household off" => {
                    let off = format!("POST /v1/accounts/{}/switch-off", home.household);
                    home.server.ask(&home.admin, &off, Value::Null).await;
                }
                _ => {
                    home.admin_does(what, "sam", Value::Null).await;
                }
            }
            let saved = save(app, &by, sam, proof, sam).await;
            let error = saved.err().map(|failure| format!("{:?}", failure.error));
            assert_eq!(error, expected.map(|code| format!("{code:?}")), "{what}");
        }

        // The same for a password, and for the lock: the profile got a rating cap meanwhile.
        let home = Home::new().await;
        let tv = home.tv().await;
        let by = guard(&home.server, &tv).await;
        let (app, sam) = (&home.server.app, Some(&*home.ids["sam"]));
        let typed = Some(Typed::Password(PASSWORD.into()));
        let proof = check(app, &by, sam, typed, sam).await.unwrap();
        let token = home.server.sign_in("sam", PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        let changed = home.server.ask(&token, "POST /v1/me/password", new).await;
        assert_eq!(changed.status, 204);
        let late = save(app, &by, sam, proof, sam).await.err().unwrap();
        assert!(matches!(late.error, ErrorCode::SecretNeeded));

        let mut tv = home.tv().await;
        assert_eq!(
            home.open(&mut tv, "sam", password(NEW_PASSWORD)).await,
            done()
        );
        let by = guard(&home.server, &tv).await;
        assert!(check(app, &by, None, None, None).await.unwrap().is_none());
        home.server
            .change(&home.admin, &home.ids["sam"], json!({"rating_cap": 12}))
            .await;
        let late = save(app, &by, None, None, None).await.err().unwrap();
        assert!(matches!(late.error, ErrorCode::Forbidden));
    }

    #[tokio::test]
    async fn wrong_pins_count_for_the_profile_on_all_devices_and_never_hold_up_the_password() {
        let home = Home::new().await;
        home.set_pin("sam", PASSWORD, "2580").await;
        let (mut tv, mut tablet) = (home.tv().await, home.tv().await);
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        // Tries on what wouldn't open anyway aren't counted.
        let other = home.server.add_household(&home.admin, "cabin").await;
        let mut elsewhere = home.server.tv("cabin").await;
        assert_ne!(other, home.household);
        assert_eq!(home.open(&mut elsewhere, "sam", pin("9999")).await.0, 404);
        for n in 0..5 {
            let device = if n % 2 == 0 { &mut tv } else { &mut tablet };
            assert_eq!(
                home.open(device, "sam", pin("9999")).await,
                refused("wrong_pin")
            );
        }
        let wait = async |tv: &mut Tv| {
            let answer = home.server.switch(tv, &home.ids["sam"], pin("2580")).await;
            let wait = answer.headers.get("retry-after");
            let wait = wait.map(|wait| wait.to_str().unwrap().to_owned());
            (answer.status, wait.unwrap_or_default())
        };
        // Also the right one, also on a new sign-in.
        let mut new = home.tv().await;
        for device in [&mut tv, &mut tablet, &mut new] {
            assert_eq!(wait(device).await, (429, "5".into()));
        }
        // Nobody else's profile waits.
        assert_eq!(
            home.open(&mut tablet, "alex", password(ADMIN_PASSWORD))
                .await,
            done()
        );
        home.wait(5000);
        assert_eq!(
            home.open(&mut tv, "sam", pin("9999")).await,
            refused("wrong_pin")
        );
        assert_eq!(wait(&mut tv).await, (429, "10".into()));

        // The password goes through, and clears it.
        assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
        assert_eq!(home.wrong_pins("sam").await, 0);
        assert_eq!(
            home.open(&mut tv, "sam", pin("9999")).await,
            refused("wrong_pin")
        );
        assert_eq!(home.open(&mut tv, "sam", pin("2580")).await, done());
        assert_eq!(home.wrong_pins("sam").await, 0, "in a row");
    }

    #[tokio::test]
    async fn a_hundred_wrong_pins_in_a_row_turn_the_pin_off_until_the_password_is_typed() {
        let home = Home::new().await;
        for way_back in ["sign in", "confirm", "open", "new password", "new pin"] {
            home.set_pin("sam", PASSWORD, "2580").await;
            let token = home.server.sign_in("sam", PASSWORD).await;
            let wrong = async |count: i64| {
                sqlx::query("UPDATE accounts SET pin_wrong = ? WHERE name = 'sam'")
                    .bind(count)
                    .execute(&home.server.app.db)
                    .await
                    .unwrap();
            };
            home.wait(15 * MINUTE);
            let mut tv = home.tv().await;
            wrong(99).await;
            assert_eq!(
                home.open(&mut tv, "sam", pin("9999")).await,
                refused("wrong_pin")
            );
            home.wait(24 * HOUR);
            // Nor does a new sign-in help.
            let mut tv = home.tv().await;
            assert_eq!(
                home.open(&mut tv, "sam", pin("2580")).await,
                refused("pin_off")
            );
            let picker = list(&home.server, &tv).await;
            assert_eq!(picker[3], json!(["sam", "password"]));

            let ask = async |token: &str, what: &str, body: Value| {
                let answer = home.server.ask(token, what, body).await;
                assert!(answer.status < 300, "{way_back}: {}", answer.body);
                answer.body
            };
            match way_back {
                "sign in" => {
                    home.server.sign_in("sam", PASSWORD).await;
                }
                "confirm" => {
                    ask(&token, "POST /v1/me/confirm", password(PASSWORD)).await;
                }
                "open" => {
                    assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
                }
                "new password" => {
                    let admin = home.server.admin().await;
                    let what = format!("POST /v1/accounts/{}/reset-link", home.ids["sam"]);
                    let link = ask(&admin, &what, Value::Null).await;
                    let (_, secret) = link["path"].as_str().unwrap().split_once('#').unwrap();
                    let sent = json!({"secret": secret, "password": PASSWORD});
                    ask("", "POST /v1/reset-password", sent).await;
                }
                _ => {
                    // Typed a moment before the last wrong one.
                    let token = home.server.sign_in("sam", PASSWORD).await;
                    wrong(100).await;
                    ask(&token, "POST /v1/me/pin", pin("2580")).await;
                }
            }
            assert_eq!(
                home.open(&mut tv, "sam", pin("2580")).await,
                done(),
                "{way_back}"
            );
        }
    }

    #[tokio::test]
    async fn pins_sent_at_the_same_moment_dont_all_pass() {
        let home = Home::new().await;
        home.set_pin("sam", PASSWORD, "2580").await;
        let tv = home.tv().await;
        let tries = (0..20).map(async |_| {
            let (code, _) = home.open(&mut tv.clone(), "sam", pin("9999")).await;
            code
        });
        let codes = futures_util::future::join_all(tries).await;
        let judged = codes.iter().filter(|code| **code == 403).count();
        assert!((1..=5).contains(&judged), "{codes:?}");
    }

    #[tokio::test]
    async fn a_pin_nobody_looked_at_is_not_counted() {
        let home = Home::new().await;
        home.set_pin("sam", PASSWORD, "2580").await;
        let mut tv = home.tv().await;
        home.server.app.passwords.be_too_busy();
        let (code, _) = home.open(&mut tv, "sam", pin("2580")).await;
        assert_eq!((code, home.wrong_pins("sam").await), (503, 0));
    }

    #[tokio::test]
    async fn a_screen_never_acts_for_someone_it_doesnt_show() {
        let home = Home::new().await;
        let mut tv = home.tv().await;
        let picker = tv.clone();
        assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
        let sams = tv.clone();
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        assert_ne!(sams.token, tv.token);
        assert!(sams.number < tv.number);

        let settings = async |token: &str, number: Option<&str>| {
            let token = format!("Bearer {token}");
            let mut headers = vec![("authorization", &*token)];
            headers.extend(number.map(|number| ("rustfin-switch-number", number)));
            let what = "PATCH /v1/me/settings";
            let answer = home.server.ask_with(what, json!({"a": 1}), &headers).await;
            result(answer)
        };
        let changed = refused("profile_changed");
        // Another tab of the same browser: it has the new cookie and its old number.
        assert_eq!(settings(&tv.token, Some(&sams.number)).await, changed);
        assert_eq!(settings(&tv.token, None).await, changed);
        for wrong in ["", "x", "-1"] {
            assert_eq!(settings(&tv.token, Some(wrong)).await, changed, "{wrong}");
        }
        // A press that was under way during the switch.
        assert_eq!(settings(&sams.token, Some(&sams.number)).await, changed);
        // Long gone.
        let old = settings(&picker.token, Some(&picker.number)).await;
        assert_eq!(old, (401, "unauthorized".into()));
        assert_eq!(settings(&tv.token, Some(&tv.number)).await, done());

        // The second half of a double click.
        let mut late = sams.clone();
        assert_eq!(home.open(&mut late, "robin", json!({})).await, changed);

        // A direct sign-in never needs the number, but a wrong one is refused there too.
        home.wait(1);
        let direct = home.server.sign_in("sam", PASSWORD).await;
        assert_eq!(settings(&direct, None).await, done());
        assert_eq!(settings(&direct, Some(&tv.number)).await, changed);
        let (key, _) = home.server.add_key(&direct).await;
        assert_eq!(settings(&key, None).await, done());
        assert_eq!(settings(&key, Some("0")).await, changed);
        // Nor does a screen from before a sign-out act for whoever signed in after it.
        let newer = home.tv().await;
        assert_eq!(
            result(
                home.server
                    .ask_tv(
                        &Tv {
                            token: newer.token,
                            number: picker.number,
                        },
                        "GET /v1/profiles",
                        Value::Null,
                    )
                    .await
            ),
            changed
        );
    }

    #[tokio::test]
    async fn a_grown_ups_profile_closes_after_4_hours_without_a_person() {
        let home = Home::new().await;
        let sams = async || {
            let mut tv = home.tv().await;
            assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
            tv
        };
        let by_itself = async |tv: &Tv| {
            let token = format!("Bearer {}", tv.token);
            let headers = [
                ("authorization", &*token),
                ("rustfin-switch-number", &tv.number),
                ("rustfin-background", "1"),
            ];
            let what = "GET /v1/libraries";
            result(home.server.ask_with(what, Value::Null, &headers).await)
        };
        let press = async |tv: &Tv| {
            let what = "GET /v1/libraries";
            result(home.server.ask_tv(tv, what, Value::Null).await)
        };

        // Used now and then, it stays.
        let mut tv = sams().await;
        for _ in 0..3 {
            home.wait(4 * HOUR - 2 * MINUTE);
            assert_eq!(press(&tv).await, done());
        }
        // A use soon after another one is written too, or this would be too late.
        home.wait(3 * MINUTE);
        assert_eq!(press(&tv).await, done());
        home.wait(4 * HOUR - 2 * MINUTE);
        assert_eq!(by_itself(&tv).await, done());
        // What a screen that is out of date sends doesn't keep it open either.
        let stale = Tv {
            number: "0".into(),
            ..tv.clone()
        };
        assert_eq!(press(&stale).await, refused("profile_changed"));
        home.wait(2 * MINUTE);
        assert_eq!(press(&tv).await, refused("profile_changed"));
        assert_eq!(press(&tv).await, refused("profile_changed"));
        assert_eq!(home.server.watching(&mut tv).await, "");
        assert_eq!(press(&tv).await, refused("profile_needed"));

        // Also when the first to come is the app itself, and it stays closed.
        let mut tv = sams().await;
        home.wait(4 * HOUR);
        assert_eq!(by_itself(&tv).await, refused("profile_changed"));
        assert_eq!(home.server.watching(&mut tv).await, "");

        // A kids' profile stays, and so does someone who signed in themselves.
        let mut tv = home.tv().await;
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        let direct = home.server.sign_in("sam", PASSWORD).await;
        home.wait(24 * HOUR);
        assert_eq!(press(&tv).await, done());
        let me = home.server.ask(&direct, "GET /v1/me", Value::Null).await;
        assert_eq!(me.body["account"]["name"], "sam");
    }

    /// Whatever ends a profile does so on every device that shows it, and leaves the others alone.
    #[tokio::test]
    async fn a_profile_closes_when_its_person_changes() {
        for (name, call, body, expected) in [
            // More rights than when it was opened.
            ("kim", "PATCH ", json!({"rating_cap": 13}), ""),
            ("sam", "PATCH ", json!({"role": "admin"}), ""),
            // Not more: it stays, and is locked from now on.
            ("kim", "PATCH ", json!({"rating_cap": 11}), "kim"),
            ("sam", "PATCH ", json!({"rating_cap": 16}), "sam"),
            ("alex", "PATCH ", json!({"role": "regular"}), "alex"),
            ("sam", "PATCH ", json!({"name": "sammy"}), "sammy"),
            // The household's password still works, so only the profile is gone.
            ("sam", "POST /switch-off", Value::Null, ""),
            ("sam", "POST /require-password", Value::Null, ""),
            ("sam", "DELETE ", Value::Null, ""),
            ("kim", "DELETE ", Value::Null, ""),
            ("sam", "PATCH ", json!({"household_id": null}), ""),
            ("sam", "recover", Value::Null, ""),
        ] {
            let home = Home::new().await;
            let strong = json!({"current": PASSWORD, "new": NEW_PASSWORD});
            let token = home.server.sign_in("sam", PASSWORD).await;
            let answer = home
                .server
                .ask(&token, "POST /v1/me/password", strong)
                .await;
            assert_eq!(answer.status, 204);
            // Someone else has to stay an admin.
            home.server.add(&home.admin, "guest", "admin").await;
            let guest = home.server.sign_in("guest", ADMIN_PASSWORD).await;

            let secret = match name {
                "alex" => password(ADMIN_PASSWORD),
                "sam" => password(NEW_PASSWORD),
                _ => json!({}),
            };
            let (mut tv, mut other) = (home.tv().await, home.tv().await);
            assert_eq!(home.open(&mut tv, name, secret).await, done());
            assert_eq!(home.open(&mut other, "robin", json!({})).await, done());
            if call == "recover" {
                home.server.recover(name).await;
            } else {
                let (method, rest) = call.split_once(' ').unwrap();
                let what = format!("{method} /v1/accounts/{}{rest}", home.ids[name]);
                let answer = home.server.ask(&guest, &what, body.clone()).await;
                assert_eq!(answer.status, 200, "{}", answer.body);
            }
            let press = home
                .server
                .ask_tv(&tv, "GET /v1/libraries", Value::Null)
                .await;
            if expected.is_empty() {
                assert_eq!(result(press), refused("profile_changed"), "{call} {body}");
            } else {
                assert_eq!(result(press), done(), "{call} {body}");
            }
            assert_eq!(
                home.server.watching(&mut tv).await,
                expected,
                "{call} {body}"
            );
            assert_eq!(home.server.watching(&mut other).await, "robin");
        }
    }

    #[tokio::test]
    async fn a_kids_profile_is_locked_from_the_moment_it_has_a_rating_cap() {
        let home = Home::new().await;
        let mut tv = home.tv().await;
        assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
        home.server
            .change(&home.admin, &home.ids["sam"], json!({"rating_cap": 16}))
            .await;
        let leave = home.server.switch(&mut tv, "", json!({})).await;
        assert_eq!(result(leave), refused("forbidden"));
    }

    #[tokio::test]
    async fn a_new_password_closes_that_persons_profile_on_the_other_devices() {
        let home = Home::new().await;
        let (mut here, mut there) = (home.tv().await, home.tv().await);
        for tv in [&mut here, &mut there] {
            assert_eq!(home.open(tv, "sam", password(PASSWORD)).await, done());
        }
        let direct = home.server.sign_in("sam", PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        let changed = home.server.ask_tv(&here, "POST /v1/me/password", new).await;
        assert_eq!(changed.status, 204);
        assert_eq!(home.server.watching(&mut here).await, "sam");
        assert_eq!(home.server.watching(&mut there).await, "");
        let me = home.server.ask(&direct, "GET /v1/me", Value::Null).await;
        assert_eq!(me.status, 401);
    }

    /// Whoever only knew the old password is out, and so is whoever they let in.
    #[tokio::test]
    async fn what_ends_a_household_signs_out_every_device_it_signed_in() {
        for what in [
            "new password",
            "POST /switch-off",
            "POST /require-password",
            "DELETE ",
        ] {
            let home = Home::new().await;
            let (mut tv, picker) = (home.tv().await, home.tv().await);
            assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
            let direct = home.server.sign_in("sam", PASSWORD).await;
            let account = format!("/v1/accounts/{}", home.household);
            if what == "new password" {
                let link = format!("POST {account}/reset-link");
                let link = home.server.ask(&home.admin, &link, Value::Null).await;
                let (_, secret) = link.body["path"].as_str().unwrap().split_once('#').unwrap();
                let weak = json!({"secret": secret, "password": "short"});
                let sent = json!({"secret": secret, "password": PASSWORD});
                for (sent, status) in [(weak, 422), (sent, 200)] {
                    let what = "POST /v1/reset-password";
                    let answer = home.server.ask_with(what, sent, &[]).await;
                    assert_eq!(answer.status, status, "{}", answer.body);
                }
                let old = json!({"name": "home", "password": HOUSEHOLD_PASSWORD});
                let old = home.server.ask_with("POST /v1/tokens", old, &[]).await;
                assert_eq!(old.status, 401);
            } else {
                let (method, rest) = what.split_once(' ').unwrap();
                let call = format!("{method} {account}{rest}");
                let answer = home.server.ask(&home.admin, &call, Value::Null).await;
                assert_eq!(answer.status, 200, "{}", answer.body);
                assert_eq!(answer.body["still_let_in_by"], Value::Null);
            }
            for (token, status) in [(&tv.token, 401), (&picker.token, 401), (&direct, 200)] {
                let me = home.server.ask(token, "GET /v1/me", Value::Null).await;
                assert_eq!(me.status, status, "{what}");
            }
            // Its people stay.
            let everyone = home
                .server
                .ask(&home.admin, "GET /v1/accounts", Value::Null)
                .await;
            let everyone = everyone.body.as_array().unwrap().clone();
            let robin = everyone.iter().find(|one| one["name"] == "robin").unwrap();
            let its = if what == "DELETE " {
                Value::Null
            } else {
                json!(home.household)
            };
            assert_eq!(robin["household_id"], its, "{what}");
        }
    }

    #[tokio::test]
    async fn an_admin_reads_that_the_households_password_still_lets_someone_in() {
        let home = Home::new().await;
        let let_in = json!({"id": home.household, "name": "home"});
        for (what, name, expected) in [
            ("POST /switch-off", "sam", let_in.clone()),
            ("POST /require-password", "sam", let_in.clone()),
            ("DELETE ", "sam", let_in),
            ("household off", "", Value::Null),
            ("POST /switch-off", "robin", Value::Null),
            ("DELETE ", "robin", Value::Null),
        ] {
            if what == "household off" {
                let off = format!("POST /v1/accounts/{}/switch-off", home.household);
                home.server.ask(&home.admin, &off, Value::Null).await;
                continue;
            }
            let answer = home.admin_does(what, name, Value::Null).await;
            assert_eq!(answer.status, 200, "{}", answer.body);
            assert_eq!(answer.body["still_let_in_by"], expected, "{what} {name}");
        }
    }

    #[tokio::test]
    async fn nobody_without_a_password_or_a_cap_stays_beside_a_kids_profile() {
        let home = Home::new().await;
        let (server, admin) = (&home.server, &home.admin);
        let conflict = |answer: Answer, names: Value| {
            assert_eq!(answer.status, 409, "{}", answer.body);
            assert_eq!(answer.body["names"], names);
        };
        let new = |name: &str, more: Value| {
            let mut new = json!({"name": name, "role": "regular"});
            new.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            new
        };
        let inside = json!({"household_id": home.household});
        // Adding one, moving one in, and taking a cap away.
        let added = server
            .ask(admin, "POST /v1/accounts", new("guest", inside.clone()))
            .await;
        conflict(added, json!(["guest"]));
        let guest = server
            .ask(admin, "POST /v1/accounts", new("guest", json!({})))
            .await;
        let guest = guest.body["id"].as_str().unwrap().to_owned();
        let guests = format!("PATCH /v1/accounts/{guest}");
        conflict(
            server.ask(admin, &guests, inside.clone()).await,
            json!(["guest"]),
        );
        let no_cap = json!({"rating_cap": null});
        conflict(
            home.admin_does("PATCH ", "kim", no_cap.clone()).await,
            json!(["kim"]),
        );
        // Both at once is fine.
        let as_a_kid = json!({"household_id": home.household, "rating_cap": 6});
        assert_eq!(server.ask(admin, &guests, as_a_kid).await.status, 200);

        // Setting a cap, and moving a kids' profile in. Being switched off is no excuse.
        let cabin = server.add_household(admin, "cabin").await;
        let to_cabin = json!({"household_id": cabin, "rating_cap": null});
        assert_eq!(server.ask(admin, &guests, to_cabin).await.status, 200);
        let off = format!("POST /v1/accounts/{guest}/switch-off");
        assert_eq!(server.ask(admin, &off, Value::Null).await.status, 200);
        let kid = json!({"household_id": cabin, "rating_cap": 6});
        conflict(
            server
                .ask(admin, "POST /v1/accounts", new("a kid", kid))
                .await,
            json!(["guest"]),
        );
        let to_cabin = json!({"household_id": cabin});
        conflict(
            home.admin_does("PATCH ", "robin", to_cabin.clone()).await,
            json!(["guest"]),
        );
        assert_eq!(home.admin_does("PATCH ", "sam", to_cabin).await.status, 200);
        let cap = json!({"rating_cap": 6});
        conflict(
            home.admin_does("PATCH ", "sam", cap).await,
            json!(["guest"]),
        );

        // Taking a password away: no route does it, but none could.
        let parts = axum::http::Request::get("/")
            .header("authorization", format!("Bearer {admin}"))
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [192, 168, 77, 5],
                1,
            ))));
        let mut parts = parts.body(()).unwrap().into_parts().0;
        let by = ConfirmedAdmin::from_request_parts(&mut parts, &server.app);
        let by = by.await.ok().unwrap();
        home.server
            .change(admin, &home.ids["sam"], inside.clone())
            .await;
        let mut change = Change::start(&server.app, &by).await.unwrap();
        sqlx::query(
            "UPDATE accounts SET password_hash = NULL, password_stamp = NULL WHERE name = 'sam'",
        )
        .execute(&mut **change)
        .await
        .unwrap();
        let late = change.save(What::PasswordChanged, ("", "")).await;
        assert_eq!(late.err().unwrap().names, ["sam"]);

        // A restored database can hold one, and then other changes still work.
        sqlx::query(
            "UPDATE accounts SET password_hash = NULL, password_stamp = NULL WHERE name = 'sam'",
        )
        .execute(&server.app.db)
        .await
        .unwrap();
        assert_eq!(
            home.admin_does("PATCH ", "robin", json!({"rating_cap": 7}))
                .await
                .status,
            200
        );
        let mut tv = home.tv().await;
        assert_eq!(
            home.open(&mut tv, "sam", json!({})).await,
            refused("secret_needed")
        );
        assert_eq!(
            home.open(&mut tv, "sam", password("")).await,
            refused("wrong_password")
        );
    }

    #[tokio::test]
    async fn a_password_counts_only_for_its_own_person_until_the_next_switch() {
        let home = Home::new().await;
        home.set_pin("alex", ADMIN_PASSWORD, PIN).await;
        let mut tv = home.tv().await;
        let keys = async |tv: &Tv| {
            let answer = home
                .server
                .ask_tv(tv, "GET /v1/api-keys", Value::Null)
                .await;
            result(answer)
        };
        let confirm = async |tv: &Tv, typed: &str| {
            let what = "POST /v1/me/confirm";
            result(home.server.ask_tv(tv, what, password(typed)).await)
        };
        let needed = refused("password_needed");
        assert_eq!(home.open(&mut tv, "alex", pin(PIN)).await, done());
        assert_eq!(keys(&tv).await, needed, "a PIN is not enough");
        for wrong in [HOUSEHOLD_PASSWORD, PASSWORD, PIN] {
            assert_eq!(confirm(&tv, wrong).await, refused("wrong_password"));
        }
        assert_eq!(confirm(&tv, ADMIN_PASSWORD).await.0, 204);
        assert_eq!(keys(&tv).await, done());
        // The same person again, after someone else could have sat down.
        assert_eq!(home.open(&mut tv, "alex", pin(PIN)).await, done());
        assert_eq!(keys(&tv).await, needed);
        let alexs = password(ADMIN_PASSWORD);
        assert_eq!(home.open(&mut tv, "alex", alexs.clone()).await, done());
        assert_eq!(keys(&tv).await, done());

        // Sam becomes an admin later: alex's password said nothing about sam.
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        let token = home.server.sign_in("sam", PASSWORD).await;
        home.server.ask(&token, "POST /v1/me/password", new).await;
        home.set_pin("sam", NEW_PASSWORD, PIN).await;
        home.server
            .change(&home.admin, &home.ids["sam"], json!({"role": "admin"}))
            .await;
        assert_eq!(home.open(&mut tv, "sam", pin(PIN)).await, done());
        assert_eq!(keys(&tv).await, needed);
        assert_eq!(confirm(&tv, ADMIN_PASSWORD).await.0, 403);
    }

    #[tokio::test]
    async fn a_password_checked_before_a_switch_confirms_nobody_after_it() {
        let home = Home::new().await;
        let mut tv = home.tv().await;
        assert_eq!(
            home.open(&mut tv, "alex", password(ADMIN_PASSWORD)).await,
            done()
        );
        let late = guard(&home.server, &tv).await.session;
        let mut db = home.server.app.db.acquire().await.unwrap();
        let now = home.server.app.clock.now();
        assert!(late.again(&mut db, now).await.is_ok());
        // An unused profile keeps its token, so here only the number tells.
        sqlx::query("UPDATE sessions SET watching_id = NULL WHERE id = ?")
            .bind(&late.id)
            .execute(&mut *db)
            .await
            .unwrap();
        let refused = late.again(&mut db, now).await.err().unwrap();
        assert!(matches!(refused.error, ErrorCode::ProfileChanged));
    }

    #[tokio::test]
    async fn a_pin_is_hard_enough_and_only_for_someone_with_a_password() {
        let home = Home::new().await;
        let sam = home.server.sign_in("sam", PASSWORD).await;
        let set = async |token: &str, typed: &str| {
            let what = "POST /v1/me/pin";
            home.server.ask(token, what, pin(typed)).await.status
        };
        for (typed, for_sam, for_alex) in [
            ("2580", 204, 422),
            ("25801", 204, 422),
            (PIN, 204, 204),
            ("27182845", 204, 204),
            ("112233", 204, 204),
            ("258", 422, 422),
            ("271828459", 422, 422),
            ("27182a", 422, 422),
            ("\u{0662}\u{0667}\u{0661}\u{0668}", 422, 422),
            ("777777", 422, 422),
            ("234567", 422, 422),
            ("876543", 422, 422),
            ("890123", 422, 422),
            ("272727", 422, 422),
        ] {
            assert_eq!(set(&sam, typed).await, for_sam, "{typed}");
            assert_eq!(set(&home.admin, typed).await, for_alex, "{typed}");
        }
        // It signs nobody in.
        let sent = json!({"name": "sam", "password": "27182845"});
        let answer = home.server.ask_with("POST /v1/tokens", sent, &[]).await;
        assert_eq!(answer.status, 401);
        let mut tv = home.tv().await;
        assert_eq!(home.open(&mut tv, "robin", json!({})).await, done());
        let robins = home.server.ask_tv(&tv, "POST /v1/me/pin", pin(PIN)).await;
        assert_eq!(result(robins), refused("password_needed"));
        let db = &home.server.app.db;
        let past_the_routes =
            sqlx::query("UPDATE accounts SET pin_hash = 'x', pin_stamp = 'x' WHERE name = 'robin'");
        assert!(past_the_routes.execute(db).await.is_err());
        let stored: String = sqlx::query_scalar("SELECT pin_hash FROM accounts WHERE name = 'sam'")
            .fetch_one(db)
            .await
            .unwrap();
        assert!(stored.starts_with("$argon2id$"));
    }

    #[tokio::test]
    async fn becoming_an_admin_takes_a_short_pin_away() {
        let home = Home::new().await;
        let token = home.server.sign_in("sam", PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        home.server.ask(&token, "POST /v1/me/password", new).await;
        for (typed, stays) in [("25801", false), (PIN, true)] {
            home.server
                .change(&home.admin, &home.ids["sam"], json!({"role": "regular"}))
                .await;
            home.set_pin("sam", NEW_PASSWORD, typed).await;
            let admin = json!({"role": "admin"});
            let answer = home.admin_does("PATCH ", "sam", admin).await;
            assert_eq!(answer.body["has_pin"], stays, "{}", answer.body);
        }
        // One that was judged by the other rule a moment before.
        let passwords = &home.server.app.passwords;
        let short = passwords.make_pin(&"2580".into(), Role::Regular).await;
        let mut db = home.server.app.db.acquire().await.unwrap();
        let late = save_pin(&mut db, &home.ids["sam"], &short.unwrap()).await;
        assert!(matches!(late.err().unwrap().error, ErrorCode::Conflict));
        drop(db);
        home.server.recover("sam").await;
        assert_eq!(home.wrong_pins("sam").await, 0);
        let has_pin: bool =
            sqlx::query_scalar("SELECT pin_hash IS NOT NULL FROM accounts WHERE name = 'sam'")
                .fetch_one(&home.server.app.db)
                .await
                .unwrap();
        assert!(!has_pin, "recover-admin clears it");
    }

    #[tokio::test]
    async fn a_household_has_a_name_and_a_password_and_nothing_else() {
        let home = Home::new().await;
        let (server, admin) = (&home.server, &home.admin);
        let add = async |name: &str, password: &str| {
            let new = json!({"name": name, "password": password});
            server.ask(admin, "POST /v1/households", new).await.status
        };
        assert_eq!(add("HOME", HOUSEHOLD_PASSWORD).await, 409);
        assert_eq!(add("alex", HOUSEHOLD_PASSWORD).await, 409);
        assert_eq!(add("cabin", "short").await, 422);
        let what = format!("PATCH /v1/accounts/{}", home.household);
        let change = async |new: Value| server.ask(admin, &what, new).await;
        for new in [
            json!({"role": "admin"}),
            json!({"role": "regular"}),
            json!({"rating_cap": 6}),
            json!({"libraries": []}),
            json!({"household_id": home.household}),
        ] {
            assert_eq!(change(new.clone()).await.status, 422, "{new}");
        }
        let renamed = change(json!({"name": "our home"})).await.body;
        assert_eq!(
            json!([
                renamed["name"],
                renamed["role"],
                renamed["has_password"],
                renamed["libraries"]
            ]),
            json!(["our home", null, true, []])
        );
        // Only a household has people.
        for not_one in ["none", &home.ids["alex"]] {
            let into = json!({"household_id": not_one});
            assert_eq!(home.admin_does("PATCH ", "sam", into).await.status, 422);
        }
        // It counts as nobody's admin, and can't become one.
        let password = ADMIN_PASSWORD.into();
        let made = server.app.passwords.make(&password, "x", Role::Admin);
        let password = made.await.unwrap();
        let refused = accounts::recover_admin(&server.app.db, "Our Home", &password, 0).await;
        assert_eq!(refused.err().unwrap().names, ["alex"]);
        let tv = server.tv("our home").await;
        assert_eq!(list(server, &tv).await.as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn admins_see_who_signed_a_device_in_and_who_is_watching() {
        let home = Home::new().await;
        let mut tv = home.tv().await;
        home.tv().await;
        assert_eq!(home.open(&mut tv, "sam", password(PASSWORD)).await, done());
        let phone = home.server.sign_in("sam", PASSWORD).await;
        let list = async |answer: Answer| {
            let mut lines: Vec<String> = answer
                .body
                .as_array()
                .unwrap()
                .iter()
                .map(|device| {
                    let json = [&device["account_name"], &device["watching_name"]];
                    json!(json).to_string()
                })
                .collect();
            lines.sort();
            lines
        };
        let all = "GET /v1/devices";
        let all = list(home.server.ask(&home.admin, all, Value::Null).await).await;
        assert_eq!(
            all,
            [
                r#"["alex","alex"]"#,
                r#"["home","sam"]"#,
                r#"["home",null]"#,
                r#"["sam","sam"]"#
            ]
        );
        let mine = "GET /v1/me/devices";
        for answer in [
            home.server.ask(&phone, mine, Value::Null).await,
            home.server.ask_tv(&tv, mine, Value::Null).await,
        ] {
            assert_eq!(list(answer).await, [r#"["sam","sam"]"#]);
        }
    }

    #[tokio::test]
    async fn a_browser_gets_its_new_token_only_as_a_cookie() {
        let home = Home::new().await;
        let host = ("host", "192.168.1.2:8420");
        let sent = json!({"name": "home", "password": HOUSEHOLD_PASSWORD});
        let answer = home
            .server
            .ask_with("POST /v1/sign-in", sent, &[host])
            .await;
        let cookie_of = |answer: &Answer| {
            let cookie = answer.headers["set-cookie"].to_str().unwrap();
            cookie.split(';').next().unwrap().to_owned()
        };
        let (old, number) = (cookie_of(&answer), answer.body["switch_number"].to_string());
        let headers = [host, ("cookie", &*old), ("rustfin-switch-number", &*number)];
        let what = format!("POST /v1/profiles/{}/open", home.ids["robin"]);
        let answer = home.server.ask_with(&what, json!({}), &headers).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["token"], Value::Null);
        assert!(!answer.body.to_string().contains("rf_s_"));
        let new = cookie_of(&answer);
        assert_ne!(new, old);
        let me = home
            .server
            .ask_with("GET /v1/me", Value::Null, &[host, ("cookie", &new)])
            .await;
        assert_eq!(me.body["account"]["name"], "robin");
        assert_eq!(me.body["household"]["name"], "home");
        // An app gets it in the answer, and no cookie.
        let mut tv = home.tv().await;
        let answer = home
            .server
            .switch(&mut tv, &home.ids["robin"], json!({}))
            .await;
        assert!(!answer.headers.contains_key("set-cookie"));
    }
}
