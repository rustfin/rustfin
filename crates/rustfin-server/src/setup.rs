//! Claiming a new server: the setup code, who may use it, the first admin, and `rustfin setup-code`.

use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result};
use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
};
use axum_extra::extract::CookieJar;
use data_encoding::{Encoding, Specification};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use subtle::ConstantTimeEq;
use tracing_subscriber::fmt::{format::Writer, time::FormatTime};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Role},
    activity::{Entry, What},
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, Input, InputErrors},
    backup::{self, Backup},
    clock::{self, MINUTE},
    db, https,
    logging::Secret,
    restore::{self, PreparedRestore, RestoreAnswer, RestoreStarted},
    router,
    self_check::Warning,
    settings::{LogFormat, Settings},
    sign_in::{self, Me},
    tries::{self, WrongSecrets},
    visitor::{Place, Visitor},
};

const FILE: &str = "setup-code";
/// How long `rustfin setup-code` lets in visitors whose place is not sure.
const OPEN_FOR: i64 = 15 * MINUTE;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(show, set_up))
        .routes(routes!(list_backups))
        .routes(routes!(prepare_restore))
        .routes(routes!(start_restore))
        .routes(routes!(cancel_restore))
        .layer(DefaultBodyLimit::max(sign_in::BODY_LIMIT))
}

/// 80 random bits. It has no `Debug`, so it can't slip into a log.
struct Code([u8; 10]);

/// Crockford's base32: no I, L, O or U, because people mix those up.
static CROCKFORD: LazyLock<Encoding> = LazyLock::new(|| {
    let mut form = Specification::new();
    form.symbols.push_str("0123456789ABCDEFGHJKMNPQRSTVWXYZ");
    form.translate.from.push_str("abcdefghjkmnpqrstvwxyzOoIiLl");
    form.translate.to.push_str("ABCDEFGHJKMNPQRSTVWXYZ001111");
    form.ignore.push_str("- \t\r\n");
    form.encoding().expect("a valid encoding")
});

impl Code {
    fn read(text: &str) -> Option<Self> {
        let bytes = CROCKFORD.decode(text.as_bytes()).ok()?;
        bytes.try_into().ok().map(Self)
    }

    /// As `XXXX-XXXX-XXXX-XXXX`.
    fn show(&self) -> String {
        let text = CROCKFORD.encode(&self.0);
        let parts: Vec<_> = (0..text.len())
            .step_by(4)
            .map(|i| &text[i..i + 4])
            .collect();
        parts.join("-")
    }

    /// The code in the file. None when there is none, or a stop cut it off while it was written.
    fn saved(folder: &Path) -> io::Result<Option<Self>> {
        match fs::read_to_string(folder.join(FILE)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            text => Ok(Self::read(&text?)),
        }
    }

    /// Plain text, because whoever can read this folder already owns the server.
    fn make(folder: &Path) -> io::Result<Self> {
        remove(folder)?;
        let code = Self(db::random());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(folder.join(FILE))?;
        writeln!(file, "{}", code.show())?;
        file.sync_all()?;
        Ok(code)
    }
}

fn remove(folder: &Path) -> io::Result<()> {
    match fs::remove_file(folder.join(FILE)) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Deletes the code, once there is an admin. It is dead by then, so a failure only leaves a useless
/// file, which the next start deletes.
pub fn forget_code(folder: &Path) {
    if let Err(error) = remove(folder) {
        tracing::warn!(%error, "can't delete the used setup code");
    }
}

/// What the routes need besides the database.
pub struct Setup {
    folder: PathBuf,
    data_will_be_lost: bool,
    wrong: WrongSecrets,
}

impl Setup {
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            data_will_be_lost: db::warning_about(folder) == Some(Warning::DataWillBeLost),
            wrong: WrongSecrets::default(),
        }
    }
}

#[derive(FromRow)]
struct Status {
    setup_done: bool,
    setup_opened_at: Option<i64>,
}

