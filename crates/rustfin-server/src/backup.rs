//! Backups: what goes in, making, listing and removing them, and opening one that anyone may have made.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, BufReader, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use axum::{Json, extract::State, http::StatusCode};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};
use tokio::task::spawn_blocking;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use zip::{CompressionMethod, ZipWriter, read::read_zipfile_from_stream, write::SimpleFileOptions};

use crate::{
    accounts::Change,
    activity::{Entry, What},
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id},
    clock, db, edit_settings, https, logs, passwords,
    record::{is_possible, lock_file},
    restore::{REPLACED, hold, step},
    sessions::ConfirmedAdmin,
    settings::{Folders, Settings},
    tmdb,
};

/// Every table, and whether a backup holds it. One that isn't listed never gets in, and a test fails
/// until it is: sign-ins, passes, links and keys to other services never belong in a backup.
pub const TABLES: [(&str, bool); 23] = [
    ("_sqlx_migrations", true),
    ("access_record", true),
    ("account_libraries", true),
    ("account_off", true),
    ("account_settings", true),
    ("accounts", true),
    ("activity", true),
    ("api_keys", true),
    // They are about this machine: a restore leaves it those it has.
    ("dns_records", false),
    // They name files, and one from a made-up backup could be any file on this machine. `open_path` in
    // `titles.rs` only opens what is in a confirmed folder.
    ("files", true),
    // Each runs once after a restore, whatever a made-up backup says about them.
    ("jobs", false),
    ("libraries", true),
    // They could be `/`. A restore confirms only those that this machine had already.
    ("library_folders", true),
    ("link_libraries", false),
    ("links", false),
    ("outside_check", false),
    ("playbacks", false),
    ("progress", true),
    // What it saw is about this machine, and it finds the rest out by itself.
    ("self_check", false),
    ("server", true),
    ("sessions", false),
    // As with `files`: what they name is only opened in a confirmed folder.
    ("subtitle_files", true),
    ("titles", true),
];

pub const MANIFEST: &str = "manifest.json";
pub const SETTINGS: &str = "settings.json";
pub const DATABASE: &str = "rustfin.db";
/// Every file in a backup, in this order, and how many bytes it may have. A stage that has files of its
/// own adds them here. A restore refuses any other name.
// ponytail: a database of more than 8 GiB can be backed up but not restored. Raise it when one gets near.
const FILES: [(&str, u64); 3] = [
    (MANIFEST, 64 * 1024),
    (SETTINGS, 1024 * 1024),
    (DATABASE, 8 * 1024 * 1024 * 1024),
];
const FORMAT: u32 = 1;
const LOCK: &str = ".backup.lock";
const WORK: &str = "making-backup";

/// What a backup says about itself.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub format: u32,
    /// The ID of the server it is of.
    pub server: String,
    /// The Rustfin that made it.
    pub version: String,
    /// The changes to the database's structure that it has.
    pub migrations: Vec<i64>,
    /// The number and the date of the last change in its access record.
    pub change: i64,
    pub changed_at: i64,
    pub made_at: i64,
    /// The server had a token for its domain's DNS. The token itself stays there.
    #[serde(default)]
    pub had_dns_token: bool,
    /// The same for the key for TMDb.
    #[serde(default)]
    pub had_tmdb_key: bool,
}

impl Manifest {
    pub async fn of(db: &mut SqliteConnection, made_at: i64) -> sqlx::Result<Self> {
        let (server, change, changed_at) =
            sqlx::query_as("SELECT id, access_change, access_changed_at FROM server")
                .fetch_one(&mut *db)
                .await?;
        let migrations =
            sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version");
        Ok(Self {
            format: FORMAT,
            server,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            migrations: migrations.fetch_all(db).await?,
            change,
            changed_at,
            made_at,
            had_dns_token: false,
            had_tmdb_key: false,
        })
    }

    fn check(&self) -> Result<()> {
        let is_newer = self.migrations.iter().any(|version| !db::knows(*version));
        if self.format > FORMAT || is_newer {
            return Err(refused(
                "This backup was made by a newer Rustfin. Update this server first, then restore it.",
            ));
        }
        ensure!(self.format == FORMAT, "it has an unknown form");
        ensure!(db::is_id(&self.server), "its server ID is not one");
        ensure!(
            is_possible(self.change),
            "its access record has an impossible number"
        );
        Ok(())
    }
}

/// Something a person can act on. All other errors here are for the log and the console.
#[derive(Debug)]
pub struct Refused(pub &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        to.write_str(self.0)
    }
}

impl std::error::Error for Refused {}

pub fn refused(message: &'static str) -> anyhow::Error {
    Refused(message).into()
}

/// SQLite repeats what is in a file, and that can be megabytes.
pub fn in_short(error: anyhow::Error) -> anyhow::Error {
    if error.is::<Refused>() {
        return error;
    }
    anyhow!(logs::cut(&format!("{error:#}")))
}

/// As an answer of `/v1`. What went wrong is in the log.
pub fn failed(error: anyhow::Error, otherwise: &'static str) -> Failure {
    if let Some(Refused(message)) = error.downcast_ref() {
        return Failure::from(ErrorCode::Conflict).message(message);
    }
    tracing::error!(error = format!("{error:#}"), "a backup or restore failed");
    Failure::from(ErrorCode::Conflict).message(otherwise)
}

fn new_name(server: &str) -> String {
    // The server's ID, because another server can use the same folder.
    format!(".rustfin-{server}.new")
}

