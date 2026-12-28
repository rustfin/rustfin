//! Signing in and out, and one's own password.

use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header::USER_AGENT},
    response::IntoResponse,
};
use axum_extra::extract::CookieJar;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change, Household, Reason},
    activity::{Entry, What},
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    db,
    logging::Secret,
    passwords::{NewPassword, Right},
    restore,
    sessions::{self, Anyone, Session, SignedIn},
    tries::{self, Whose},
    visitor::Visitor,
};

/// Plenty for a name and two passwords of the longest kind.
pub const BODY_LIMIT: usize = 4 * 1024;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(sign_in))
        .routes(routes!(create_token))
        .routes(routes!(sign_out))
        .routes(routes!(me))
        .routes(routes!(change_password))
        .routes(routes!(confirm_password))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Credentials {
    #[schema(max_length = 64)]
    name: String,
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

/// Who is there, on this device.
#[derive(Serialize, ToSchema)]
pub struct Me {
    /// Who is signed in or, on a household's device, who is watching. None: nobody is picked, so the
    /// device can only list the household's profiles, open one, or sign out.
    account: Option<Account>,
    /// The household that signed this device in. None: a person did, so there are no profiles.
    household: Option<Household>,
    /// The header `Rustfin-Switch-Number` of every call from a screen that shows this person. It goes up
    /// whenever that changes. None for an API key.
    switch_number: Option<i64>,
    /// This device's ID in the list of devices. None for an API key.
    device_id: Option<String>,
}

impl From<Session> for Me {
    fn from(session: Session) -> Self {
        Self {
            device_id: (!session.is_key()).then_some(session.id),
            account: session.person,
            household: session.household,
            switch_number: session.switch_number,
        }
    }
}

#[derive(Serialize, ToSchema)]
struct NewToken {
    /// Send it with every request, as `Authorization: Bearer <token>`. It is shown only now.
    token: String,
    #[serde(flatten)]
    me: Me,
}

/// What the check of a password needs from the account.
#[derive(FromRow)]
pub struct Login {
    id: String,
    name: String,
    password_hash: Option<String>,
    pub password_stamp: Option<String>,
}

/// Checks a password, wherever it was typed, within the limits on wrong tries. None: it is wrong.
/// Without a `login`, `typed_name` is what the tries are counted for. The right one also gives a PIN that
/// stopped after wrong tries back.
async fn check(
    app: &App,
    login: Option<&Login>,
    typed_name: &str,
    typed: &Secret,
    network: &str,
    signed_in_here: bool,
) -> Result<Option<Right>, Failure> {
    let whose = match login {
        Some(login) => Whose::Account {
            id: login.id.clone(),
            stamp: login.password_stamp.clone(),
        },
        None => Whose::Nobody(Sha256::digest(accounts::name_key(typed_name)).into()),
    };
    let now = app.clock.now();
    let one = app.tries.start(whose, network, signed_in_here, now);
    let one = one.map_err(|wait| {
        // The same words whether or not there is such an account.
        Failure::from(ErrorCode::TooManyRequests)
            .message("Too many wrong passwords. Wait a little, then try again.")
            .retry_after(wait)
    })?;
    let stored = login.and_then(|login| login.password_hash.clone());
    let name = login.map_or("", |login| &login.name);
    let checked = app.passwords.check(typed, stored, name).await;
    match &checked {
        Err(_) => app.tries.not_judged(one),
        Ok(Some(_)) => {
            app.tries.right(one);
            sqlx::query("UPDATE accounts SET pin_wrong = 0 WHERE id = ? AND pin_wrong > 0")
                .bind(login.map(|login| &login.id))
                .execute(&app.db)
                .await?;
        }
        // It was counted as wrong from the start.
        Ok(None) => {}
    }
    checked
}

fn wrong() -> Failure {
    Failure::from(ErrorCode::Unauthorized).message("The name or the password is wrong.")
}

/// Someone whose password was right a moment ago, but who isn't signed in yet.
struct Checked {
    login: Login,
    right: Right,
}

/// The first half of signing in: takes a while, on purpose.
async fn check_sign_in(
    app: &App,
    visitor: &Visitor,
    sent: &Credentials,
) -> Result<Checked, Failure> {
    let login: Option<Login> = sqlx::query_as(
        "SELECT id, name, password_hash, password_stamp FROM accounts WHERE name_key = ?",
    )
    .bind(accounts::name_key(&sent.name))
    .fetch_optional(&app.db)
    .await?;
    let network = tries::network(visitor.address);
    let id = login.as_ref().map(|login| &login.id);
    let signed_in_here = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE account_id = ? AND network = ?)",
    )
    .bind(id)
    .bind(&network)
    .fetch_one(&app.db)
    .await?;
    let right = check(
        app,
        login.as_ref(),
        &sent.name,
        &sent.password,
        &network,
        signed_in_here,
    )
    .await?;
    match (login, right) {
        (Some(login), Some(right)) => Ok(Checked { login, right }),
        (login, _) => {
            // People type their password in the wrong field, so an unknown name is cut short.
            let start: String = sent.name.trim().chars().take(3).collect();
            let unknown = (String::new(), format!("{start}…"));
            let (id, name) = login.map_or(unknown, |login| (login.id, login.name));
            refused(app, visitor, (&id, &name)).await?;
            Err(wrong())
        }
    }
}

