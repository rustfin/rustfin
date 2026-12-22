//! Backups: what goes in, making, listing and removing them, and opening one that anyone may have made.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, BufReader, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, http::StatusCode};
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
    clock, db, edit_settings,
    record::{check_change, lock_file},
    restore::REPLACED,
    sessions::ConfirmedAdmin,
    settings::{Folders, Settings},
};

/// Every table, and whether a backup holds it. One that isn't listed never gets in, and a test fails
/// until it is: sign-ins, passes, links and keys to other services never belong in a backup.
pub const TABLES: [(&str, bool); 14] = [
    ("_sqlx_migrations", true),
    ("access_record", true),
    ("account_libraries", true),
    ("account_off", true),
    ("account_settings", true),
    ("accounts", true),
    ("activity", true),
    ("api_keys", true),
    ("jobs", true),
    ("libraries", true),
    ("link_libraries", false),
    ("links", false),
    ("server", true),
    ("sessions", false),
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
        check_change(self.change)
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

/// As an answer of `/v1`. What went wrong is in the log.
pub fn failed(error: anyhow::Error, otherwise: &'static str) -> Failure {
    if let Some(Refused(message)) = error.downcast_ref() {
        return Failure::from(ErrorCode::Conflict).message(message);
    }
    tracing::error!(error = format!("{error:#}"), "a backup or restore failed");
    Failure::from(ErrorCode::Conflict).message(otherwise)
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

/// Takes a table's rows away when they never go in a backup. Returns nothing: the names are ours.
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
    let copy = db::open_copy(&database).await?;
    let manifest = Manifest::of(&mut *copy.acquire().await?, now).await?;
    copy.close().await;
    let texts = [
        serde_json::to_string(&manifest)?,
        serde_json::to_string(&edit_settings::moving(&settings.source)?)?,
    ];
    let folder = settings.folders.backups();
    let write = move || {
        // The server's ID, because another server can use the same folder.
        let new = folder.join(format!(".rustfin-{}.new", manifest.server));
        let write = || {
            let mut options = OpenOptions::new();
            let options = options.write(true).create(true).truncate(true).mode(0o600);
            let mut zip = ZipWriter::new(options.open(&new)?);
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
pub fn unpack(archive: &Path, to: &Path) -> Result<Manifest> {
    let mut from = BufReader::new(open(archive)?);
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

fn open(archive: &Path) -> Result<File> {
    // Looked at before it is opened: a pipe would wait for ever.
    ensure!(fs::metadata(archive)?.is_file(), "it is not a file");
    Ok(File::open(archive)?)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// Checks a database that anyone may have made, before anything in it can run: it must have exactly
/// the structure that our own migrations make. Then brings it up to date.
pub async fn check_database(copy: &SqlitePool, manifest: &Manifest) -> Result<()> {
    let structure = "SELECT type, name, tbl_name, iif(name = '_sqlx_migrations', NULL, sql)
         FROM sqlite_schema ORDER BY 1, 2, 3";
    type Structure = Vec<(String, String, String, Option<String>)>;
    let ours = db::empty_with(&manifest.migrations).await?;
    let expected: Structure = sqlx::query_as(structure).fetch_all(&ours).await?;
    let found: Structure = sqlx::query_as(structure).fetch_all(copy).await?;
    ensure!(
        found == expected,
        "its database is not built like one of ours"
    );

    let applied = "SELECT version, checksum, success FROM _sqlx_migrations ORDER BY version";
    type Applied = Vec<(i64, Vec<u8>, bool)>;
    let expected: Applied = sqlx::query_as(applied).fetch_all(&ours).await?;
    let found: Applied = sqlx::query_as(applied).fetch_all(copy).await?;
    ensure!(
        found == expected,
        "its database has another history than ours"
    );

    // Also finds values that the tables' own rules refuse.
    let problem: String = sqlx::query_scalar("PRAGMA integrity_check(1)")
        .fetch_one(copy)
        .await?;
    ensure!(problem == "ok", "its database is damaged: {problem}");
    let orphans = sqlx::query("PRAGMA foreign_key_check").fetch_all(copy);
    ensure!(
        orphans.await?.is_empty(),
        "its database is missing something"
    );

    db::update_copy(copy).await?;
    let server: Vec<(String, i64)> = sqlx::query_as("SELECT id, access_change FROM server")
        .fetch_all(copy)
        .await?;
    let same = [(manifest.server.clone(), manifest.change)];
    ensure!(server == same, "its database is of another backup");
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
            unpack_file(&mut BufReader::new(open(path)?), name, most, &mut text)?;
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

/// The path of a backup by its name, which can come from anyone.
pub fn find(folders: &Folders, name: &str) -> Result<PathBuf> {
    let is_plain = name.ends_with(".zip") && !name.starts_with('.') && !name.contains(['/', '\0']);
    let path = folders.backups().join(name);
    if !is_plain || !path.is_file() {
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
            if name.ends_with(".zip") && !name.starts_with('.') && path.is_file() {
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
async fn note(db: &SqlitePool, what: What, name: &str) -> sqlx::Result<()> {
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
/// may (`service_unavailable`): the backup is made all the same, and then it is in the list.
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
    // Its own task, so that it is finished also when nobody waits for it any more.
    let made = tokio::spawn(async move {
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