/// At a start: removes what a backup left that was cut off, unless a command makes one right now.
pub fn clean_up(folders: &Folders, server: &str) {
    let clean = || {
        let lock = lock_file(&folders.config, LOCK)?;
        if lock.try_lock().is_ok() {
            remove_folder(&folders.config.join(WORK))?;
            remove_file(&folders.backups().join(new_name(server)))?;
        }
        io::Result::Ok(())
    };
    if let Err(error) = clean() {
        tracing::warn!(%error, "can't remove what is left of a backup that was cut off");
    }
}

/// Makes an empty folder for the server's user only.
pub fn new_folder(path: &Path) -> io::Result<()> {
    remove_folder(path)?;
    DirBuilder::new().mode(0o700).create(path)
}

pub fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Makes a file for the server's user only. Whatever has the name goes first, because others may write in
/// the backups folder: a link would lead the server to another file, and a pipe would hold it up.
pub fn new_file(path: &Path) -> io::Result<File> {
    remove_file(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600).open(path)
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Opens a file that anyone may have put there. Not a pipe or a device, and without waiting for one.
pub fn open_plain(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    let file = options
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "it is not a file"));
    }
    Ok(file)
}

/// Empties every table that never goes in a backup.
pub async fn empty_what_stays_out(db: &mut SqliteConnection) -> sqlx::Result<()> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(&mut *db)
    .await?;
    for table in tables {
        if !TABLES.contains(&(&table, true)) {
            let query = format!("DELETE FROM \"{}\"", table.replace('"', "\"\""));
            sqlx::query(sqlx::AssertSqlSafe(query))
                .execute(&mut *db)
                .await?;
        }
    }
    Ok(())
}

/// Copies a database that may be in use, without what never goes in a backup.
pub async fn copy_database(from: &SqlitePool, to: &Path) -> Result<()> {
    // Made here because SQLite would let everyone read it. It accepts an empty file.
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600).open(to)?;
    sqlx::query("VACUUM INTO ?")
        .bind(to.to_str().context("the folder's name is not UTF-8")?)
        .execute(from)
        .await?;
    let copy = db::open_copy(to).await?;
    let mut change = copy.begin().await?;
    empty_what_stays_out(&mut change).await?;
    // What `PRAGMA optimize` learned. It is made again, and it isn't in the structure we compare.
    let learned: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE name LIKE 'sqlite_stat%'")
            .fetch_all(&mut *change)
            .await?;
    for table in learned {
        let query = format!("DROP TABLE {table}");
        sqlx::query(sqlx::AssertSqlSafe(query))
            .execute(&mut *change)
            .await?;
    }
    change.commit().await?;
    // Deleted rows are still in the file until it is written anew.
    sqlx::query("VACUUM").execute(&copy).await?;
    copy.close().await;
    Ok(())
}

/// Makes a backup and returns its name.
pub async fn make(db: &SqlitePool, settings: &Settings, now: i64) -> Result<Backup> {
    let folders = &settings.folders;
    let lock = lock_file(&folders.config, LOCK)?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => {
            return Err(refused(
                "A backup is being made already. Wait until it is done.",
            ));
        }
        locked => locked?,
    }
    let is_set_up: bool = sqlx::query_scalar("SELECT setup_done FROM server")
        .fetch_one(db)
        .await?;
    if !is_set_up {
        return Err(refused(
            "This server isn't set up yet, so there is nothing to back up.",
        ));
    }
    let work = folders.config.join(WORK);
    new_folder(&work)?;
    let made = pack(db, settings, now, &work).await;
    let removed = remove_folder(&work);
    let backup = made?;
    removed?;
    drop(lock);
    Ok(backup)
}

async fn pack(db: &SqlitePool, settings: &Settings, now: i64, work: &Path) -> Result<Backup> {
    let database = work.join(DATABASE);
    copy_database(db, &database).await?;
    hold(&settings.folders.config, "hold-backup").await;
    let copy = db::open_copy(&database).await?;
    let mut manifest = Manifest::of(&mut *copy.acquire().await?, now).await?;
    copy.close().await;
    manifest.had_dns_token = https::has_token(&settings.folders.config);
    manifest.had_tmdb_key = tmdb::has_key(&settings.folders.config);
    let texts = [
        serde_json::to_string(&manifest)?,
        serde_json::to_string(&edit_settings::moving(&settings.source)?)?,
    ];
    let folder = settings.folders.backups();
    let write = move || {
        let new = folder.join(new_name(&manifest.server));
        let write = || {
            let mut zip = ZipWriter::new(new_file(&new)?);
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o600);
            for ((name, _), text) in FILES.iter().zip(&texts) {
                zip.start_file(*name, options)?;
                zip.write_all(text.as_bytes())?;
            }
            let mut from = File::open(&database)?;
            let is_large = from.metadata()?.len() >= u64::from(u32::MAX);
            zip.start_file(DATABASE, options.large_file(is_large))?;
            io::copy(&mut from, &mut zip)?;
            zip.finish()?.sync_all()?;
            step("packed");
            let path = free_name(&folder, now);
            fs::rename(&new, &path)?;
            File::open(&folder)?.sync_all()?;
            Backup::read(&path, &manifest.server)
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(&new);
        })
    };
    spawn_blocking(write)
        .await?
        .context("can't write to the backups folder")
}

/// `rustfin-2026-01-31-235959.zip`, in UTC.
fn free_name(folder: &Path, now: i64) -> PathBuf {
    let time = clock::show(now).replace(' ', "-").replace(':', "");
    let name = |more: String| folder.join(format!("rustfin-{time}{more}.zip"));
    let again = (2..).map(|n| name(format!("-{n}")));
    let mut names = std::iter::once(name(String::new())).chain(again);
    names
        .find(|path| !path.exists())
        .expect("there is always a next number")
}