async fn refused(app: &App, visitor: &Visitor, about: (&str, &str)) -> Result<(), Failure> {
    let entry = Entry {
        at: app.clock.now(),
        what: What::SignInRefused,
        about,
        by: None,
        address: Some(visitor.address),
    };
    Ok(entry.add(&mut *app.db.acquire().await?).await?)
}

/// The second half: saves the sign-in, if in that same write the account is still on and the
/// password is still the one that was checked.
async fn save_sign_in(
    app: &App,
    visitor: &Visitor,
    device: &str,
    Checked { login, right }: Checked,
) -> Result<(Secret, Me), Failure> {
    let now = app.clock.now();
    let (token, token_hash) = sessions::new_token(sessions::SESSION_TOKEN);
    let mut change = db::change(&app.db).await?;
    let saved = sqlx::query(
        "INSERT INTO sessions
             (id, account_id, token_hash, device, network, created_at, used_at, confirmed_at, switch_number)
         SELECT ?1, id, ?2, ?3, ?4, ?5, ?5, ?5, ?5 FROM accounts
         WHERE id = ?6 AND password_stamp = ?7 AND id NOT IN (SELECT account_id FROM account_off)",
    )
    .bind(db::random_id())
    .bind(&token_hash[..])
    .bind(device)
    .bind(tries::network(visitor.address))
    .bind(now)
    .bind(&login.id)
    .bind(&login.password_stamp)
    .execute(&mut *change)
    .await?;
    if saved.rows_affected() == 0 {
        let account = accounts::find(&mut change, &login.id).await?;
        drop(change);
        refused(app, visitor, (&login.id, &login.name)).await?;
        return Err(account.map_or_else(wrong, |account| why_off(&account)));
    }
    // The same password, so the stamp stays: whoever remembers it must not see a change.
    sqlx::query(
        "UPDATE accounts SET password_meets = ?, password_hash = coalesce(?, password_hash)
         WHERE id = ?",
    )
    .bind(right.meets)
    .bind(right.better_hash)
    .bind(&login.id)
    .execute(&mut *change)
    .await?;
    let person = (&*login.id, &*login.name);
    let entry = Entry {
        at: now,
        what: What::SignIn,
        about: person,
        by: Some(person),
        address: Some(visitor.address),
    };
    entry.add(&mut change).await?;
    let session = sessions::find(&mut change, &token_hash, visitor.address, now).await?;
    let session = session.ok_or_else(sessions::not_signed_in)?;
    change.commit().await?;
    Ok((token, session.into()))
}

/// Signs in someone whose account was made a moment ago, on the browser that made it.
pub async fn sign_in_new(
    app: &App,
    visitor: &Visitor,
    headers: &HeaderMap,
    (id, name): (String, String),
    password: NewPassword,
) -> Result<(CookieJar, Json<Me>), Failure> {
    let checked = Checked {
        login: Login {
            id,
            name,
            password_hash: None,
            password_stamp: Some(password.stamp),
        },
        right: Right {
            meets: password.meets,
            better_hash: None,
        },
    };
    let (token, me) = save_sign_in(app, visitor, &device_name(headers), checked).await?;
    Ok((sessions::cookie(&token, visitor.https), Json(me)))
}