/// Whether there has been an admin.
pub async fn is_done(db: &SqlitePool) -> sqlx::Result<bool> {
    Ok(Status::read(&mut *db.acquire().await?).await?.setup_done)
}

impl Status {
    async fn read(db: &mut SqliteConnection) -> sqlx::Result<Self> {
        sqlx::query_as("SELECT setup_done, setup_opened_at FROM server")
            .fetch_one(db)
            .await
    }

    /// Why this visitor may not set the server up. None: they may.
    fn refuses(&self, app: &App, visitor: &Visitor, headers: &HeaderMap) -> Option<Refused> {
        // Also not after the clock was set back, as with a password typed again.
        let is_opened = self
            .setup_opened_at
            .is_some_and(|at| (0..OPEN_FOR).contains(&(app.clock.now() - at)));
        match visitor.place {
            Place::Outside => Some(Refused::Outside),
            Place::NotSure if !is_opened => Some(Refused::NotSure),
            // Another website's name can be made to lead to this server, and then its page could
            // read our answers.
            _ if !app.visitors.is_our_address(headers) => Some(Refused::Address),
            _ => None,
        }
    }
}

/// At a start: makes the code if there is none yet, and says on the console what to do.
pub async fn announce(app: &App, port: u16, settings: &Settings) -> Result<()> {
    let folder = &settings.folders.config;
    if Status::read(&mut *app.db.acquire().await?)
        .await?
        .setup_done
    {
        // A stop right after setup can leave it behind.
        forget_code(folder);
        return Ok(());
    }
    let code = || Code::saved(folder)?.map_or_else(|| Code::make(folder), Ok);
    let code = code().with_context(|| cant_use_code(folder))?;
    let format = &settings.log.format;
    say(format, &how_to(settings, port, &code));
    Ok(())
}

fn cant_use_code(folder: &Path) -> String {
    format!("can't use the setup code {}", folder.join(FILE).display())
}

fn how_to(settings: &Settings, port: u16, code: &Code) -> String {
    format!(
        "Rustfin isn't set up yet. At home, open {} and type this setup code: {}",
        address(settings, port),
        code.show()
    )
}

pub fn in_container() -> bool {
    ["/.dockerenv", "/run/.containerenv"]
        .iter()
        .any(|mark| Path::new(mark).exists())
}

/// The IPv4 address this machine sends from.
pub fn own_address() -> Option<Ipv4Addr> {
    // Any on the internet.
    match router::sends_from(Ipv4Addr::new(192, 0, 2, 1).into()).ok()? {
        IpAddr::V4(address) => Some(address),
        IpAddr::V6(_) => None,
    }
}

/// Where a browser at home finds this server, as far as it can know that itself.
fn address(settings: &Settings, port: u16) -> String {
    let http = &settings.http;
    let ip = if !http.address.is_unspecified() {
        Some(http.address)
    } else if in_container() {
        // Its own address and port are not the ones people use.
        None
    } else {
        own_address().map(IpAddr::from)
    };
    let own = ip.map_or_else(
        || format!("http://<this machine's IP address>:{port}"),
        |ip| format!("http://{}", SocketAddr::new(ip, port)),
    );
    // Only this machine itself gets in there. Others come through something in front of the server.
    let name = settings.https.name.as_deref();
    let name = || name.map(|name| https::address(name, settings.https.port));
    let front = http.public_address.clone().or_else(name);
    match front.filter(|_| http.address.is_loopback()) {
        Some(front) => format!("{front} (or {own} on the server's machine)"),
        None => own,
    }
}

/// Straight to the console, because a log is kept and passed on, and the code must not be. With JSON
/// logs the line has their form: `docker logs` mixes both, and a log reader must not trip over it.
fn say(format: &LogFormat, message: &str) {
    let line = match format {
        LogFormat::Text => message.to_owned(),
        LogFormat::Json => {
            let mut timestamp = String::new();
            // Writing into a text can't fail.
            let _ = tracing_subscriber::fmt::time::SystemTime
                .format_time(&mut Writer::new(&mut timestamp));
            let fields = json!({"message": message});
            json!({"timestamp": timestamp, "level": "INFO", "fields": fields, "target": "rustfin"})
                .to_string()
        }
    };
    // Nobody may be reading. That must not stop the server.
    let _ = writeln!(io::stdout(), "{line}");
}