/// One file out of an archive, checked for its name and its size as it really is.
fn unpack_file(from: &mut impl Read, name: &str, most: u64, to: &mut impl Write) -> Result<()> {
    let entry = read_zipfile_from_stream(from).context("it is not a backup, or it is cut off")?;
    let entry = entry.with_context(|| format!("it has no {name}"))?;
    ensure!(
        entry.name()? == name,
        "it has another file where {name} belongs"
    );
    let copied = io::copy(&mut entry.take(most + 1), to).context("it is damaged or cut off")?;
    ensure!(copied <= most, "its {name} is too large");
    Ok(())
}

/// Reads the archive from front to back, so nothing it says about itself is believed: not its list of
/// files at the end, not their sizes, and no path in it is ever used as one.
pub fn unpack(archive: impl Read, to: &Path) -> Result<Manifest> {
    let mut from = BufReader::new(archive);
    for (name, most) in FILES {
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(to.join(name))?;
        unpack_file(&mut from, name, most, &mut file)?;
        file.sync_all()?;
    }
    let more = read_zipfile_from_stream(&mut from).context("it is damaged or cut off")?;
    ensure!(
        more.is_none(),
        "it has a file that doesn't belong in a backup"
    );
    let manifest: Manifest = read_json(&to.join(MANIFEST))?;
    manifest.check()?;
    Ok(manifest)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// Checks a database that anyone may have made, before anything in it can run: it must have exactly
/// the structure that our own migrations make. Then brings it up to date.
pub async fn check_database(copy: &SqlitePool, manifest: &Manifest) -> Result<()> {
    let structure = "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY 1, 2, 3";
    type Structure = Vec<(String, String, String, Option<String>)>;
    let ours = db::empty_with(&manifest.migrations).await?;
    let expected: Structure = sqlx::query_as(structure).fetch_all(&ours).await?;
    let found: Structure = sqlx::query_as(structure).fetch_all(copy).await?;
    ensure!(
        found == expected,
        "its database is not built like one of ours"
    );

    // Also finds values that the tables' own rules refuse.
    let problem: String = sqlx::query_scalar("PRAGMA integrity_check(1)")
        .fetch_one(copy)
        .await?;
    ensure!(problem == "ok", "its database is damaged: {problem}");
    // Only the first: there can be millions.
    let orphan = sqlx::query("PRAGMA foreign_key_check").fetch_optional(copy);
    ensure!(
        orphan.await?.is_none(),
        "something in its database belongs to nothing there, or to another library"
    );

    // Also refuses a database whose list of changes isn't ours.
    db::update_copy(copy).await?;
    let server: Vec<(String, i64)> = sqlx::query_as("SELECT id, access_change FROM server")
        .fetch_all(copy)
        .await?;
    let same = [(manifest.server.clone(), manifest.change)];
    ensure!(server == same, "its database is of another backup");
    // SQLite takes any bytes as text, and then nobody with this name or library can be read.
    let texts = "SELECT id, name, password_hash, pin_hash FROM accounts
         UNION ALL SELECT id, name, NULL, NULL FROM libraries";
    type Texts = (String, String, Option<String>, Option<String>);
    let mut texts = sqlx::query_as::<_, Texts>(texts).fetch(copy);
    while let Some((id, _, password, pin)) = texts.try_next().await? {
        let can_be = |hash: &String| passwords::can_check(hash);
        ensure!(
            db::is_id(&id) && password.iter().chain(&pin).all(can_be),
            "someone in it has an ID, a password or a PIN that isn't one"
        );
    }
    drop(texts);
    // One of these would make every list with it fail.
    let texts = "SELECT concat_ws(' ', id, name, sort_name, search_name, description, key, poster, backdrop, still) FROM titles
         UNION ALL SELECT concat_ws(' ', id, folder, path, fingerprint, container, tracks, broken, keyframes) FROM files
         UNION ALL SELECT path FROM library_folders";
    let mut texts = sqlx::query_scalar::<_, String>(texts).fetch(copy);
    while texts.try_next().await?.is_some() {}
    drop(texts);
    let admins: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE role = 'admin'")
        .fetch_one(copy)
        .await?;
    if admins == 0 {
        return Err(refused(
            "There is no admin in this backup, so nobody could run the server.",
        ));
    }
    Ok(())
}

/// A backup, or the data that the last restore replaced. Times are milliseconds since 1970.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Backup {
    /// The name of its file in the backups folder. `replaced` is the data that the last restore
    /// replaced: restoring it undoes that. It is kept until the next restore.
    pub name: String,
    /// In bytes.
    pub size: u64,
    /// For `replaced`: when it was replaced. None: the file can't be read as a backup.
    pub made_at: Option<i64>,
    /// The version of Rustfin that made it. None: the file can't be read as a backup.
    pub version: Option<String>,
    /// Another server's backup can be restored here too. This server then takes its place.
    pub is_of_this_server: bool,
}

impl Backup {
    fn read(path: &Path, server: &str) -> Result<Self> {
        let manifest = || {
            let mut text = Vec::new();
            let (name, most) = FILES[0];
            unpack_file(
                &mut BufReader::new(open_plain(path)?),
                name,
                most,
                &mut text,
            )?;
            anyhow::Ok(serde_json::from_slice(&text)?)
        };
        let manifest: Option<Manifest> = manifest().ok();
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            size: fs::metadata(path)?.len(),
            made_at: manifest.as_ref().map(|m| m.made_at),
            is_of_this_server: manifest.as_ref().is_some_and(|m| m.server == server),
            version: manifest.map(|m| m.version),
        })
    }
}