/// Only for someone who typed the right password.
fn why_off(account: &Account) -> Failure {
    let message = match account.off.first() {
        Some(Reason::SwitchedOff) => "This account is switched off. Ask an admin to switch it on.",
        Some(Reason::NeedsPassword) => {
            "This account needs a new password. Ask an admin for a link to set one."
        }
        Some(Reason::RestoreReview) => {
            "This account came back from a backup. Ask an admin to look at it."
        }
        // It got a new password while the old one was being checked.
        None => return wrong(),
    };
    Failure::from(ErrorCode::AccountOff).message(message)
}

fn device_name(headers: &HeaderMap) -> String {
    let agent = headers.get(USER_AGENT);
    sessions::device_name(agent.and_then(|agent| agent.to_str().ok()))
}

/// Sign in with a cookie. For Rustfin's own web app: other apps use `createToken`.
///
/// With a household's name nobody is watching yet: `account` is none, and `listProfiles` comes next.
#[utoipa::path(
    post,
    path = "/sign-in",
    operation_id = "signIn",
    security(()),
    request_body = Credentials,
    responses(
        (status = 200, description = "Signed in. The cookie comes along", body = Me),
        (status = 401, description = "The name or the password is wrong", body = ApiError),
        (status = 403, description = "The account is off, or the request came from another website", body = ApiError),
        (status = 429, description = "Too many wrong passwords. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn sign_in(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<Credentials>,
) -> Result<(CookieJar, Json<Me>), Failure> {
    let checked = check_sign_in(&app, &visitor, &sent).await?;
    let (token, me) = save_sign_in(&app, &visitor, &device_name(&headers), checked).await?;
    Ok((sessions::cookie(&token, visitor.https), Json(me)))
}

/// Sign in with a token, for any app.
///
/// With a household's name nobody is watching yet: `account` is none, and `listProfiles` comes next.
#[utoipa::path(
    post,
    path = "/tokens",
    operation_id = "createToken",
    security(()),
    request_body = Credentials,
    responses(
        (status = 200, description = "Signed in", body = NewToken),
        (status = 401, description = "The name or the password is wrong", body = ApiError),
        (status = 403, description = "The account is off", body = ApiError),
        (status = 429, description = "Too many wrong passwords. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn create_token(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<Credentials>,
) -> Result<Json<NewToken>, Failure> {
    let checked = check_sign_in(&app, &visitor, &sent).await?;
    let (token, me) = save_sign_in(&app, &visitor, &device_name(&headers), checked).await?;
    #[expect(clippy::disallowed_methods, reason = "this is how the app gets it")]
    let token = token.expose_secret().to_owned();
    Ok(Json(NewToken { token, me }))
}

/// Sign this device out. It works from every screen and every profile, and needs no switch number.
#[utoipa::path(
    post,
    path = "/sign-out",
    operation_id = "signOut",
    responses((status = 204, description = "Signed out"), GuardErrors, CommonErrors)
)]
async fn sign_out(
    Anyone(session): Anyone,
    visitor: Visitor,
    State(app): State<App>,
) -> Result<impl IntoResponse, Failure> {
    session.refuse_key()?;
    let mut change = db::change(&app.db).await?;
    let signed_in: Option<(String, String)> = sqlx::query_as(
        "SELECT a.id, a.name FROM sessions s JOIN accounts a ON a.id = s.account_id WHERE s.id = ?",
    )
    .bind(&session.id)
    .fetch_optional(&mut *change)
    .await?;
    // Another click was first.
    let (id, name) = signed_in.ok_or_else(sessions::not_signed_in)?;
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&session.id)
        .execute(&mut *change)
        .await?;
    let person = session.person.as_ref();
    let by = person.map_or((&*id, &*name), |person| (&person.id, &person.name));
    let entry = Entry {
        at: app.clock.now(),
        what: What::SignOut,
        about: (&id, &name),
        by: Some(by),
        address: Some(session.address),
    };
    entry.add(&mut change).await?;
    change.commit().await?;
    Ok((StatusCode::NO_CONTENT, sessions::no_cookie(visitor.https)))
}