/// `rustfin setup-code`. Works on the database itself, which the running server reads every time.
#[tokio::main(flavor = "current_thread")]
pub async fn show_code(settings: Settings) -> Result<()> {
    let folder = &settings.folders.config;
    let db = db::open_existing(folder).await?;
    if Status::read(&mut *db.acquire().await?).await?.setup_done {
        println!(
            "This server is already set up. Sign in. If no admin can, run: rustfin recover-admin <name>"
        );
        return Ok(());
    }
    let code = Code::saved(folder).with_context(|| cant_use_code(folder))?;
    let code =
        code.context("there is no setup code yet. Start the server once, then try again.")?;
    open_page(&db, clock::now()).await?;
    db.close().await;
    println!("{}", how_to(&settings, settings.http.port, &code));
    println!(
        "For the next 15 minutes this also works for visitors the server can't place, such as those who come through Docker or a proxy that isn't in http.trusted_proxies."
    );
    Ok(())
}

async fn open_page(db: &SqlitePool, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE server SET setup_opened_at = ?")
        .bind(now)
        .execute(db)
        .await?;
    Ok(())
}

/// Why someone can't set the server up from where they are.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum Refused {
    /// They are not on the home network.
    Outside,
    /// The server can't tell whether they are.
    NotSure,
    /// They opened the server by a name it doesn't know.
    Address,
}

impl Refused {
    fn message(self) -> &'static str {
        match self {
            Self::Outside => {
                "Setup only works from your home network. Connect to that network, then open this page again. If you are at home, add your network to http.home_networks."
            }
            Self::NotSure => {
                "The server can't tell if you are at home. On the server's machine, run `rustfin setup-code`, or with Docker: `docker exec <container> rustfin setup-code`. Then try again within 15 minutes. If you use a reverse proxy, adding it to http.trusted_proxies helps too."
            }
            Self::Address => {
                "Open this page by the server's IP address, such as http://192.168.1.2:8420, or by the address in http.public_address, or by the name in https.name."
            }
        }
    }
}

/// Whether the server waits for its first admin. When it doesn't, the rest is empty.
#[derive(Serialize, ToSchema)]
struct SetupStatus {
    /// It can be set up. Once it is, that never changes back.
    open: bool,
    /// Why you can't set it up from where you are. `null`: you can.
    refused: Option<Refused>,
    /// How to fix that, in English.
    message: Option<&'static str>,
    /// The config folder is inside a container, so everything is lost when that is replaced. Tell
    /// people before they set up.
    data_will_be_lost: bool,
    /// Someone is restoring a backup, so nobody can set up until that is done or cancelled.
    restoring: bool,
}