/// Whether a backup can have this name. A line break or an escape code could make up lines in a list.
fn is_name(name: &str) -> bool {
    let is_plain = |c: char| c != '/' && !c.is_control();
    name.ends_with(".zip") && !name.starts_with('.') && name.chars().all(is_plain)
}

/// The path of a backup by its name, which can come from anyone.
pub fn find(folders: &Folders, name: &str) -> Result<PathBuf> {
    let path = folders.backups().join(name);
    if !is_name(name) || !path.is_file() {
        return Err(refused("There is no such backup in the backups folder."));
    }
    Ok(path)
}

/// The newest first, with the replaced data at the end.
pub async fn list(folders: &Folders, server: String) -> Result<Vec<Backup>> {
    let (folder, replaced) = (folders.backups(), folders.config.join(REPLACED));
    let read = move || {
        let mut backups = Vec::new();
        for file in fs::read_dir(&folder)? {
            let path = file?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if is_name(&name) && path.is_file() {
                backups.push(Backup::read(&path, &server)?);
            }
        }
        backups.sort_by(|a, b| (b.made_at, &b.name).cmp(&(a.made_at, &a.name)));
        if let Ok(manifest) = read_json::<Manifest>(&replaced.join(MANIFEST)) {
            backups.push(Backup {
                name: REPLACED.to_owned(),
                size: fs::metadata(replaced.join(DATABASE))?.len(),
                made_at: Some(manifest.made_at),
                is_of_this_server: manifest.server == server,
                version: Some(manifest.version),
            });
        }
        anyhow::Ok(backups)
    };
    spawn_blocking(read)
        .await?
        .context("can't read the backups folder")
}

pub fn remove(folders: &Folders, name: &str) -> Result<()> {
    if name == REPLACED {
        return Err(refused(
            "The replaced data is kept until the next restore, so that a wrong one can be undone.",
        ));
    }
    fs::remove_file(find(folders, name)?).context("can't remove the backup")
}

pub async fn server_id(db: &SqlitePool) -> sqlx::Result<String> {
    sqlx::query_scalar("SELECT id FROM server")
        .fetch_one(db)
        .await
}

/// For a command, which nobody signed in for.
pub async fn note(db: &SqlitePool, what: What, name: &str) -> sqlx::Result<()> {
    let entry = Entry {
        at: clock::now(),
        what,
        about: ("", name),
        by: None,
        address: None,
    };
    entry.add(&mut *db.acquire().await?).await
}

/// `rustfin backup`, with nothing after it.
#[tokio::main(flavor = "current_thread")]
pub async fn make_one(settings: Settings) -> Result<()> {
    let db = db::open_existing(&settings.folders.config).await?;
    let made = make(&db, &settings, clock::now()).await?;
    note(&db, What::BackupMade, &made.name).await?;
    db.close().await;
    let path = settings.folders.backups().join(made.name);
    println!("The backup is {}", path.display());
    Ok(())
}

/// `rustfin backup list`.
#[tokio::main(flavor = "current_thread")]
pub async fn print_list(settings: Settings) -> Result<()> {
    let db = db::open_existing(&settings.folders.config).await?;
    let backups = list(&settings.folders, server_id(&db).await?).await?;
    db.close().await;
    if backups.is_empty() {
        println!(
            "There are no backups in {}",
            settings.folders.backups().display()
        );
    }
    for backup in backups {
        let more = match (backup.made_at, backup.is_of_this_server) {
            (None, _) => "not a backup, or damaged".to_owned(),
            (Some(at), true) => format!("{} UTC", clock::show(at)),
            (Some(at), false) => format!("{} UTC, of another server", clock::show(at)),
        };
        println!("{}  {more}", backup.name);
    }
    Ok(())
}

/// `rustfin backup remove`.
#[tokio::main(flavor = "current_thread")]
pub async fn remove_one(settings: Settings, name: String) -> Result<()> {
    let db = db::open_existing(&settings.folders.config).await?;
    remove(&settings.folders, &name)?;
    note(&db, What::BackupRemoved, &name).await?;
    db.close().await;
    println!("Removed {name}");
    Ok(())
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_backups, add))
        .routes(routes!(remove_backup))
}

pub const CANT_READ: &str = "The server can't read its backups folder. Its log says why.";

