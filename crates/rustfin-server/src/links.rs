//! Invites and reset links: making, listing and cancelling them, joining, and setting a new password.

use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
};
use axum_extra::extract::CookieJar;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection, SqlitePool, types};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change, Reason, Role},
    activity::{Entry, What},
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    clock::{DAY, HOUR},
    db,
    logging::Secret,
    passwords::NewPassword,
    restore,
    sessions::{self, ConfirmedAdmin, TokenHash},
    sign_in::{self, Me},
    tries,
    visitor::Visitor,
};

const INVITE_LASTS: i64 = 7 * DAY;
const RESET_LASTS: i64 = 24 * HOUR;
/// How long a link that ended can still say why.
const KEPT_FOR: i64 = 30 * DAY;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(check_link))
        .routes(routes!(join))
        .routes(routes!(reset_password))
        // Only for the routes above it, which are open to anyone.
        .layer(DefaultBodyLimit::max(sign_in::BODY_LIMIT))
        .routes(routes!(list))
        .routes(routes!(cancel))
        .routes(routes!(add_invite))
        .routes(routes!(add_reset_link))
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
enum LinkKind {
    /// Makes one regular account.
    Invite,
    /// Sets one account's password.
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
enum LinkState {
    /// It works.
    Open,
    Used,
    /// It got too old.
    Expired,
    /// By an admin, or by a change: its maker can't sign in as an admin any more, or the account
    /// got another password or was removed.
    Cancelled,
    /// There is a newer reset link for the same account.
    Replaced,
}

/// An invite or a reset link, without its secret.
#[derive(FromRow, Serialize, ToSchema)]
struct Link {
    id: String,
    kind: LinkKind,
    state: LinkState,
    /// The account of the admin who made it.
    made_by: String,
    /// None: that account was removed.
    made_by_name: Option<String>,
    /// Milliseconds since 1970.
    made_at: i64,
    /// Milliseconds since 1970.
    ends_at: i64,
    /// Whose password a reset link sets, or who joined with an invite. None: nobody joined yet.
    account_id: Option<String>,
    /// None: nobody joined yet, or that account was removed.
    account_name: Option<String>,
    /// For whoever joins. Always none for a reset link.
    #[schema(minimum = 0, maximum = 18)]
    rating_cap: Option<u8>,
    /// The IDs of the libraries whoever joins will reach. Always empty for a reset link.
    #[sqlx(json)]
    libraries: Vec<String>,
}

/// Reads links. Takes what comes after the joins. The first value to bind is the time.
macro_rules! select_links {
    ($rest:literal) => {
        concat!(
            "SELECT l.id, l.kind, l.made_by, m.name AS made_by_name, l.made_at, l.ends_at,
                 iif(l.state = 'open' AND l.ends_at <= ?1, 'expired', l.state) AS state,
                 l.account_id, a.name AS account_name, l.rating_cap,
                 (SELECT json_group_array(library_id ORDER BY library_id) FROM link_libraries
                  WHERE link_id = l.id) AS libraries
             FROM links l LEFT JOIN accounts m ON m.id = l.made_by
                 LEFT JOIN accounts a ON a.id = l.account_id ",
            $rest
        )
    };
}

async fn find(db: &mut SqliteConnection, id: &str, now: i64) -> Result<Link, Failure> {
    let link = sqlx::query_as(select_links!("WHERE l.id = ?2"));
    let link = link.bind(now).bind(id).fetch_optional(db).await?;
    link.ok_or_else(|| Failure::from(ErrorCode::NotFound).message("There is no such link."))
}

/// What the database has of the secret in a link.
#[expect(clippy::disallowed_methods, reason = "to look it up by its hash")]
pub fn hash(secret: &Secret) -> TokenHash {
    Sha256::digest(secret.expose_secret().trim()).into()
}

/// The link with this secret, whether it still works or not.
async fn find_by_secret(
    app: &App,
    visitor: &Visitor,
    db: &mut SqliteConnection,
    secret: &Secret,
) -> Result<Link, Failure> {
    let hash = hash(secret);
    let link = sqlx::query_as(select_links!("WHERE l.token_hash = ?2"));
    let link = link.bind(app.clock.now()).bind(&hash[..]);
    link.fetch_optional(db)
        .await?
        .ok_or_else(|| unknown(app, visitor))
}

/// Only a wrong secret is counted, and only a wrong one waits. The right one is far too long to
/// guess, and nobody may keep people out by sending wrong ones from their network.
pub fn unknown(app: &App, visitor: &Visitor) -> Failure {
    let network = tries::network(visitor.address);
    match app.wrong_links.judge(false, &network, app.clock.now()) {
        Ok(_) => Failure::from(ErrorCode::NotFound).message(
            "This link doesn't work. Check that you have all of it, or ask an admin for a new one.",
        ),
        Err(wait) => Failure::from(ErrorCode::TooManyRequests)
            .message("Too many links that don't work. Wait a little, then try again.")
            .retry_after(wait),
    }
}

/// The link with this secret, if it is of this kind and still works.
async fn find_open(
    app: &App,
    visitor: &Visitor,
    db: &mut SqliteConnection,
    secret: &Secret,
    kind: LinkKind,
) -> Result<Link, Failure> {
    let link = find_by_secret(app, visitor, db, secret).await?;
    if link.kind != kind {
        return Err(unknown(app, visitor));
    }
    let message = match link.state {
        LinkState::Open => return Ok(link),
        LinkState::Used => "This link was already used. If that was you, sign in.",
        LinkState::Expired => "This link is too old. Ask an admin for a new one.",
        LinkState::Cancelled => "This link was cancelled. Ask an admin for a new one.",
        LinkState::Replaced => "There is a newer link than this one. Use that one.",
    };
    Err(Failure::from(ErrorCode::LinkEnded).message(message))
}

/// Uses a link up, in the same write as what it was for.
async fn use_up(db: &mut SqliteConnection, link: &Link, account: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE links SET state = 'used', account_id = ? WHERE id = ?")
        .bind(account)
        .bind(&link.id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn remove_ended(db: &SqlitePool, now: i64) -> sqlx::Result<()> {
    // Whatever ended a link did so before this time.
    sqlx::query("DELETE FROM links WHERE ends_at <= ?")
        .bind(now - KEPT_FOR)
        .execute(db)
        .await?;
    Ok(())
}

/// Invites and reset links, open and ended. For admins, after their own password.
///
/// One that ended goes from the list 30 days after the time in `ends_at`.
#[utoipa::path(
    get,
    path = "/links",
    operation_id = "listLinks",
    responses((status = 200, description = "The links, the newest first", body = Vec<Link>), GuardErrors, CommonErrors)
)]
async fn list(_by: ConfirmedAdmin, State(app): State<App>) -> Result<Json<Vec<Link>>, Failure> {
    let links = sqlx::query_as(select_links!("ORDER BY l.made_at DESC, l.id"));
    Ok(Json(links.bind(app.clock.now()).fetch_all(&app.db).await?))
}

/// Cancel an invite or a reset link. For admins, after their own password.
#[utoipa::path(
    delete,
    path = "/links/{id}",
    operation_id = "cancelLink",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Cancelled: nobody used it, and nobody can"),
        (status = 404, description = "No such link", body = ApiError),
        (status = 409, description = "It was used already, or ended in another way", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn cancel(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let link = find(&mut change, &id, app.clock.now()).await?;
    if link.state != LinkState::Open {
        let message = if link.state == LinkState::Used {
            "This link was already used."
        } else {
            "This link has already ended."
        };
        return Err(Failure::from(ErrorCode::LinkEnded).message(message));
    }
    sqlx::query("UPDATE links SET state = 'cancelled' WHERE id = ?")
        .bind(&id)
        .execute(&mut **change)
        .await?;
    match (&link.account_id, &link.account_name) {
        (Some(account), Some(name)) => {
            change
                .save(What::ResetLinkCancelled, (account, name))
                .await?
        }
        _ => change.save(What::InviteCancelled, (&id, "")).await?,
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A link that was made just now.
#[derive(Serialize, ToSchema)]
struct NewLink {
    /// The whole link, at the server's `http.public_address`, or else at `https.name` while
    /// `https.outside_access` isn't `off`. None: it has neither. Then put the
    /// address you use yourself in front of `path`, and say that the link only works at home. Not
    /// `localhost`: that is another machine for everyone else. It is shown only now.
    address: Option<String>,
    /// What comes after a server's address, such as `/join#rf_i_...`. It is shown only now.
    path: String,
    #[serde(flatten)]
    link: Link,
}

/// What whoever joins may do.
#[derive(Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewInvite {
    #[schema(minimum = 0, maximum = 18)]
    rating_cap: Option<u8>,
    /// The IDs of the libraries they reach.
    #[serde(default)]
    libraries: Vec<String>,
}

/// Adds a reset link for `account`, or without one an invite with these rights.
async fn add(
    app: &App,
    change: &mut Change<'_>,
    by: &Account,
    account: Option<&str>,
    rights: &NewInvite,
) -> Result<NewLink, Failure> {
    let (kind, prefix, page, lasts) = match account {
        None => (LinkKind::Invite, "rf_i_", "/join", INVITE_LASTS),
        Some(_) => (LinkKind::Reset, "rf_r_", "/set-password", RESET_LASTS),
    };
    let (secret, hash) = sessions::new_token(prefix);
    let (id, now) = (db::random_id(), app.clock.now());
    sqlx::query(
        "INSERT INTO links (id, kind, token_hash, made_by, made_at, ends_at, account_id, rating_cap)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(kind)
    .bind(&hash[..])
    .bind(&by.id)
    .bind(now)
    .bind(now + lasts)
    .bind(account)
    .bind(rights.rating_cap)
    .execute(&mut ***change)
    .await?;
    sqlx::query("INSERT INTO link_libraries SELECT DISTINCT ?, value FROM json_each(?)")
        .bind(&id)
        .bind(types::Json(&rights.libraries))
        .execute(&mut ***change)
        .await
        .map_err(|error| match error.as_database_error() {
            Some(problem) if problem.is_foreign_key_violation() => accounts::no_such_library(),
            _ => error.into(),
        })?;
    // After the `#`, because browsers never send that part to a server.
    #[expect(clippy::disallowed_methods, reason = "this is how the admin gets it")]
    let path = format!("{page}#{}", secret.expose_secret());
    // Never the address of this request: whoever sent it could have made that up.
    let address = app.public_address.as_ref();
    Ok(NewLink {
        address: address.map(|address| format!("{address}{path}")),
        path,
        link: find(change, &id, now).await?,
    })
}

/// Make an invite: a link that lets one person make their own account, always a regular one. It
/// works for 7 days. For admins, after their own password.
#[utoipa::path(
    post,
    path = "/invites",
    operation_id = "addInvite",
    request_body = NewInvite,
    responses(
        (status = 201, description = "The new invite", body = NewLink),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add_invite(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(new): Input<NewInvite>,
) -> Result<(StatusCode, Json<NewLink>), Failure> {
    accounts::check_rights(Role::Regular, new.rating_cap, &new.libraries)?;
    let mut change = Change::start(&app, &by).await?;
    let added = add(&app, &mut change, &by.account, None, &new).await?;
    let id = &added.link.id;
    change.save(What::InviteAdded, (id, "")).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

/// Make a link that lets someone set a new password, for themselves or for a household. It works for
/// 24 hours, and ends any older one for the same account. For admins, after their own password.
///
/// It changes nothing about the account until it is used.
#[utoipa::path(
    post,
    path = "/accounts/{id}/reset-link",
    operation_id = "addResetLink",
    params(("id" = String, Path)),
    responses(
        (status = 201, description = "The new link", body = NewLink),
        (status = 404, description = "No such account", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn add_reset_link(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<(StatusCode, Json<NewLink>), Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name = change.account(&id).await?.name;
    let no_rights = NewInvite::default();
    let added = add(&app, &mut change, &by.account, Some(&id), &no_rights).await?;
    change.save(What::ResetLinkAdded, (&id, &name)).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkSecret {
    /// What comes after the `#` in the link.
    #[schema(value_type = String, max_length = 64)]
    pub secret: Secret,
}

/// What whoever holds a link may know about it.
#[derive(Serialize, ToSchema)]
struct CheckedLink {
    kind: LinkKind,
    state: LinkState,
    /// Whose password a reset link sets. None for an invite, and once the link has ended.
    name: Option<String>,
    /// Whose rule the new password has to meet. For a household that is a regular user's. None where
    /// `name` is.
    role: Option<Role>,
}

/// Look at an invite or a reset link, without using it up.
#[utoipa::path(
    post,
    path = "/check-link",
    operation_id = "checkLink",
    security(()),
    request_body = LinkSecret,
    responses(
        (status = 200, description = "What it is, and whether it still works", body = CheckedLink),
        (status = 403, description = "The request came from another website", body = ApiError),
        (status = 404, description = "No such link", body = ApiError),
        (status = 429, description = "Too many wrong links. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn check_link(
    visitor: Visitor,
    State(app): State<App>,
    Input(sent): Input<LinkSecret>,
) -> Result<Json<CheckedLink>, Failure> {
    let mut db = app.db.acquire().await?;
    let link = find_by_secret(&app, &visitor, &mut db, &sent.secret).await?;
    let account = match link.account_id {
        Some(id) if link.state == LinkState::Open => accounts::find(&mut db, &id).await?,
        _ => None,
    };
    Ok(Json(CheckedLink {
        kind: link.kind,
        state: link.state,
        role: account.as_ref().map(Account::password_rule),
        name: account.map(|account| account.name),
    }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Join {
    /// What comes after the `#` in the invite.
    #[schema(value_type = String, max_length = 64)]
    secret: Secret,
    /// Nobody else may have it, whatever its upper and lower case.
    #[schema(min_length = 1, max_length = 64)]
    name: String,
    /// At least 8 characters, and hard to guess.
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

/// Make your account with an invite, which uses it up, and sign this browser in with a cookie.
#[utoipa::path(
    post,
    path = "/join",
    operation_id = "join",
    security(()),
    request_body = Join,
    responses(
        (status = 200, description = "Joined, and signed in. The cookie comes along", body = Me),
        (status = 403, description = "The request came from another website", body = ApiError),
        (status = 404, description = "No such invite", body = ApiError),
        (status = 409, description = "The invite has ended (`link_ended`), or someone has this name", body = ApiError),
        (status = 429, description = "Too many wrong links. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn join(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<Join>,
) -> Result<(CookieJar, Json<Me>), Failure> {
    let (name, password) = check_join(&app, &visitor, &sent).await?;
    let id = save_join(&app, &visitor, &sent.secret, &name, &password).await?;
    sign_in::sign_in_new(&app, &visitor, &headers, (id, name), password).await
}

/// The first half: takes a while, on purpose. Not without an open link, or anyone could keep the
/// server busy with it.
async fn check_join(
    app: &App,
    visitor: &Visitor,
    sent: &Join,
) -> Result<(String, NewPassword), Failure> {
    let mut db = app.db.acquire().await?;
    find_open(app, visitor, &mut db, &sent.secret, LinkKind::Invite).await?;
    drop(db);
    let name = accounts::clean_name(&sent.name)?;
    let password = app.passwords.make(&sent.password, &name, Role::Regular);
    let password = password.await?;
    Ok((name, password))
}

/// The second half, in one write: the link has to work still.
async fn save_join(
    app: &App,
    visitor: &Visitor,
    secret: &Secret,
    name: &str,
    password: &NewPassword,
) -> Result<String, Failure> {
    let mut change = db::change(&app.db).await?;
    let link = find_open(app, visitor, &mut change, secret, LinkKind::Invite).await?;
    let id = accounts::insert(&mut change, name, Some(Role::Regular), link.rating_cap).await;
    let id = id.map_err(accounts::name_taken)?;
    accounts::set_libraries(&mut change, &id, &link.libraries).await?;
    accounts::set_password(&mut change, &id, password, None).await?;
    use_up(&mut change, &link, &id).await?;
    let entry = Entry {
        at: app.clock.now(),
        what: What::InviteUsed,
        about: (&id, name),
        by: Some((&id, name)),
        address: Some(visitor.address),
    };
    entry.add(&mut change).await?;
    change.commit().await?;
    app.record.saved(&app.db).await?;
    Ok(id)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordReset {
    /// What comes after the `#` in the reset link.
    #[schema(value_type = String, max_length = 64)]
    secret: Secret,
    /// At least 15 characters for an admin and 8 for everyone else, and hard to guess.
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

#[derive(Serialize, ToSchema)]
struct PasswordWasReset {
    /// Why the account is still off. Empty: they can sign in now.
    off: Vec<Reason>,
}

/// Set a new password with a reset link, which uses it up. It signs out all the account's devices, for a
/// household whoever is watching, and signs nobody in. Households' devices that show the person go back
/// to the picker.
#[utoipa::path(
    post,
    path = "/reset-password",
    operation_id = "resetPassword",
    security(()),
    request_body = PasswordReset,
    responses(
        (status = 200, description = "The new password counts", body = PasswordWasReset),
        (status = 403, description = "The request came from another website", body = ApiError),
        (status = 404, description = "No such reset link", body = ApiError),
        (status = 409, description = "The link has ended (`link_ended`), the account changed at the same moment, or a restore is about to happen", body = ApiError),
        (status = 429, description = "Too many wrong links. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn reset_password(
    visitor: Visitor,
    State(app): State<App>,
    Input(sent): Input<PasswordReset>,
) -> Result<Json<PasswordWasReset>, Failure> {
    let password = check_reset(&app, &visitor, &sent).await?;
    let off = save_reset(&app, &visitor, &sent.secret, &password).await?;
    Ok(Json(PasswordWasReset { off }))
}

/// An open reset link, and the account it is for.
async fn find_reset(
    app: &App,
    visitor: &Visitor,
    db: &mut SqliteConnection,
    secret: &Secret,
) -> Result<(Link, Account), Failure> {
    let link = find_open(app, visitor, db, secret, LinkKind::Reset).await?;
    let account = accounts::find(db, link.account_id.as_deref().unwrap_or_default()).await?;
    // Never none: removing an account ends its links.
    let account = account.ok_or(ErrorCode::InternalServerError)?;
    Ok((link, account))
}

/// The first half, as for joining.
async fn check_reset(
    app: &App,
    visitor: &Visitor,
    sent: &PasswordReset,
) -> Result<NewPassword, Failure> {
    let mut db = app.db.acquire().await?;
    let (_, account) = find_reset(app, visitor, &mut db, &sent.secret).await?;
    drop(db);
    let password = app
        .passwords
        .make(&sent.password, &account.name, account.password_rule());
    password.await
}

/// The second half, in one write. Returns why the account is still off.
async fn save_reset(
    app: &App,
    visitor: &Visitor,
    secret: &Secret,
    password: &NewPassword,
) -> Result<Vec<Reason>, Failure> {
    let mut change = db::change(&app.db).await?;
    restore::refuse_if_decided(&app.restores.settings.folders.config)?;
    let (link, account) = find_reset(app, visitor, &mut change, secret).await?;
    use_up(&mut change, &link, &account.id).await?;
    accounts::set_password(&mut change, &account.id, password, None).await?;
    let entry = Entry {
        at: app.clock.now(),
        what: What::ResetLinkUsed,
        about: (&account.id, &account.name),
        // Whoever has the link. That doesn't have to be this person.
        by: None,
        address: Some(visitor.address),
    };
    entry.add(&mut change).await?;
    let account = accounts::find(&mut change, &account.id).await?;
    change.commit().await?;
    app.record.saved(&app.db).await?;
    Ok(account.map_or_else(Vec::new, |account| account.off))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        settings::{Http, Https, OutsideAccess},
        testing::{ADMIN_PASSWORD, Answer, PASSWORD, TestServer},
        tries::WRONG_HERE,
        visitor::Place,
    };

    const HOME: [u8; 4] = [192, 168, 77, 5];
    const NEW_PASSWORD: &str = "nine red kites over the hill";

    fn visitor() -> Visitor {
        Visitor {
            address: HOME.into(),
            https: false,
            place: Place::Home,
        }
    }

    /// Makes a link, and returns its secret and ID.
    async fn make(server: &TestServer, admin: &str, what: &str, body: Value) -> (String, String) {
        let answer = server.ask(admin, what, body).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        let text = |name: &str| answer.body[name].as_str().unwrap().to_owned();
        let path = text("path");
        (path.split_once('#').unwrap().1.to_owned(), text("id"))
    }

    async fn invite(server: &TestServer, admin: &str) -> (String, String) {
        make(server, admin, "POST /v1/invites", json!({})).await
    }

    async fn reset_link(server: &TestServer, admin: &str, account: &str) -> (String, String) {
        let what = format!("POST /v1/accounts/{account}/reset-link");
        make(server, admin, &what, Value::Null).await
    }

    async fn check(server: &TestServer, secret: &str) -> Answer {
        let sent = json!({"secret": secret});
        server.ask_with("POST /v1/check-link", sent, &[]).await
    }

    async fn state(server: &TestServer, secret: &str) -> String {
        let answer = check(server, secret).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.body["state"].as_str().unwrap().to_owned()
    }

    async fn join(server: &TestServer, secret: &str, name: &str, password: &str) -> Answer {
        let sent = json!({"secret": secret, "name": name, "password": password});
        server.ask_with("POST /v1/join", sent, &[]).await
    }

    async fn reset(server: &TestServer, secret: &str, password: &str) -> Answer {
        let sent = json!({"secret": secret, "password": password});
        server.ask_with("POST /v1/reset-password", sent, &[]).await
    }

    fn error(answer: &Answer) -> (u16, &str) {
        (
            answer.status,
            answer.body["error"].as_str().unwrap_or_default(),
        )
    }

    #[tokio::test]
    async fn an_invite_makes_one_account_with_exactly_its_rights() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_library(&admin, "Shows").await;
        let rights = json!({"libraries": [films, films], "rating_cap": 12});
        let (secret, id) = make(&server, &admin, "POST /v1/invites", rights).await;
        assert!(secret.starts_with("rf_i_"));

        // Looking uses nothing up, and neither does a refused name or password.
        for _ in 0..2 {
            let expected = json!({"kind": "invite", "state": "open", "name": null, "role": null});
            assert_eq!(check(&server, &secret).await.body, expected);
        }
        for (name, password, expected) in [
            ("ALEX", PASSWORD, (409, "conflict")),
            (" ", PASSWORD, (422, "unprocessable_entity")),
            ("sam", "sam", (422, "password_too_weak")),
        ] {
            let answer = join(&server, &secret, name, password).await;
            assert_eq!(error(&answer), expected, "{name:?}");
        }
        let joined = join(&server, &secret, " sam ", PASSWORD).await;
        assert_eq!(joined.status, 200, "{}", joined.body);
        let account = &joined.body["account"];
        assert_eq!(
            (&account["name"], &account["role"], &account["rating_cap"]),
            (&json!("sam"), &json!("regular"), &json!(12))
        );
        assert_eq!(account["libraries"], json!([films]));
        let cookie = joined.headers["set-cookie"].to_str().unwrap();
        let cookie = [("cookie", cookie.split(';').next().unwrap())];
        let me = server.ask_with("GET /v1/me", Value::Null, &cookie).await;
        assert_eq!(me.body, joined.body);
        let refused = server.ask_with("GET /v1/links", Value::Null, &cookie).await;
        assert_eq!(error(&refused), (403, "forbidden"));
        server.sign_in("sam", PASSWORD).await;

        let again = join(&server, &secret, "robin", PASSWORD).await;
        assert_eq!(error(&again), (409, "link_ended"));
        let list = server.ask(&admin, "GET /v1/links", Value::Null).await.body;
        assert_eq!(list.as_array().unwrap().len(), 1);
        let line = &list[0];
        assert_eq!(
            json!([
                line["id"],
                line["state"],
                line["made_by_name"],
                line["account_name"]
            ]),
            json!([id, "used", "alex", "sam"])
        );

        // Nowhere but in the answer that made it.
        assert!(!list.to_string().contains("rf_"), "{list}");
        for file in std::fs::read_dir(server.app.log_folder.parent().unwrap()).unwrap() {
            let file = file.unwrap().path();
            if file.is_file() {
                let bytes = std::fs::read(&file).unwrap();
                let found = bytes
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes());
                assert!(!found, "in {}", file.display());
            }
        }
    }

    #[tokio::test]
    async fn a_link_starts_with_the_public_address_and_never_with_the_requests() {
        for public_address in [None, Some("https://tv.example.com")] {
            let settings = Http {
                public_address: public_address.map(Into::into),
                ..Http::default()
            };
            let server = TestServer::with(&settings).await;
            let admin = format!("Bearer {}", server.admin().await);
            let headers = [
                ("authorization", &*admin),
                ("host", "evil.example"),
                ("x-forwarded-host", "evil.example"),
            ];
            let me = server.ask_with("GET /v1/me", Value::Null, &headers).await;
            let alex = me.body["account"]["id"].as_str().unwrap();
            let reset = format!("POST /v1/accounts/{alex}/reset-link");
            for (what, start) in [
                ("POST /v1/invites", "/join#rf_i_"),
                (&*reset, "/set-password#rf_r_"),
            ] {
                let answer = server.ask_with(what, json!({}), &headers).await.body;
                let path = answer["path"].as_str().unwrap();
                assert!(path.starts_with(start), "{path}");
                let expected = public_address.map(|address| format!("{address}{path}"));
                assert_eq!(answer["address"], json!(expected));
            }
        }
    }

    #[tokio::test]
    async fn without_a_public_address_a_link_starts_with_the_one_of_outside_access() {
        let mut https = Https {
            name: Some("tv.example.com".into()),
            ..Https::default()
        };
        for (mode, public_address, expected) in [
            (OutsideAccess::Off, None, None),
            (OutsideAccess::On, None, Some("https://tv.example.com:8421")),
            (
                OutsideAccess::On,
                Some("https://films.example.com"),
                Some("https://films.example.com"),
            ),
        ] {
            https.outside_access = mode;
            let http = Http {
                public_address: public_address.map(Into::into),
                ..Http::default()
            };
            let server = TestServer::with_both(&http, &https).await;
            let admin = server.admin().await;
            let made = server.ask(&admin, "POST /v1/invites", json!({})).await.body;
            let path = made["path"].as_str().unwrap();
            let expected = expected.map(|address| format!("{address}{path}"));
            assert_eq!(made["address"], json!(expected));
        }
    }

    #[tokio::test]
    async fn an_invite_only_takes_rights_a_regular_account_can_have() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        for body in [
            json!({"role": "admin"}),
            json!({"rating_cap": 19}),
            json!({"libraries": ["none"]}),
        ] {
            let answer = server.ask(&admin, "POST /v1/invites", body.clone()).await;
            assert_eq!(answer.status, 422, "{body}");
        }
        let list = server.ask(&admin, "GET /v1/links", Value::Null).await;
        assert_eq!(list.body, json!([]));
    }

    #[tokio::test]
    async fn links_get_too_old_and_are_forgotten_30_days_later() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let (invite, _) = invite(&server, &admin).await;
        let (link, _) = reset_link(&server, &admin, &sam).await;
        let hours = |n: u64| server.app.clock.move_on(Duration::from_secs(n * 60 * 60));
        hours(23);
        assert_eq!(state(&server, &link).await, "open");
        hours(1);
        assert_eq!(state(&server, &link).await, "expired");
        let late = reset(&server, &link, NEW_PASSWORD).await;
        assert_eq!(error(&late), (409, "link_ended"));
        hours(6 * 24 - 1);
        assert_eq!(state(&server, &invite).await, "open");
        hours(1);
        assert_eq!(state(&server, &invite).await, "expired");
        let late = join(&server, &invite, "robin", PASSWORD).await;
        assert_eq!(error(&late), (409, "link_ended"));

        let forget = async || remove_ended(&server.app.db, server.app.clock.now()).await;
        hours(24 * 24 - 1);
        forget().await.unwrap();
        assert_eq!(state(&server, &link).await, "expired");
        hours(1);
        forget().await.unwrap();
        assert_eq!(check(&server, &link).await.status, 404);
        assert_eq!(state(&server, &invite).await, "expired");
    }

    /// Every change that has to end links: what is left of an invite and a reset link sam made, and
    /// of a reset link for sam.
    #[tokio::test]
    async fn changes_end_the_links_they_have_to() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let robin = server.add(&admin, "robin", "regular").await;
        for (change, made_by_sam, for_sam) in [
            ("nothing", "open", "open"),
            ("PATCH /v1/accounts/sam", "cancelled", "open"),
            ("POST /v1/accounts/sam/switch-off", "cancelled", "open"),
            (
                "POST /v1/accounts/sam/require-password",
                "cancelled",
                "open",
            ),
            ("DELETE /v1/accounts/sam", "cancelled", "cancelled"),
            ("recover", "open", "cancelled"),
            ("POST /v1/me/password", "open", "cancelled"),
            ("POST /v1/accounts/sam/reset-link", "open", "replaced"),
            ("use the link", "open", "used"),
        ] {
            let sam = server.add(&admin, "sam", "admin").await;
            let token = server.sign_in("sam", ADMIN_PASSWORD).await;
            let (invite, _) = invite(&server, &token).await;
            let (for_robin, _) = reset_link(&server, &token, &robin).await;
            let (for_sam_link, _) = reset_link(&server, &admin, &sam).await;
            let (alexs, _) = self::invite(&server, &admin).await;
            match change {
                "nothing" => {}
                "recover" => server.recover("sam").await,
                "use the link" => {
                    let answer = reset(&server, &for_sam_link, NEW_PASSWORD).await;
                    assert_eq!(answer.status, 200);
                }
                _ => {
                    let (token, body) = if change.contains("/me/") {
                        let sent = json!({"current": ADMIN_PASSWORD, "new": NEW_PASSWORD});
                        (&token, sent)
                    } else if change.starts_with("PATCH") {
                        (&admin, json!({"role": "regular"}))
                    } else {
                        (&admin, Value::Null)
                    };
                    let what = change.replace("/sam", &format!("/{sam}"));
                    let answer = server.ask(token, &what, body).await;
                    assert!(answer.status < 300, "{change}: {}", answer.body);
                }
            }
            assert_eq!(state(&server, &invite).await, made_by_sam, "{change}");
            assert_eq!(state(&server, &for_robin).await, made_by_sam, "{change}");
            assert_eq!(state(&server, &for_sam_link).await, for_sam, "{change}");
            assert_eq!(state(&server, &alexs).await, "open", "{change}");
            if made_by_sam == "cancelled" {
                let answer = join(&server, &invite, "someone", PASSWORD).await;
                assert_eq!(error(&answer), (409, "link_ended"), "{change}");
            }
            let remove = format!("DELETE /v1/accounts/{sam}");
            server.ask(&admin, &remove, Value::Null).await;
        }
    }

    #[tokio::test]
    async fn an_invite_loses_a_library_that_is_removed() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let rights = json!({"libraries": [films]});
        let (secret, _) = make(&server, &admin, "POST /v1/invites", rights).await;
        let remove = format!("DELETE /v1/libraries/{films}");
        assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 204);
        let joined = join(&server, &secret, "sam", PASSWORD).await;
        assert_eq!(joined.status, 200, "{}", joined.body);
        assert_eq!(joined.body["account"]["libraries"], json!([]));
    }

    #[tokio::test]
    async fn a_reset_changes_nothing_before_it_is_used_and_then_says_what_is_left() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let phone = server.sign_in("sam", PASSWORD).await;
        let signed_in = async || {
            let me = server.ask(&phone, "GET /v1/me", Value::Null).await;
            me.status == 200
        };
        let (secret, _) = reset_link(&server, &admin, &sam).await;
        let expected = json!({"kind": "reset", "state": "open", "name": "sam", "role": "regular"});
        assert_eq!(check(&server, &secret).await.body, expected);
        let weak = reset(&server, &secret, "sam").await;
        assert_eq!(error(&weak), (422, "password_too_weak"));
        server.sign_in("sam", PASSWORD).await;
        assert!(signed_in().await);

        let done = reset(&server, &secret, NEW_PASSWORD).await;
        assert_eq!((done.status, &done.body), (200, &json!({"off": []})));
        assert!(!done.headers.contains_key("set-cookie"));
        assert!(!signed_in().await);
        server.sign_in("sam", NEW_PASSWORD).await;
        let again = reset(&server, &secret, PASSWORD).await;
        assert_eq!(error(&again), (409, "link_ended"));
        let expected = json!({"kind": "reset", "state": "used", "name": null, "role": null});
        assert_eq!(check(&server, &secret).await.body, expected);

        // Only the reason that a new password takes away goes.
        for (reasons, left) in [
            (&["require-password"][..], json!([])),
            (&["require-password", "switch-off"], json!(["switched_off"])),
        ] {
            for reason in reasons {
                let what = format!("POST /v1/accounts/{sam}/{reason}");
                assert_eq!(server.ask(&admin, &what, Value::Null).await.status, 200);
            }
            let (secret, _) = reset_link(&server, &admin, &sam).await;
            let sent = json!({"name": "sam", "password": NEW_PASSWORD});
            let still_off = server.ask_with("POST /v1/tokens", sent.clone(), &[]).await;
            assert_eq!(error(&still_off), (403, "account_off"));
            let done = reset(&server, &secret, NEW_PASSWORD).await;
            assert_eq!(done.body["off"], left);
            let sign_in = server.ask_with("POST /v1/tokens", sent, &[]).await;
            assert_eq!(sign_in.status == 200, left == json!([]));
        }

        // An admin's password has to meet the rule for admins.
        let robin = server.add(&admin, "robin", "admin").await;
        let (secret, _) = reset_link(&server, &admin, &robin).await;
        let weak = reset(&server, &secret, PASSWORD).await;
        assert_eq!(error(&weak), (422, "password_too_weak"));
    }

    #[tokio::test]
    async fn an_admin_hears_if_a_cancel_came_too_late() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let cancel = async |id: &str| {
            let what = format!("DELETE /v1/links/{id}");
            server.ask(&admin, &what, Value::Null).await
        };
        let (secret, id) = invite(&server, &admin).await;
        assert_eq!(cancel(&id).await.status, 204);
        assert_eq!(state(&server, &secret).await, "cancelled");
        assert_eq!(error(&cancel(&id).await), (409, "link_ended"));
        let (secret, id) = invite(&server, &admin).await;
        assert_eq!(join(&server, &secret, "sam", PASSWORD).await.status, 200);
        let late = cancel(&id).await;
        assert_eq!(late.body["message"], "This link was already used.");
        assert_eq!(state(&server, &secret).await, "used");
        assert_eq!(cancel("none").await.status, 404);
    }

    #[tokio::test]
    async fn wrong_links_get_one_answer_and_hold_up_nobody_with_a_right_one() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let (invite, id) = invite(&server, &admin).await;
        let (link, _) = reset_link(&server, &admin, &sam).await;
        let expected = check(&server, "rf_i_made-up").await;
        assert_eq!(error(&expected), (404, "not_found"));
        // The ID that admins see, nothing, and each kind where the other belongs.
        for answer in [
            check(&server, &id).await,
            check(&server, "").await,
            join(&server, &link, "robin", PASSWORD).await,
            join(&server, "rf_r_made-up", "robin", PASSWORD).await,
            reset(&server, &invite, NEW_PASSWORD).await,
            reset(&server, "rf_i_made-up", NEW_PASSWORD).await,
        ] {
            assert_eq!((answer.status, &answer.body), (404, &expected.body));
        }
        for _ in 7..WRONG_HERE {
            assert_eq!(check(&server, "wrong").await.status, 404);
        }
        for answer in [
            check(&server, "wrong").await,
            join(&server, "wrong", "robin", PASSWORD).await,
            reset(&server, "wrong", NEW_PASSWORD).await,
        ] {
            assert_eq!(error(&answer), (429, "too_many_requests"));
            assert!(answer.headers.contains_key("retry-after"));
        }
        assert_eq!(join(&server, &invite, "robin", PASSWORD).await.status, 200);
        assert_eq!(reset(&server, &link, NEW_PASSWORD).await.status, 200);
    }

    /// Both halves of a join or a reset, with something else in between.
    #[tokio::test]
    async fn whoever_saves_first_wins() {
        let server = TestServer::new().await;
        let app = &server.app;
        let admin = server.admin().await;
        let ended = |failure: Failure| assert!(matches!(failure.error, ErrorCode::LinkEnded));

        let join_as = |secret: &str, name: &str| Join {
            secret: secret.into(),
            name: name.into(),
            password: PASSWORD.into(),
        };
        // Two joins.
        let (secret, _) = invite(&server, &admin).await;
        let (sam, robin) = (join_as(&secret, "sam"), join_as(&secret, "robin"));
        let (sam_name, sam_password) = check_join(app, &visitor(), &sam).await.ok().unwrap();
        let (name, password) = check_join(app, &visitor(), &robin).await.ok().unwrap();
        save_join(app, &visitor(), &sam.secret, &sam_name, &sam_password)
            .await
            .unwrap();
        let late = save_join(app, &visitor(), &robin.secret, &name, &password).await;
        ended(late.unwrap_err());

        // A join and a cancel. The other order: `an_admin_hears_if_a_cancel_came_too_late`.
        let (secret, id) = invite(&server, &admin).await;
        let robin = join_as(&secret, "robin");
        let (name, password) = check_join(app, &visitor(), &robin).await.ok().unwrap();
        let cancel = format!("DELETE /v1/links/{id}");
        assert_eq!(server.ask(&admin, &cancel, Value::Null).await.status, 204);
        let late = save_join(app, &visitor(), &robin.secret, &name, &password).await;
        ended(late.unwrap_err());
        let accounts = server.ask(&admin, "GET /v1/accounts", Value::Null).await;
        let accounts = accounts.body.as_array().unwrap().clone();
        assert_eq!(accounts.len(), 2);

        // A reset and a new password. The other way around, the reset signs that device out.
        let sam = accounts.iter().find(|account| account["name"] == "sam");
        let sam = sam.unwrap()["id"].as_str().unwrap();
        let token = server.sign_in("sam", PASSWORD).await;
        let half = async |password: &str| {
            let (secret, _) = reset_link(&server, &admin, sam).await;
            let sent = PasswordReset {
                secret: secret.into(),
                password: password.into(),
            };
            let password = check_reset(app, &visitor(), &sent).await.ok().unwrap();
            (sent.secret, password)
        };
        let (secret, password) = half(PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        let changed = server.ask(&token, "POST /v1/me/password", new).await;
        assert_eq!(changed.status, 204);
        ended(
            save_reset(app, &visitor(), &secret, &password)
                .await
                .unwrap_err(),
        );
        server.sign_in("sam", NEW_PASSWORD).await;

        // A reset with a password that was good enough until sam became an admin.
        let (secret, password) = half(PASSWORD).await;
        let promote = format!("PATCH /v1/accounts/{sam}");
        let promoted = server.ask(&admin, &promote, json!({"role": "admin"})).await;
        assert_eq!(promoted.status, 200, "{}", promoted.body);
        let late = save_reset(app, &visitor(), &secret, &password).await;
        assert!(matches!(late.unwrap_err().error, ErrorCode::Conflict));
        server.sign_in("sam", NEW_PASSWORD).await;
    }

    #[tokio::test]
    async fn two_at_once_through_the_routes_have_one_winner() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let (secret, _) = invite(&server, &admin).await;
        let (one, two) = tokio::join!(
            join(&server, &secret, "sam", PASSWORD),
            join(&server, &secret, "robin", PASSWORD)
        );
        let mut statuses = [one.status, two.status];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409]);

        let (secret, id) = invite(&server, &admin).await;
        let cancel = format!("DELETE /v1/links/{id}");
        let (joined, cancelled) = tokio::join!(
            join(&server, &secret, "charlie", PASSWORD),
            server.ask(&admin, &cancel, Value::Null)
        );
        assert_ne!(joined.status == 200, cancelled.status == 204);
    }

    #[tokio::test]
    async fn activity_says_what_happened_to_links() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let (secret, _) = invite(&server, &admin).await;
        join(&server, &secret, "robin", PASSWORD).await;
        let (_, unused) = invite(&server, &admin).await;
        let cancel = async |id: &str| {
            let what = format!("DELETE /v1/links/{id}");
            assert_eq!(server.ask(&admin, &what, Value::Null).await.status, 204);
        };
        cancel(&unused).await;
        cancel(&reset_link(&server, &admin, &sam).await.1).await;
        let (secret, _) = reset_link(&server, &admin, &sam).await;
        reset(&server, &secret, NEW_PASSWORD).await;
        type Line = (String, Option<String>, Option<String>);
        let lines: Vec<Line> = sqlx::query_as(
            "SELECT what, subject_name, by_name FROM activity WHERE what LIKE '%link%'
                 OR what LIKE 'invite%' ORDER BY id",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        let expected = [
            ("invite_added", None, Some("alex")),
            ("invite_used", Some("robin"), Some("robin")),
            ("invite_added", None, Some("alex")),
            ("invite_cancelled", None, Some("alex")),
            ("reset_link_added", Some("sam"), Some("alex")),
            ("reset_link_cancelled", Some("sam"), Some("alex")),
            ("reset_link_added", Some("sam"), Some("alex")),
            ("reset_link_used", Some("sam"), None),
        ];
        let text = |text: &str| text.to_owned();
        let expected =
            expected.map(|(what, about, by)| (text(what), about.map(text), by.map(text)));
        assert_eq!(lines, expected);
    }
}