/// Whether the server can be set up, and by you.
#[utoipa::path(
    get,
    path = "/setup",
    operation_id = "getSetup",
    security(()),
    responses((status = 200, description = "Where setup stands", body = SetupStatus), CommonErrors)
)]
async fn show(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
) -> Result<Json<SetupStatus>, Failure> {
    app.restores.expire(app.clock.now()).await;
    let status = Status::read(&mut *app.db.acquire().await?).await?;
    let open = !status.setup_done;
    let refused = status.refuses(&app, &visitor, &headers).filter(|_| open);
    Ok(Json(SetupStatus {
        open,
        refused,
        message: refused.map(Refused::message),
        data_will_be_lost: open && app.setup.data_will_be_lost,
        restoring: open && app.restores.is_running(),
    }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct FirstAdmin {
    /// The setup code from the server's console. Upper and lower case, spaces and dashes don't matter.
    #[schema(value_type = String, max_length = 64)]
    code: Secret,
    #[schema(min_length = 1, max_length = 64)]
    name: String,
    /// At least 15 characters, and hard to guess.
    #[schema(value_type = String, format = Password, max_length = 256)]
    password: Secret,
}

/// Set the server up: makes the first admin, and signs this browser in with a cookie.
#[utoipa::path(
    post,
    path = "/setup",
    operation_id = "setUp",
    security(()),
    request_body = FirstAdmin,
    responses(
        (status = 200, description = "Set up, and signed in. The cookie comes along", body = Me),
        (status = 403, description = "The code is wrong, or not from where you are: `getSetup` says why", body = ApiError),
        (status = 409, description = "Already set up, or a backup is being restored", body = ApiError),
        (status = 429, description = "Too many wrong codes. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn set_up(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<FirstAdmin>,
) -> Result<(CookieJar, Json<Me>), Failure> {
    app.restores.expire(app.clock.now()).await;
    // Everything up to the commit is one write, hashing the password included: nobody else has
    // anything to save yet, and whoever comes second waits here and then finds setup closed.
    let mut change = db::change(&app.db).await?;
    may_set_up(&app, &mut change, &visitor, &headers, &sent.code).await?;
    if app.restores.is_running() {
        return Err(Failure::from(ErrorCode::Conflict)
            .message("A backup is being restored. Wait until that is done, or cancel it."));
    }
    let name = accounts::clean_name(&sent.name)?;
    let password = app
        .passwords
        .make(&sent.password, &name, Role::Admin)
        .await?;
    let id = accounts::insert(&mut change, &name, Some(Role::Admin), None).await?;
    accounts::set_password(&mut change, &id, &password, None).await?;
    let entry = Entry {
        at: app.clock.now(),
        what: What::SetUp,
        about: (&id, &name),
        by: Some((&id, &name)),
        address: Some(visitor.address),
    };
    entry.add(&mut change).await?;
    change.commit().await?;
    app.record.saved(&app.db).await?;
    forget_code(&app.setup.folder);
    sign_in::sign_in_new(&app, &visitor, &headers, (id, name), password).await
}

pub const ALREADY_SET_UP: &str = "This server is already set up. Sign in.";

/// Whether this visitor may set the server up: it isn't yet, they are at home, and have the code.
async fn may_set_up(
    app: &App,
    db: &mut SqliteConnection,
    visitor: &Visitor,
    headers: &HeaderMap,
    code: &Secret,
) -> Result<(), Failure> {
    let status = Status::read(db).await?;
    if status.setup_done {
        return Err(Failure::from(ErrorCode::Conflict).message(ALREADY_SET_UP));
    }
    if let Some(refused) = status.refuses(app, visitor, headers) {
        return Err(Failure::from(ErrorCode::Forbidden).message(refused.message()));
    }
    check_code(app, visitor, code)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SetupCode {
    /// The setup code from the server's console.
    #[schema(value_type = String, max_length = 64)]
    code: Secret,
}

/// The backups that a new server can start from. Needs the setup code.
#[utoipa::path(
    post,
    path = "/setup/backups",
    operation_id = "listSetupBackups",
    security(()),
    request_body = SetupCode,
    responses(
        (status = 200, description = "The backups, the newest first", body = Vec<Backup>),
        (status = 403, description = "The code is wrong, or not from where you are: `getSetup` says why", body = ApiError),
        (status = 409, description = "Already set up, or the backups folder can't be read", body = ApiError),
        (status = 429, description = "Too many wrong codes. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn list_backups(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<SetupCode>,
) -> Result<Json<Vec<Backup>>, Failure> {
    let mut db = app.db.acquire().await?;
    may_set_up(&app, &mut db, &visitor, &headers, &sent.code).await?;
    drop(db);
    let server = backup::server_id(&app.db).await?;
    let backups = backup::list(&app.restores.settings.folders, server).await;
    Ok(Json(backups.map_err(|error| {
        backup::failed(error, backup::CANT_READ)
    })?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SetupRestore {
    /// The setup code from the server's console.
    #[schema(value_type = String, max_length = 64)]
    code: Secret,
    /// A random ID that the app makes up for each try, and sends again each time it asks again.
    #[schema(pattern = "^[A-Za-z0-9_-]{16,64}$")]
    attempt: String,
    /// The `name` of a backup in the list.
    #[schema(max_length = 255)]
    backup: String,
}

/// Prepare a restore instead of setting up: checks the backup, and says what restoring it would do.
/// Needs the setup code. Once the check begins, nobody can set the server up until the restore is started or
/// cancelled, or the plan waited 15 minutes for an answer.
///
/// A large backup takes minutes. When the check isn't done after 20 seconds, `plan` is `null`: ask again
/// with the same `attempt` and `backup`, which goes on with the same check. If that failed in between, you
/// hear it then. Once there is a plan, asking again gives the same one. Another attempt for the same backup
/// joins too. An attempt that `cancelSetupRestore` ended is refused from then on: the server remembers the
/// last 100, until it stops. A new one waits until the cancelled check has ended, and until then `plan` is
/// `null` too. At most 100 can want one restore at a time.
#[utoipa::path(
    post,
    path = "/setup/restore",
    operation_id = "prepareSetupRestore",
    security(()),
    request_body = SetupRestore,
    responses(
        (status = 200, description = "What it would do, or that it is still being checked", body = PreparedRestore),
        (status = 403, description = "The code is wrong, or not from where you are: `getSetup` says why", body = ApiError),
        (status = 404, description = "No such backup", body = ApiError),
        (status = 409, description = "Already set up, the backup can't be used, another restore is running, this one was cancelled, or too many attempts want it", body = ApiError),
        (status = 429, description = "Too many wrong codes. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn prepare_restore(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<SetupRestore>,
) -> Result<Json<PreparedRestore>, Failure> {
    let mut db = app.db.acquire().await?;
    may_set_up(&app, &mut db, &visitor, &headers, &sent.code).await?;
    drop(db);
    restore::prepare_for(&app, sent.attempt, sent.backup, true).await
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SetupRestoreStart {
    /// The setup code from the server's console.
    #[schema(value_type = String, max_length = 64)]
    code: Secret,
    /// The `id` of the plan.
    #[schema(max_length = 64)]
    id: String,
    /// When the plan `asks`: whether nobody was removed and nothing was taken away since its `record_at`.
    nothing_revoked: Option<bool>,
}

/// Restore the prepared backup, which also ends setup. Needs the setup code.
///
/// The server stops within seconds, puts the backup in place and is back by itself. Then people sign in
/// with their accounts from the backup.
#[utoipa::path(
    post,
    path = "/setup/restore/start",
    operation_id = "startSetupRestore",
    security(()),
    request_body = SetupRestoreStart,
    responses(
        (status = 200, description = "It starts", body = RestoreStarted),
        (status = 403, description = "The code is wrong, or not from where you are: `getSetup` says why", body = ApiError),
        (status = 409, description = "Already set up, or the restore was cancelled, waited too long, or is running already", body = ApiError),
        (status = 429, description = "Too many wrong codes. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn start_restore(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<SetupRestoreStart>,
) -> Result<Json<RestoreStarted>, Failure> {
    let mut db = app.db.acquire().await?;
    may_set_up(&app, &mut db, &visitor, &headers, &sent.code).await?;
    drop(db);
    let answer = RestoreAnswer {
        id: sent.id,
        nothing_revoked: sent.nothing_revoked,
    };
    restore::start_for(&app, answer, None, visitor.address).await
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SetupRestoreCancel {
    /// The setup code from the server's console.
    #[schema(value_type = String, max_length = 64)]
    code: Secret,
    /// The `attempt` of `prepareSetupRestore`. None: the restore ends for everyone who wants it.
    #[schema(pattern = "^[A-Za-z0-9_-]{16,64}$")]
    attempt: Option<String>,
}

/// Cancel a restore, also while the backup is still being checked, so that the server can be set up again.
/// Needs the setup code.
///
/// With an `attempt` only that one ends, now or when it only arrives later. A restore that another attempt
/// wants too goes on.
#[utoipa::path(
    post,
    path = "/setup/restore/cancel",
    operation_id = "cancelSetupRestore",
    security(()),
    request_body = SetupRestoreCancel,
    responses(
        (status = 204, description = "Cancelled. With an `attempt` also when there was nothing to cancel"),
        (status = 403, description = "The code is wrong, or not from where you are: `getSetup` says why", body = ApiError),
        (status = 409, description = "Already set up, or the restore has started already. Without an `attempt` also: there is none to cancel here", body = ApiError),
        (status = 429, description = "Too many wrong codes. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn cancel_restore(
    visitor: Visitor,
    State(app): State<App>,
    headers: HeaderMap,
    Input(sent): Input<SetupRestoreCancel>,
) -> Result<StatusCode, Failure> {
    let mut db = app.db.acquire().await?;
    may_set_up(&app, &mut db, &visitor, &headers, &sent.code).await?;
    drop(db);
    restore::cancel_for(&app, sent.attempt).await
}

fn check_code(app: &App, visitor: &Visitor, typed: &Secret) -> Result<(), Failure> {
    let saved = Code::saved(&app.setup.folder).map_err(|error| {
        tracing::error!(%error, "can't read the setup code");
        ErrorCode::InternalServerError
    })?;
    #[expect(clippy::disallowed_methods, reason = "to compare it")]
    let typed = Code::read(typed.expose_secret());
    let is_right = match (saved, typed) {
        // Takes as long wherever the first difference is.
        (Some(saved), Some(typed)) => saved.0.ct_eq(&typed.0).into(),
        _ => false,
    };
    let network = tries::network(visitor.address);
    match app.setup.wrong.judge(is_right, &network, app.clock.now()) {
        Ok(true) => Ok(()),
        Ok(false) => {
            Err(Failure::from(ErrorCode::WrongCode).message("That is not the setup code."))
        }
        Err(wait) => Err(Failure::from(ErrorCode::TooManyRequests)
            .message("Too many wrong codes. Wait a little, then try again.")
            .retry_after(wait)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::Value;

    use super::*;
    use crate::{
        settings::Http,
        testing::{self, ADMIN_PASSWORD, Answer, TestServer},
        tries::WRONG_HERE,
    };

    const HOME: [u8; 4] = [192, 168, 77, 5];
    const OUTSIDE: [u8; 4] = [203, 0, 113, 5];
    const HOST: (&str, &str) = ("host", "192.168.77.2:8420");
    /// Whoever sends this without being a listed proxy has no sure place.
    const UNLISTED: (&str, &str) = ("x-forwarded-for", "192.168.77.5");

    /// A server that waits for its first admin, and its code.
    async fn waiting() -> (TestServer, String) {
        let settings = Http {
            public_address: Some("https://tv.example.com".into()),
            trusted_proxies: vec!["192.168.77.9/32".parse().unwrap()],
            ..Http::default()
        };
        let server = TestServer::not_set_up(&settings).await;
        let code = Code::make(&server.app.setup.folder).unwrap().show();
        (server, code)
    }

    async fn claim(server: &TestServer, code: &str, name: &str, password: &str) -> Answer {
        let sent = json!({"code": code, "name": name, "password": password});
        server.ask_from(HOME, "POST /v1/setup", sent, &[HOST]).await
    }

    async fn accounts(server: &TestServer) -> i64 {
        let count = sqlx::query_scalar("SELECT count(*) FROM accounts");
        count.fetch_one(&server.app.db).await.unwrap()
    }

    #[test]
    fn a_code_is_read_however_it_is_typed() {
        let code = Code([0x00, 0x44, 0x32, 0x14, 0xc7, 0x42, 0x54, 0xb6, 0x35, 0xcf]);
        assert_eq!(code.show(), "0123-4567-89AB-CDEF");
        for typed in [
            "0123-4567-89AB-CDEF",
            "0123456789abcdef",
            " o i 2 3-4567 89Ab--cdef\n",
            "OL23-4567-89ab-cdef",
            "Ol23-4567-89ab-cdef",
            "oI23-4567-89ab-cdef",
        ] {
            assert!(
                Code::read(typed).is_some_and(|read| read.0 == code.0),
                "{typed}"
            );
        }
        for typed in [
            "",
            "0123-4567-89AB",
            "0123-4567-89AB-CDEF-0123-4567",
            "0123-4567-89AB-CDEU",
            "é",
        ] {
            assert!(Code::read(typed).is_none(), "{typed}");
        }
        for _ in 0..100 {
            let code = Code(db::random());
            assert!(Code::read(&code.show()).is_some_and(|read| read.0 == code.0));
        }
    }

    #[test]
    fn the_console_names_the_address_that_people_can_use() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        settings.http.address = Ipv4Addr::LOCALHOST.into();
        assert_eq!(address(&settings, 8420), "http://127.0.0.1:8420");
        let here = "(or http://127.0.0.1:8420 on the server's machine)";
        settings.https.name = Some("tv.example.com".into());
        let by_name = format!("https://tv.example.com:8421 {here}");
        assert_eq!(address(&settings, 8420), by_name);
        settings.http.public_address = Some("https://films.example.com".into());
        let public = format!("https://films.example.com {here}");
        assert_eq!(address(&settings, 8420), public);
        settings.http.address = Ipv4Addr::new(192, 168, 77, 2).into();
        assert_eq!(address(&settings, 8420), "http://192.168.77.2:8420");
    }

    #[tokio::test]
    async fn only_home_can_set_up_and_only_at_an_address_of_ours() {
        let (server, code) = waiting().await;
        let proxy = [192, 168, 77, 9];
        let from_outside = ("x-forwarded-for", "203.0.113.5");
        let check = async |from: [u8; 4], headers: &[(&str, &str)], refused: Value| {
            let answer = server
                .ask_from(from, "GET /v1/setup", Value::Null, headers)
                .await;
            assert_eq!(answer.body["open"], true);
            assert_eq!(answer.body["refused"], refused, "{from:?} {headers:?}");
            assert_eq!(answer.body["message"].is_null(), refused.is_null());
            // The code is right, so only the name can be wrong.
            let sent = json!({"code": code, "name": "", "password": ADMIN_PASSWORD});
            let tried = server.ask_from(from, "POST /v1/setup", sent, headers).await;
            if refused.is_null() {
                assert_eq!(tried.status, 422, "{from:?} {headers:?}");
            } else {
                assert_eq!(tried.status, 403, "{from:?} {headers:?}");
                assert_eq!(tried.body["error"], "forbidden");
                assert_eq!(tried.body["message"], answer.body["message"]);
            }
        };
        check(HOME, &[HOST], Value::Null).await;
        check(OUTSIDE, &[HOST], "outside".into()).await;
        check(proxy, &[HOST, UNLISTED], Value::Null).await;
        check(proxy, &[HOST, from_outside], "outside".into()).await;
        check(proxy, &[HOST], "not_sure".into()).await;
        check(HOME, &[HOST, UNLISTED], "not_sure".into()).await;
        check(OUTSIDE, &[HOST, UNLISTED], "not_sure".into()).await;
        for (host, is_ours) in [
            ("127.0.0.1", true),
            ("[::1]:8420", true),
            ("[2001:db8::1]", true),
            ("localhost:8420", true),
            ("LOCALHOST", true),
            ("tv.example.com", true),
            ("tv.example.com:8420", false),
            ("nas:8420", false),
            ("evil.example", false),
            ("192.168.77.2.evil.example", false),
            ("localhost.evil.example", false),
            ("", false),
        ] {
            let refused = if is_ours {
                Value::Null
            } else {
                "address".into()
            };
            check(HOME, &[("host", host)], refused).await;
        }
        check(HOME, &[], "address".into()).await;

        // What `rustfin setup-code` does.
        open_page(&server.app.db, server.app.clock.now())
            .await
            .unwrap();
        let minutes = |n: u64| Duration::from_secs(n * 60);
        server.app.clock.move_on(minutes(10));
        check(HOME, &[HOST, UNLISTED], Value::Null).await;
        check(
            HOME,
            &[("host", "evil.example"), UNLISTED],
            "address".into(),
        )
        .await;
        check(OUTSIDE, &[HOST], "outside".into()).await;
        server.app.clock.move_on(minutes(5));
        check(HOME, &[HOST, UNLISTED], "not_sure".into()).await;
        assert_eq!(accounts(&server).await, 0);
    }

    #[tokio::test]
    async fn setting_up_signs_in_and_closes_setup_for_good() {
        let (server, code) = waiting().await;
        let wrong = claim(&server, "0000-0000-0000-0000", "alex", ADMIN_PASSWORD).await;
        assert_eq!(
            (wrong.status, &wrong.body["error"]),
            (403, &"wrong_code".into())
        );
        // A refused password uses nothing up.
        let weak = claim(&server, &code, "alex", "too short").await;
        assert_eq!((weak.status, accounts(&server).await), (422, 0));

        let answer = claim(&server, &code.to_lowercase(), "alex", ADMIN_PASSWORD).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["account"]["role"], "admin");
        let cookie = answer.headers["set-cookie"].to_str().unwrap();
        let cookie = [HOST, ("cookie", cookie.split(';').next().unwrap())];
        let me = server.ask_with("GET /v1/me", Value::Null, &cookie).await;
        assert_eq!(me.body, answer.body);
        assert!(!server.app.setup.folder.join(FILE).exists());

        // Also not with the file back, as after a stop in between, and not without any admin left.
        for _ in 0..2 {
            fs::write(server.app.setup.folder.join(FILE), &code).unwrap();
            let again = claim(&server, &code, "sam", ADMIN_PASSWORD).await;
            assert_eq!(
                (again.status, &again.body["error"]),
                (409, &"conflict".into())
            );
            let outside = server
                .ask_from(OUTSIDE, "GET /v1/setup", Value::Null, &[])
                .await;
            let closed = json!({"open": false, "refused": null, "message": null, "data_will_be_lost": false, "restoring": false});
            assert_eq!(outside.body, closed);
            sqlx::query("DELETE FROM accounts")
                .execute(&server.app.db)
                .await
                .unwrap();
        }
        assert_eq!(accounts(&server).await, 0);
    }

    #[tokio::test]
    async fn two_browsers_at_once_make_one_admin() {
        let (server, code) = waiting().await;
        let (one, two, three) = tokio::join!(
            claim(&server, &code, "alex", ADMIN_PASSWORD),
            claim(&server, &code, "sam", ADMIN_PASSWORD),
            claim(&server, &code, "robin", ADMIN_PASSWORD),
        );
        let mut statuses = [one.status, two.status, three.status];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409, 409]);
        assert_eq!(accounts(&server).await, 1);
    }

    #[tokio::test]
    async fn too_many_wrong_codes_have_to_wait() {
        let (server, code) = waiting().await;
        for _ in 0..WRONG_HERE {
            assert_eq!(claim(&server, "wrong", "alex", "").await.status, 403);
        }
        let refused = claim(&server, &code, "alex", ADMIN_PASSWORD).await;
        assert_eq!(refused.status, 429);
        assert!(refused.headers.contains_key("retry-after"));
        server.app.clock.move_on(Duration::from_secs(60));
        let answer = claim(&server, &code, "alex", ADMIN_PASSWORD).await;
        assert_eq!(answer.status, 200);
    }

    #[tokio::test]
    async fn recover_admin_on_a_new_server_closes_setup_too() {
        let (server, code) = waiting().await;
        server.recover("alex").await;
        let answer = claim(&server, &code, "sam", ADMIN_PASSWORD).await;
        assert_eq!(answer.status, 409);
    }
}