/// The backups in the backups folder, the newest first, and the data that the last restore replaced.
/// For admins, after their own password.
#[utoipa::path(
    get,
    path = "/backups",
    operation_id = "listBackups",
    responses(
        (status = 200, description = "The backups", body = Vec<Backup>),
        (status = 409, description = "The backups folder can't be read", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn list_backups(
    _by: ConfirmedAdmin,
    State(app): State<App>,
) -> Result<Json<Vec<Backup>>, Failure> {
    let server = server_id(&app.db).await?;
    let backups = list(&app.restores.settings.folders, server).await;
    Ok(Json(backups.map_err(|error| failed(error, CANT_READ))?))
}

/// Make a backup: the accounts and all else in the database, and the settings that aren't about this
/// machine. Never sign-ins, links, or keys and certificates. For admins, after their own password.
///
/// It answers when the backup is done. With a very large database that can take longer than a request
/// may (`service_unavailable`): the backup is made all the same, and then it is in the list. A server that
/// is told to stop also finishes it first, unless it is killed meanwhile: Docker does that after 10 seconds.
#[utoipa::path(
    post,
    path = "/backups",
    operation_id = "addBackup",
    responses(
        (status = 201, description = "The new backup", body = Backup),
        (status = 409, description = "One is being made already, or the backups folder can't be written to", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn add(
    by: ConfirmedAdmin,
    State(app): State<App>,
) -> Result<(StatusCode, Json<Backup>), Failure> {
    let making = app.backups.clone().read_owned().await;
    // Its own task, so that it is finished also when nobody waits for it any more.
    let made = tokio::spawn(async move {
        let _making = making;
        let made = make(&app.db, &app.restores.settings, app.clock.now()).await;
        let made = made.map_err(|error| {
            failed(error, "The backup can't be made. Check that the config folder and the backups folder have room. The server's log says more.")
        })?;
        let change = Change::start(&app, &by).await?;
        change.save(What::BackupMade, ("", &made.name)).await?;
        Ok(made)
    });
    let made = made
        .await
        .map_err(|_| Failure::from(ErrorCode::InternalServerError))?;
    made.map(|made| (StatusCode::CREATED, Json(made)))
}

/// Remove a backup for good. For admins, after their own password.
#[utoipa::path(
    delete,
    path = "/backups/{name}",
    operation_id = "removeBackup",
    params(("name" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "No such backup", body = ApiError),
        (status = 409, description = "It is the replaced data, or the backups folder can't be written to", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_backup(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(name): Id,
) -> Result<StatusCode, Failure> {
    let folders = &app.restores.settings.folders;
    let change = Change::start(&app, &by).await?;
    if name != REPLACED && find(folders, &name).is_err() {
        return Err(no_backup());
    }
    remove(folders, &name).map_err(|error| {
        failed(
            error,
            "The backup can't be removed. The server's log says why.",
        )
    })?;
    change.save(What::BackupRemoved, ("", &name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn no_backup() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such backup.")
}

/// The settings a backup holds, by their names.
pub type MovingSettings = serde_json::Map<String, Value>;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testing::{TestServer, choice};

    /// Whoever adds a table has to decide, and forgetting it here leaves it out of backups.
    #[tokio::test]
    async fn every_table_is_in_a_backup_or_never_in_one() {
        let server = TestServer::new().await;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        let mut listed = TABLES.map(|(name, _)| name);
        listed.sort_unstable();
        assert_eq!(tables, listed, "say in TABLES whether a backup holds it");
    }

    /// Unpacks a backup into a folder of its own.
    fn unpacked(server: &TestServer, name: &str) -> (tempfile::TempDir, Result<Manifest>) {
        let folder = tempfile::tempdir().unwrap();
        let archive = open_plain(&server.backups().join(name)).unwrap();
        let manifest = unpack(archive, folder.path());
        (folder, manifest)
    }

    #[tokio::test]
    async fn sign_ins_and_links_leave_no_trace_in_a_backup() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add_household(&admin, "home").await;
        server.tv("home").await;
        let films = server.add_library(&admin, "Films").await;
        let invite = json!({"libraries": [films]});
        let answer = server.ask(&admin, "POST /v1/invites", invite).await;
        assert_eq!(answer.status, 201);
        // Something about this machine: a visit from outside.
        let visit = server.ask_from([203, 0, 113, 5], "GET /v1/server", Value::Null, &[]);
        assert_eq!(visit.await.status, 200);
        let is_saved = "SELECT count(*) FROM self_check";
        while sqlx::query_scalar::<_, i64>(is_saved)
            .fetch_one(&server.app.db)
            .await
            .unwrap()
            == 0
        {}
        db::upkeep(server.app.db.clone()).await.unwrap();
        let hashes: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT token_hash FROM sessions UNION ALL SELECT token_hash FROM links",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        assert_eq!(hashes.len(), 3);
        let live = fs::read(server.config().join(DATABASE)).unwrap();
        let has = |data: &[u8], hash: &[u8]| data.windows(hash.len()).any(|part| part == hash);
        assert!(
            hashes.iter().all(|hash| has(&live, hash)),
            "the search works"
        );

        let name = server.back_up().await;
        let (folder, manifest) = unpacked(&server, &name);
        assert_eq!(
            manifest.unwrap().server,
            server_id(&server.app.db).await.unwrap()
        );
        let copy = folder.path().join(DATABASE);
        let data = fs::read(&copy).unwrap();
        assert!(!hashes.iter().any(|hash| has(&data, hash)));
        let copy = db::open_copy(&copy).await.unwrap();
        for (table, is_in) in TABLES {
            let count = format!("SELECT count(*) FROM {table}");
            let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count));
            let count = count.fetch_one(&copy).await.unwrap();
            // What is about this machine by name too, because the list itself could be wrong.
            let is_in = is_in && table != "self_check";
            assert!(is_in || count == 0, "{table}");
        }
        assert!(!server.config().join(WORK).exists());
    }

    /// Writes an archive with these files, in this order.
    fn archive(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    /// Asks for a restore as an admin, and returns the status and the message. It has to leave nothing.
    async fn try_restore(server: &TestServer, name: &str) -> (u16, String) {
        let admin = server.admin().await;
        let answer = server.ask(&admin, "POST /v1/restore", choice(name)).await;
        if answer.status == 200 {
            let cancelled = server
                .ask(&admin, "DELETE /v1/restore", serde_json::Value::Null)
                .await;
            assert_eq!(cancelled.status, 204);
        }
        assert!(!server.config().join("restore").exists(), "{name}");
        let message = answer.body["message"].as_str().unwrap_or_default();
        (answer.status, message.to_owned())
    }

    #[tokio::test]
    async fn a_hostile_archive_does_no_harm() {
        let server = TestServer::new().await;
        let good = server.back_up().await;
        let (folder, _) = unpacked(&server, &good);
        let part = |name: &str| fs::read(folder.path().join(name)).unwrap();
        let (manifest, settings, database) = (part(MANIFEST), part(SETTINGS), part(DATABASE));
        let whole = [
            (MANIFEST, &*manifest),
            (SETTINGS, &*settings),
            (DATABASE, &*database),
        ];
        let at = |name: &str| server.backups().join(name);
        archive(&at("same.zip"), &whole);
        assert_eq!(try_restore(&server, "same.zip").await.0, 200);

        let before: Vec<_> = fs::read_dir(server.config())
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        // Right in all but their size.
        let endless = |data: &[u8]| [data, &vec![b' '; 2 * 1024 * 1024]].concat();
        let with = |index: usize, file: (&'static str, &[u8])| {
            let mut files = whole
                .map(|(name, data)| (name.to_owned(), data.to_vec()))
                .to_vec();
            files[index] = (file.0.to_owned(), file.1.to_vec());
            files
        };
        let mut more = with(0, whole[0]);
        more.push(("../../evil".to_owned(), b"evil".to_vec()));
        let many = (0..5000)
            .map(|n| (n.to_string(), manifest.clone()))
            .collect();
        let machine = br#"{"http.home_networks": ["0.0.0.0/0"]}"#;
        for (what, files) in [
            ("climbs out", with(2, ("../rustfin.db", &database))),
            ("full path", with(2, ("/tmp/rustfin.db", &database))),
            ("one more", more),
            ("many", many),
            ("large manifest", with(0, (MANIFEST, &endless(&manifest)))),
            ("large settings", with(1, (SETTINGS, &endless(&settings)))),
            ("no JSON", with(1, (SETTINGS, b"{"))),
            ("a setting of the machine", with(1, (SETTINGS, machine))),
            ("no database", with(2, (DATABASE, b"hello"))),
            ("empty", Vec::new()),
        ] {
            let files: Vec<_> = files
                .iter()
                .map(|(name, data)| (&**name, &**data))
                .collect();
            archive(&at("bad.zip"), &files);
            let (status, message) = try_restore(&server, "bad.zip").await;
            assert_eq!(status, 409, "{what}");
            assert!(message.contains("can't be restored"), "{what}: {message}");
        }
        // Cut off anywhere, or with one wrong byte in the data.
        let bytes = fs::read(at(&good)).unwrap();
        for length in [0, 3, 100, bytes.len() / 2, bytes.len() * 9 / 10] {
            fs::write(at("bad.zip"), &bytes[..length]).unwrap();
            assert_eq!(try_restore(&server, "bad.zip").await.0, 409, "{length}");
        }
        let mut wrong = bytes.clone();
        wrong[bytes.len() / 2] ^= 0xff;
        fs::write(at("bad.zip"), wrong).unwrap();
        assert_eq!(try_restore(&server, "bad.zip").await.0, 409);

        let after: Vec<_> = fs::read_dir(server.config())
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        assert_eq!(before.len(), after.len(), "{after:?}");
        // The list shows it, and doesn't fall over it.
        let admin = server.admin().await;
        let list = server
            .ask(&admin, "GET /v1/backups", serde_json::Value::Null)
            .await
            .body;
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 3);
        let bad = list
            .iter()
            .find(|backup| backup["name"] == "bad.zip")
            .unwrap();
        assert_eq!(
            bad["is_of_this_server"], true,
            "its first file is still good"
        );
    }

    /// Changes the database and the manifest of a backup, and tries to restore it.
    async fn with(
        server: &TestServer,
        good: &str,
        change: &str,
        lie: impl Fn(&mut Manifest),
    ) -> (u16, String) {
        let (folder, manifest) = unpacked(server, good);
        let mut manifest = manifest.unwrap();
        let path = folder.path().join(DATABASE);
        let db = db::open_copy(&path).await.unwrap();
        // The triggers count some of these changes. That alone would get the backup refused.
        let same_number = format!(
            "{change}; UPDATE server SET access_change = {}",
            manifest.change
        );
        let change = match change {
            "" => String::new(),
            _ if change.contains("access_change") => change.to_owned(),
            _ => same_number,
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(change))
            .execute(&db)
            .await
            .unwrap();
        db.close().await;
        lie(&mut manifest);
        let part = |name: &str| fs::read(folder.path().join(name)).unwrap();
        let (settings, database) = (part(SETTINGS), part(DATABASE));
        let text = serde_json::to_vec(&manifest).unwrap();
        let files = [
            (MANIFEST, &*text),
            (SETTINGS, &*settings),
            (DATABASE, &*database),
        ];
        archive(&server.backups().join("changed.zip"), &files);
        try_restore(server, "changed.zip").await
    }

    #[tokio::test]
    async fn a_database_that_is_not_built_like_ours_is_refused() {
        let server = TestServer::new().await;
        // It adds tables of SQLite's own, which must not come along.
        db::upkeep(server.app.db.clone()).await.unwrap();
        let good = server.back_up().await;
        assert_eq!(with(&server, &good, "", |_| {}).await.0, 200);
        let same = "UPDATE accounts SET name = name";
        assert_eq!(with(&server, &good, same, |_| {}).await.0, 200);
        for changes in [
            "CREATE TRIGGER t AFTER INSERT ON sessions BEGIN UPDATE accounts SET role = 'admin'; END",
            "CREATE VIEW v AS SELECT * FROM accounts",
            "CREATE TABLE more (x)",
            "CREATE INDEX i ON accounts (name)",
            "DROP TRIGGER off_signs_out",
            "DROP TRIGGER access_dated; CREATE TRIGGER access_dated AFTER UPDATE OF access_change ON server BEGIN SELECT 1; END",
            "PRAGMA writable_schema = ON; UPDATE sqlite_schema SET sql = replace(sql, '18', '99') WHERE name = 'accounts'",
            "DELETE FROM _sqlx_migrations WHERE version = 1",
            // A rule that the next update would break.
            "PRAGMA writable_schema = ON; UPDATE sqlite_schema SET sql = replace(sql, 'version BIGINT', 'version BIGINT CHECK (version < 99)') WHERE name = '_sqlx_migrations'",
            "UPDATE accounts SET name = CAST(x'ff41' AS TEXT)",
            "INSERT INTO libraries (id, name) VALUES (CAST(x'ff41' AS TEXT), 'Films')",
            "INSERT INTO libraries (id, name) VALUES ('films', 'Films')",
            // Films, in a library that is right.
            "INSERT INTO libraries (id, name) VALUES ('0123456789abcdef0123456789abcdef', 'Films');
             INSERT INTO library_folders (library_id, path, confirmed) SELECT id, CAST(x'ff41' AS TEXT), 1 FROM libraries",
            "INSERT INTO libraries (id, name) VALUES ('0123456789abcdef0123456789abcdef', 'Films');
             INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
             SELECT 'film', id, CAST(x'ff41' AS TEXT), '', '', '', 0 FROM libraries",
            "UPDATE accounts SET password_hash = replace(password_hash, 't=2', 't=4294967295')",
            "UPDATE _sqlx_migrations SET checksum = x'00' WHERE version = 1",
            // Two indexes in one place: only a look at the pages themselves finds that.
            "PRAGMA writable_schema = ON; UPDATE sqlite_schema SET rootpage =
                 (SELECT rootpage FROM sqlite_schema WHERE name = 'account_libraries_by_library')
             WHERE name = 'api_keys_by_account'",
            "PRAGMA ignore_check_constraints = ON; UPDATE accounts SET rating_cap = 99",
            "PRAGMA foreign_keys = OFF; INSERT INTO api_keys VALUES ('x', 'nobody', 'x', x'00', 0, NULL)",
            // Whoever may see the title in one library would play a file of the other.
            "PRAGMA foreign_keys = OFF;
             INSERT INTO libraries (id, name) VALUES ('0123456789abcdef0123456789abcdef', 'Films'),
                 ('0123456789abcdef0123456789abcde0', 'Others');
             INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
             VALUES ('film', '0123456789abcdef0123456789abcdef', 'film', 'film', 'film', '', 0);
             INSERT INTO files (id, title_id, library_id, folder, path, size, modified_at)
             VALUES ('file', 'film', '0123456789abcdef0123456789abcde0', '/others', '/others/film.mp4', 0, 0)",
            "UPDATE server SET access_change = access_change + 1",
            "DELETE FROM server",
        ] {
            let (status, message) = with(&server, &good, changes, |_| {}).await;
            assert_eq!(status, 409, "{changes}");
            assert!(message.contains("can't be restored"), "{message}");
        }
        let (_, message) = with(&server, &good, "DELETE FROM accounts", |_| {}).await;
        assert!(message.contains("no admin"), "{message}");
        // The same lie in both places. It would become part of a file's name.
        let evil = "UPDATE server SET id = '../../evil'";
        let lie = |manifest: &mut Manifest| manifest.server = "../../evil".to_owned();
        assert_eq!(with(&server, &good, evil, lie).await.0, 409);
        for highest in [i64::MAX, clock::now() + 600_000] {
            let change = format!("UPDATE server SET access_change = {highest}");
            let lie = |manifest: &mut Manifest| manifest.change = highest;
            assert_eq!(with(&server, &good, &change, lie).await.0, 409);
        }
    }

    #[tokio::test]
    async fn a_manifest_that_lies_is_refused_and_a_newer_version_is_named() {
        let server = TestServer::new().await;
        let good = server.back_up().await;
        assert_eq!(with(&server, &good, "", |_| {}).await.0, 200);
        let newer = [
            with(&server, &good, "", |m| m.migrations.push(9999)).await,
            with(&server, &good, "", |m| m.format += 1).await,
        ];
        for (status, message) in newer {
            assert_eq!(status, 409);
            assert!(message.contains("newer Rustfin"), "{message}");
        }
        let lies = [
            with(&server, &good, "", |m| m.server = "../evil".to_owned()).await,
            with(&server, &good, "", |m| m.server = db::random_id()).await,
            with(&server, &good, "", |m| m.change = i64::MAX).await,
            with(&server, &good, "", |m| m.change += 1).await,
            with(&server, &good, "", |m| m.migrations.truncate(3)).await,
        ];
        for (status, message) in lies {
            assert_eq!(status, 409, "{message}");
            assert!(message.contains("can't be restored"), "{message}");
        }
    }

    /// The first version that could have made one: before this piece and the households.
    #[tokio::test]
    async fn a_backup_from_an_older_version_is_brought_up_to_date() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(DATABASE);
        let versions = vec![1, 2, 3, 4, 5];
        fs::write(&path, "").unwrap();
        let old = db::open_copy(&path).await.unwrap();
        db::change_structure(&old, &versions).await.unwrap();
        let id = server_id(&server.app.db).await.unwrap();
        let hash: (String, String) =
            sqlx::query_as("SELECT password_hash, password_stamp FROM accounts")
                .fetch_one(&server.app.db)
                .await
                .unwrap();
        let alex = server
            .ask(&admin, "GET /v1/me", serde_json::Value::Null)
            .await
            .body["account"]["id"]
            .clone();
        sqlx::query("INSERT INTO server (only_row, id) VALUES (1, ?)")
            .bind(&id)
            .execute(&old)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO accounts VALUES (?, 'alex', 'alex', 'admin', NULL, ?, ?, 'admin')",
        )
        .bind(alex.as_str())
        .bind(hash.0)
        .bind(hash.1)
        .execute(&old)
        .await
        .unwrap();
        // A sign-in too: whoever made the file, none comes back.
        sqlx::query("INSERT INTO sessions VALUES ('s', ?, x'00', 'x', 'x', 0, 0, 0)")
            .bind(alex.as_str())
            .execute(&old)
            .await
            .unwrap();
        old.close().await;
        let manifest = Manifest {
            format: FORMAT,
            server: id,
            version: "0.0.0".to_owned(),
            migrations: versions,
            change: 1,
            changed_at: 0,
            made_at: 0,
            had_dns_token: false,
            had_tmdb_key: false,
        };
        let manifest = serde_json::to_vec(&manifest).unwrap();
        let database = fs::read(&path).unwrap();
        archive(
            &server.backups().join("old.zip"),
            &[
                (MANIFEST, &manifest),
                (SETTINGS, b"{}"),
                (DATABASE, &database),
            ],
        );
        let plan = server
            .ask(&admin, "POST /v1/restore", choice("old.zip"))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let answer = json!({"id": plan.body["plan"]["id"]});
        assert_eq!(
            server
                .ask(&admin, "POST /v1/restore/start", answer)
                .await
                .status,
            200
        );
        server.start_again().await;
        let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(sessions, 0);
        let admin = server.admin().await;
        server.add_household(&admin, "home").await;
    }

    #[tokio::test]
    async fn backups_are_listed_and_removed_by_their_names_only() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let ask = async |what: String| server.ask(&admin, &what, serde_json::Value::Null).await;
        let first = ask("POST /v1/backups".into()).await;
        assert_eq!(
            (first.status, &first.body["is_of_this_server"]),
            (201, &json!(true))
        );
        let second = ask("POST /v1/backups".into()).await;
        assert_ne!(
            first.body["name"], second.body["name"],
            "also within the same second"
        );
        fs::write(server.backups().join("notes.txt"), "mine").unwrap();
        fs::write(server.config().join("outside.zip"), "mine").unwrap();
        fs::write(server.backups().join(".hidden.zip"), "mine").unwrap();
        // It would make up a line of `rustfin backup list`.
        fs::write(server.backups().join("a\nb.zip"), "mine").unwrap();
        assert_eq!(
            ask("GET /v1/backups".into())
                .await
                .body
                .as_array()
                .unwrap()
                .len(),
            2
        );
        for (name, status) in [
            ("notes.txt", 404),
            (".hidden.zip", 404),
            ("a%0Ab.zip", 404),
            ("..%2Foutside.zip", 404),
            ("nothing.zip", 404),
            ("replaced", 409),
        ] {
            assert_eq!(
                ask(format!("DELETE /v1/backups/{name}")).await.status,
                status,
                "{name}"
            );
        }
        assert!(server.config().join("outside.zip").exists());
        let kept = ask("DELETE /v1/backups/replaced".into()).await;
        assert!(
            kept.body["message"]
                .as_str()
                .unwrap()
                .contains("until the next restore")
        );
        let name = first.body["name"].as_str().unwrap();
        assert_eq!(ask(format!("DELETE /v1/backups/{name}")).await.status, 204);
        let left = ask("GET /v1/backups".into()).await.body;
        assert_eq!(left, json!([second.body]));

        // Only one at a time.
        let lock = lock_file(server.config(), LOCK).unwrap();
        lock.lock().unwrap();
        assert_eq!(ask("POST /v1/backups".into()).await.status, 409);
        drop(lock);
        let new = TestServer::not_set_up(&Default::default()).await;
        let made = make(&new.app.db, &new.app.restores.settings, 0).await;
        assert!(made.unwrap_err().to_string().contains("isn't set up"));
    }

    /// Someone else may write in the backups folder. Nothing there leads the server to another file, holds it
    /// up, or gives a file other rights.
    #[tokio::test]
    async fn links_pipes_and_loose_files_in_the_backups_folder_do_no_harm() {
        let server = TestServer::new().await;
        let (db, record) = (&server.app.db, &server.app.record);
        let id = server_id(db).await.unwrap();
        let folder = server.backups();
        let victim = server.config().join("victim");
        let copy = format!("access-record-{id}.json");
        let names = [
            copy.clone(),
            format!(".{copy}.new"),
            format!(".rustfin-{id}.new"),
        ];
        for put in ["link", "pipe", "loose"] {
            fs::write(&victim, "mine").unwrap();
            for path in names.iter().map(|name| folder.join(name)) {
                remove_file(&path).unwrap();
                match put {
                    "link" => std::os::unix::fs::symlink(&victim, &path).unwrap(),
                    "pipe" => {
                        let made = std::process::Command::new("mkfifo").arg(&path).status();
                        assert!(made.unwrap().success());
                    }
                    _ => {
                        fs::write(&path, "").unwrap();
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
                    }
                }
            }
            let work = async {
                record.copy(db).await.unwrap();
                server.back_up().await
            };
            let made = tokio::time::timeout(std::time::Duration::from_secs(20), work).await;
            let made = made.expect("it waits for someone at the other end");
            assert_eq!(fs::read_to_string(&victim).unwrap(), "mine", "{put}");
            for name in [&copy, &made] {
                let is = fs::symlink_metadata(folder.join(name)).unwrap();
                assert!(is.is_file(), "{put}: {name}");
                assert_eq!(is.permissions().mode() & 0o777, 0o600, "{put}: {name}");
            }
            assert!(record.copy_of(&id).is_some());
        }
        let (long, short) = (anyhow!("x".repeat(1 << 20)), refused("Wait."));
        assert!(in_short(long).to_string().len() < 5000);
        assert!(in_short(short).is::<Refused>(), "it is for a person");
    }
}