/// Who is there.
///
/// It needs no switch number, because it is how an app gets that. Show the person in the answer: a
/// screen that shows someone else must not go on with the new number.
#[utoipa::path(
    get,
    path = "/me",
    operation_id = "getMe",
    responses((status = 200, description = "You", body = Me), GuardErrors, CommonErrors)
)]
async fn me(Anyone(session): Anyone) -> Json<Me> {
    Json(session.into())
}

/// Checks the password of an account on a device that is signed in already. None: it is wrong.
pub async fn check_here(
    app: &App,
    session: &Session,
    account: &str,
    typed: &Secret,
) -> Result<Option<Login>, Failure> {
    let login: Option<Login> =
        sqlx::query_as("SELECT id, name, password_hash, password_stamp FROM accounts WHERE id = ?")
            .bind(account)
            .fetch_optional(&app.db)
            .await?;
    // Removed a moment ago.
    let Some(login) = login else {
        return Ok(None);
    };
    let network = tries::network(session.address);
    let right = check(app, Some(&login), "", typed, &network, true).await?;
    Ok(right.map(|_| login))
}

/// Checks the password of whoever is asking.
async fn check_own(app: &App, by: &SignedIn, typed: &Secret) -> Result<Login, Failure> {
    let login = check_here(app, &by.session, &by.account.id, typed).await?;
    // Not 401: this device is still signed in.
    login.ok_or_else(|| {
        Failure::from(ErrorCode::WrongPassword).message("That is not your password.")
    })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordChange {
    #[schema(value_type = String, format = Password, max_length = 256)]
    current: Secret,
    /// At least 15 characters for an admin and 8 for everyone else, and hard to guess.
    #[schema(value_type = String, format = Password, max_length = 256)]
    new: Secret,
}

/// Change your own password. Signs out all your other devices, and sends households' other devices that
/// show you back to the picker.
#[utoipa::path(
    post,
    path = "/me/password",
    operation_id = "changeMyPassword",
    request_body = PasswordChange,
    responses(
        (status = 204, description = "Changed"),
        (status = 409, description = "The account became an admin at the same moment, and needs a stronger password. Or a restore is about to happen", body = ApiError),
        (status = 429, description = "Too many wrong passwords. Retry-After says how many seconds to wait", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn change_password(
    by: SignedIn,
    State(app): State<App>,
    Input(sent): Input<PasswordChange>,
) -> Result<StatusCode, Failure> {
    let login = check_own(&app, &by, &sent.current).await?;
    let Account { id, name, .. } = &by.account;
    let rule = by.account.password_rule();
    let new = app.passwords.make(&sent.new, name, rule).await?;
    let mut change = Change::start(&app, &by).await?;
    restore::refuse_if_decided(&app.restores.settings.folders.config)?;
    confirm(&mut change, &by, &login, app.clock.now()).await?;
    accounts::set_password(&mut change, id, &new, Some(&by.session.id)).await?;
    change.save(What::PasswordChanged, (id, name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordAgain {
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

/// Type your own password again, never the household's. For the next 15 minutes this device may do what
/// asks for it, or until someone else is watching on it.
#[utoipa::path(
    post,
    path = "/me/confirm",
    operation_id = "confirmPassword",
    request_body = PasswordAgain,
    responses(
        (status = 204, description = "It is right"),
        (status = 429, description = "Too many wrong passwords. Retry-After says how many seconds to wait", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn confirm_password(
    by: SignedIn,
    State(app): State<App>,
    Input(sent): Input<PasswordAgain>,
) -> Result<StatusCode, Failure> {
    let login = check_own(&app, &by, &sent.password).await?;
    let mut change = db::change(&app.db).await?;
    confirm(&mut change, &by, &login, app.clock.now()).await?;
    change.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Saves that the password was typed on this device just now, if it is still the one that was
/// checked and the same person is still watching.
async fn confirm(
    db: &mut SqliteConnection,
    by: &SignedIn,
    login: &Login,
    now: i64,
) -> Result<(), Failure> {
    by.again(db, now).await?;
    let saved = sqlx::query(
        "UPDATE sessions SET confirmed_at = ? WHERE id = ? AND EXISTS
             (SELECT 1 FROM accounts WHERE id = ? AND password_stamp = ?)",
    )
    .bind(now)
    .bind(&by.session.id)
    .bind(&login.id)
    .bind(&login.password_stamp)
    .execute(db)
    .await?;
    if saved.rows_affected() == 0 {
        return Err(sessions::not_signed_in());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        testing::{ADMIN_PASSWORD, PASSWORD, TestServer},
        visitor::Place,
    };

    const HOME: [u8; 4] = [192, 168, 77, 5];

    fn visitor() -> Visitor {
        Visitor {
            address: HOME.into(),
            https: false,
            place: Place::Home,
        }
    }

    /// Tries a password, and says how the server answered.
    async fn try_from(server: &TestServer, address: [u8; 4], name: &str, password: &str) -> String {
        let sent = json!({"name": name, "password": password});
        let answer = server.ask_from(address, "POST /v1/tokens", sent, &[]).await;
        let wait = answer.headers.get("retry-after");
        let wait = wait.map_or("", |wait| wait.to_str().unwrap());
        // With a right password the body holds a new token each time.
        let body = if answer.status == 200 {
            Value::Null
        } else {
            answer.body
        };
        format!("{} {wait} {body}", answer.status)
    }

    #[tokio::test]
    async fn a_sign_in_that_ends_after_a_change_does_not_count() {
        let server = TestServer::new().await;
        let app = &server.app;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let account = format!("/v1/accounts/{sam}");
        let token = server.sign_in("sam", PASSWORD).await;
        let sent = Credentials {
            name: "sam".into(),
            password: PASSWORD.into(),
        };
        let sessions = async || -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM sessions WHERE account_id = ?")
                .bind(&sam)
                .fetch_one(&app.db)
                .await
                .unwrap()
        };
        let halfway = async || check_sign_in(app, &visitor(), &sent).await.unwrap();

        // Its password is changed.
        let checked = halfway().await;
        let new = json!({"current": PASSWORD, "new": "a new soupy tractor"});
        let answer = server.ask(&token, "POST /v1/me/password", new).await;
        assert_eq!(answer.status, 204);
        let refused = save_sign_in(app, &visitor(), "", checked)
            .await
            .err()
            .unwrap();
        assert!(matches!(refused.error, ErrorCode::Unauthorized));
        assert_eq!(sessions().await, 1);

        // It is switched off.
        let sent = Credentials {
            name: "sam".into(),
            password: "a new soupy tractor".into(),
        };
        let checked = check_sign_in(app, &visitor(), &sent).await.unwrap();
        let off = format!("POST {account}/switch-off");
        assert_eq!(server.ask(&admin, &off, Value::Null).await.status, 200);
        let refused = save_sign_in(app, &visitor(), "", checked)
            .await
            .err()
            .unwrap();
        assert!(matches!(refused.error, ErrorCode::AccountOff));
        assert_eq!(sessions().await, 0);
    }

    #[tokio::test]
    async fn a_password_checked_before_a_switch_confirms_nobody_after_it() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let household = server.add_household(&admin, "home").await;
        let sam = server.add(&admin, "sam", "regular").await;
        server
            .change(&admin, &sam, json!({"household_id": household}))
            .await;
        let mut tv = server.tv("home").await;
        assert_eq!(server.switch(&mut tv, &sam, json!({})).await.status, 200);
        let by = tv.guard::<SignedIn>(&server).await;
        let login = check_own(&server.app, &by, &PASSWORD.into()).await.unwrap();
        // To the same person, but someone else could have pressed it.
        assert_eq!(server.switch(&mut tv, &sam, json!({})).await.status, 200);
        let mut db = server.app.db.acquire().await.unwrap();
        let late = confirm(&mut db, &by, &login, server.app.clock.now()).await;
        assert!(matches!(
            late.err().unwrap().error,
            ErrorCode::ProfileChanged
        ));
        // A profile that closed by itself keeps its token, so there only the number tells.
        let by = tv.guard::<SignedIn>(&server).await;
        sqlx::query("UPDATE sessions SET watching_id = watching_id")
            .execute(&mut *db)
            .await
            .unwrap();
        let late = confirm(&mut db, &by, &login, server.app.clock.now()).await;
        assert!(matches!(
            late.err().unwrap().error,
            ErrorCode::ProfileChanged
        ));
    }

    #[tokio::test]
    async fn wrong_passwords_wait_the_same_with_and_without_an_account() {
        let server = TestServer::new().await;
        // Or a slow machine is through a part of the wait already.
        server.app.clock.stop();
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let wrong =
            r#"401  {"error":"unauthorized","message":"The name or the password is wrong."}"#;
        for expected in [wrong, wrong, wrong, wrong, wrong, "429 5 "] {
            for name in ["sam", "nobody"] {
                let answer = try_from(&server, HOME, name, "wrong").await;
                assert!(answer.starts_with(expected), "{name}: {answer}");
            }
        }
        // The right password waits too, but not from elsewhere, and nobody else does.
        assert!(
            try_from(&server, HOME, "SAM", PASSWORD)
                .await
                .starts_with("429 5 ")
        );
        assert!(
            try_from(&server, [192, 0, 2, 9], "sam", PASSWORD)
                .await
                .starts_with("200")
        );
        assert!(
            try_from(&server, HOME, "alex", ADMIN_PASSWORD)
                .await
                .starts_with("200")
        );
        server.app.clock.move_on(Duration::from_secs(5));
        assert!(
            try_from(&server, HOME, "sam", PASSWORD)
                .await
                .starts_with("200")
        );

        // Typed again by someone who is signed in: the same limit.
        for expected in [403, 403, 403, 403, 403, 429] {
            let sent = json!({"password": "wrong"});
            let answer = server.ask(&admin, "POST /v1/me/confirm", sent).await;
            assert_eq!(answer.status, expected);
        }
        let sent = json!({"current": ADMIN_PASSWORD, "new": ADMIN_PASSWORD});
        let answer = server.ask(&admin, "POST /v1/me/password", sent).await;
        assert_eq!(answer.status, 429);
        // The recovery command only changes the database, and that ends the wait.
        server.recover("alex").await;
        assert!(
            try_from(&server, HOME, "alex", ADMIN_PASSWORD)
                .await
                .starts_with("200")
        );
    }

    #[tokio::test]
    async fn nothing_signs_in_an_account_without_a_password() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let new = json!({"name": "robin", "role": "regular"});
        let added = server.ask(&admin, "POST /v1/accounts", new).await;
        assert_eq!(added.body["has_password"], false);
        for route in ["POST /v1/tokens", "POST /v1/sign-in"] {
            for (sent, status) in [
                (json!({"name": "robin", "password": ""}), 401),
                (json!({"name": "robin", "password": " "}), 401),
                (json!({"name": "robin", "password": null}), 422),
                (json!({"name": "robin"}), 422),
            ] {
                let answer = server.ask_with(route, sent.clone(), &[]).await;
                assert_eq!(answer.status, status, "{route} {sent}");
                assert!(!answer.headers.contains_key("set-cookie"));
            }
        }
    }

    #[tokio::test]
    async fn under_attack_a_network_with_a_signed_in_device_still_gets_in() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        server.sign_in("sam", PASSWORD).await;
        for n in 0..50 {
            assert!(
                try_from(&server, [192, 0, 2, n], "sam", "wrong")
                    .await
                    .starts_with("401")
            );
        }
        let from_elsewhere = try_from(&server, [198, 51, 100, 1], "sam", PASSWORD).await;
        assert!(from_elsewhere.starts_with("429 60 "), "{from_elsewhere}");
        assert!(
            try_from(&server, HOME, "sam", PASSWORD)
                .await
                .starts_with("200")
        );
    }

    #[tokio::test]
    async fn a_new_password_signs_out_the_other_devices() {
        let server = TestServer::new().await;
        let (here, there) = (server.admin().await, server.admin().await);
        let status = async |token: &str| server.ask(token, "GET /v1/me", Value::Null).await.status;
        let change = async |current: &str, new: &str| {
            let sent = json!({"current": current, "new": new});
            let answer = server.ask(&here, "POST /v1/me/password", sent).await;
            (answer.status, answer.body["error"].clone())
        };
        let new = "eight blue lamps by the station";
        assert_eq!(change("wrong", new).await, (403, "wrong_password".into()));
        let weak = change(ADMIN_PASSWORD, PASSWORD).await;
        assert_eq!(weak, (422, "password_too_weak".into()));
        assert_eq!(status(&there).await, 200);
        assert_eq!(change(ADMIN_PASSWORD, new).await.0, 204);
        assert_eq!((status(&here).await, status(&there).await), (200, 401));
        assert!(
            try_from(&server, HOME, "alex", ADMIN_PASSWORD)
                .await
                .starts_with("401")
        );
        assert!(
            try_from(&server, HOME, "alex", new)
                .await
                .starts_with("200")
        );
    }

    #[tokio::test]
    async fn a_hash_from_jellyfin_is_replaced_at_the_first_sign_in() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        // Made with Python's hashlib for "trees river candle orbit".
        let old = "$PBKDF2-SHA512$iterations=1000$000102030405060708090A0B0C0D0E0F$55A955FCB50C175C6EC495710CBEAD08B00ABDB7697853E584CB38227709C276D8F8AD4EA4CF29017B6F02DFD7621343764A41642CD90D701505AE20FE46275C";
        let db = &server.app.db;
        sqlx::query(
            "UPDATE accounts SET password_hash = ?, password_meets = NULL WHERE name = 'sam'",
        )
        .bind(old)
        .execute(db)
        .await
        .unwrap();
        let saved = async || -> (String, String, Option<String>) {
            let query = "SELECT password_hash, password_stamp, password_meets FROM accounts WHERE name = 'sam'";
            sqlx::query_as(query).fetch_one(db).await.unwrap()
        };
        let before = saved().await;
        assert!(
            try_from(&server, HOME, "sam", "wrong")
                .await
                .starts_with("401")
        );
        assert_eq!(saved().await, before);
        for _ in 0..2 {
            server.sign_in("sam", "trees river candle orbit").await;
            let (hash, stamp, meets) = saved().await;
            assert!(hash.starts_with("$argon2id$"));
            // Still the same password, so the access record must not call it a new one.
            assert_eq!(stamp, before.1);
            assert_eq!(meets.unwrap(), "admin", "judged at the sign-in");
        }
    }

    #[tokio::test]
    async fn activity_says_who_did_what_and_holds_no_password() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        try_from(&server, [192, 0, 2, 9], "sam", "wrong").await;
        // The password in the wrong field.
        try_from(&server, HOME, PASSWORD, "").await;
        let token = server.sign_in("sam", PASSWORD).await;
        server.ask(&token, "POST /v1/sign-out", Value::Null).await;
        server
            .ask(&admin, &format!("DELETE /v1/accounts/{sam}"), Value::Null)
            .await;
        type Line = (String, String, Option<String>, Option<String>);
        let lines: Vec<Line> =
            sqlx::query_as("SELECT what, subject_name, by_name, address FROM activity ORDER BY id")
                .fetch_all(&server.app.db)
                .await
                .unwrap();
        let expected = [
            ("admin_recovered", "alex", None, None),
            ("sign_in", "alex", Some("alex"), Some("192.168.77.5")),
            ("account_added", "sam", Some("alex"), Some("192.168.77.5")),
            ("sign_in_refused", "sam", None, Some("192.0.2.9")),
            ("sign_in_refused", "sou…", None, Some("192.168.77.5")),
            ("sign_in", "sam", Some("sam"), Some("192.168.77.5")),
            ("sign_out", "sam", Some("sam"), Some("192.168.77.5")),
            ("account_removed", "sam", Some("alex"), Some("192.168.77.5")),
        ];
        let expected = expected.map(|(what, about, by, address)| {
            let text = |text: &str| text.to_owned();
            (text(what), text(about), by.map(text), address.map(text))
        });
        assert_eq!(lines, expected);
    }

    #[tokio::test]
    async fn a_sign_in_takes_no_more_than_it_needs() {
        let server = TestServer::new().await;
        let sent = json!({"name": "x".repeat(5000), "password": ""});
        assert_eq!(
            server.ask_with("POST /v1/tokens", sent, &[]).await.status,
            413
        );
    }
}
