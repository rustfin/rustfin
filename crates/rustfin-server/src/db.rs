//! The database: opening it, bringing it up to date, and its daily upkeep.

use std::{
    fs::{self, File, OpenOptions},
    ops::Deref,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use data_encoding::HEXLOWER;
use sqlx::{
    Sqlite, SqlitePool, Transaction,
    migrate::{MigrateError, Migrator},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

use crate::{clock, links, playback, record::lock_file, restore, self_check::Warning, sessions};

const FILE: &str = "rustfin.db";
/// Locked by commands while they use the database, and by a restore while it swaps it.
pub const IN_USE: &str = ".database.lock";

const SQLITE_BUSY: u32 = 5;
const SQLITE_CORRUPT: u32 = 11;
const SQLITE_NOTADB: u32 = 26;

static MIGRATIONS: Migrator = sqlx::migrate!();

/// Opens the server's database in the config folder, creating it on the first start.
pub async fn open(folder: &Path) -> Result<SqlitePool> {
    // Here, because what comes next can fail for this very reason.
    if let Some(warning @ Warning::DataOnNetworkShare) = warning_about(folder) {
        tracing::warn!("{}", warning.message());
    }

    let path = folder.join(FILE);
    // Created here because SQLite would let everyone read it. Its side files copy these rights.
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| cant_open(&path))?;
    // A command can hold it for longer than SQLite waits, on a slow disk.
    let mut more_tries = 10;
    let db = loop {
        match connect(&path).await {
            Err(error) if more_tries > 0 && has_code(&error, &[SQLITE_BUSY]) => more_tries -= 1,
            opened => break opened?,
        }
    };

    match MIGRATIONS.run(&db).await {
        Err(MigrateError::VersionMissing(version)) => bail!(
            "the database {} was made by a newer Rustfin (database version {version}, this program knows up to {}). Start that newer version instead.",
            path.display(),
            newest_version(),
        ),
        result => {
            result.with_context(|| format!("can't update the database {}", path.display()))?
        }
    }

    // Does nothing after the first start: the server keeps its ID.
    sqlx::query("INSERT INTO server (only_row, id) VALUES (1, ?) ON CONFLICT DO NOTHING")
        .bind(random_id())
        .execute(&db)
        .await
        .context("can't save the server's ID")?;
    Ok(db)
}

/// The database as a command has it open. As long as it is, no restore puts other data in its place. So
/// don't keep it while someone is asked a question, or a server that restores waits for the answer.
#[derive(Debug)]
pub struct Existing {
    db: SqlitePool,
    _in_use: File,
}

impl Deref for Existing {
    type Target = SqlitePool;

    fn deref(&self) -> &SqlitePool {
        &self.db
    }
}

/// Opens the database of a server that is there already, for a command. It creates and changes
/// nothing, also when that server is an older version that is still running.
pub async fn open_existing(folder: &Path) -> Result<Existing> {
    let path = folder.join(FILE);
    let nothing_here = || format!("no server found in {}", folder.display());
    // An error here means it can't be looked at, by the wrong user for example.
    let exists = path.try_exists();
    let exists = exists.with_context(|| format!("can't read {}", folder.display()))?;
    // In the middle of a restore there is none for a moment.
    ensure!(exists || restore::is_decided(folder), nothing_here());
    let in_use = lock_file(folder, IN_USE).and_then(|file| {
        file.lock_shared()?;
        Ok(file)
    });
    let in_use = in_use.with_context(|| format!("can't write to {}", folder.display()))?;
    ensure!(
        path.exists(),
        "a restore was cut off in {}. Start the server, so that it finishes",
        folder.display()
    );
    let db = connect(&path).await?;
    let version: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&db)
        .await
        .with_context(nothing_here)?;
    ensure!(
        version == newest_version(),
        "the server in {} is not the same version as this command. Start this version of the server once, then try again.",
        folder.display()
    );
    Ok(Existing {
        db,
        _in_use: in_use,
    })
}

pub async fn connect(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .journal_mode(SqliteJournalMode::Wal)
        // Not NORMAL: a change that was confirmed, such as removing someone, must survive a power cut.
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));
    let db = SqlitePool::connect_with(options).await;
    db.with_context(|| cant_open(path))
}

/// Opens a copy that nobody else uses: one file, without the side files that a running server needs. It
/// can come from anyone, so nothing in it gets to call a function that isn't harmless.
pub async fn open_copy(path: &Path) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .journal_mode(SqliteJournalMode::Delete)
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(true)
        .pragma("trusted_schema", "OFF")
        .pragma("cell_size_check", "ON");
    let one = SqlitePoolOptions::new().max_connections(1);
    let db = one.connect_with(options).await;
    db.with_context(|| cant_open(path))
}

/// Whether this program has the change to the database's structure with this number.
pub fn knows(version: i64) -> bool {
    MIGRATIONS.version_exists(version)
}

/// An empty database in memory with only these changes to its structure, to compare another one with.
pub async fn empty_with(versions: &[i64]) -> Result<SqlitePool> {
    let one = SqlitePoolOptions::new().max_connections(1);
    let db = one.connect("sqlite::memory:").await?;
    change_structure(&db, versions).await?;
    Ok(db)
}

pub async fn change_structure(db: &SqlitePool, versions: &[i64]) -> Result<()> {
    let wanted = MIGRATIONS.iter().filter(|m| versions.contains(&m.version));
    let wanted = Migrator::with_migrations(wanted.cloned().collect());
    Ok(wanted.run(db).await?)
}

/// Brings a checked copy up to date.
pub async fn update_copy(db: &SqlitePool) -> Result<()> {
    Ok(MIGRATIONS.run(db).await?)
}

/// Whether the file itself is broken, so no version of the program can read it.
pub fn is_damaged(error: &anyhow::Error) -> bool {
    has_code(error, &[SQLITE_CORRUPT, SQLITE_NOTADB])
}

/// Whether others kept the database for longer than we wait. On a slow disk that is no fault.
pub fn is_busy(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::PoolTimedOut) || is_code(error, &[SQLITE_BUSY])
}

fn has_code(error: &anyhow::Error, wanted: &[u32]) -> bool {
    let mut errors = error.chain().filter_map(|error| error.downcast_ref());
    errors.any(|error| is_code(error, wanted))
}

/// Whether SQLite gave one of these codes. The more exact forms have it in their last byte.
fn is_code(error: &sqlx::Error, wanted: &[u32]) -> bool {
    let code = error.as_database_error().and_then(|error| error.code());
    code.and_then(|code| code.parse().ok())
        .is_some_and(|code: u32| wanted.contains(&(code & 0xff)))
}

fn cant_open(path: &Path) -> String {
    format!("can't open the database {}", path.display())
}

fn newest_version() -> i64 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has random numbers");
    bytes
}

/// For anything that needs an ID nobody else has or ever had.
pub fn random_id() -> String {
    HEXLOWER.encode(&random::<16>())
}

/// Whether `text` has the form of `random_id`. For IDs from a file, before they are used in a name.
pub fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Starts a change. It waits for its turn here, so what it reads stays true until it is saved.
pub async fn change(db: &SqlitePool) -> sqlx::Result<Transaction<'static, Sqlite>> {
    db.begin_with("BEGIN IMMEDIATE").await
}

/// Keeps queries fast and the write-ahead log small.
pub async fn upkeep(db: SqlitePool) -> Result<()> {
    sessions::remove_ended(&db, clock::now()).await?;
    links::remove_ended(&db, clock::now()).await?;
    playback::remove_ended(&db, clock::now()).await?;
    // 0x10000 checks every table. Without it, only those this one connection has used are looked at.
    sqlx::query("PRAGMA optimize = 0x10002")
        .execute(&db)
        .await?;
    let busy: i64 = sqlx::query_scalar("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(&db)
        .await?;
    ensure!(busy == 0, "the database was too busy to empty its log");
    Ok(())
}

/// What is wrong with keeping the data in `folder`. None means a local disk, or not known.
pub fn warning_about(folder: &Path) -> Option<Warning> {
    file_system_of(folder).and_then(|kind| warning_for(&kind))
}

fn warning_for(kind: &str) -> Option<Warning> {
    if is_network(kind) {
        Some(Warning::DataOnNetworkShare)
    } else if is_layered(kind) {
        Some(Warning::DataWillBeLost)
    } else {
        None
    }
}

fn file_system_of(folder: &Path) -> Option<String> {
    let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
    file_system(&mounts, &folder.canonicalize().ok()?).map(str::to_owned)
}

/// Finds the type of the mount that holds `folder` in the text of `/proc/self/mountinfo`.
fn file_system<'a>(mounts: &'a str, folder: &Path) -> Option<&'a str> {
    mounts
        .lines()
        .filter_map(|line| {
            let (mount, source) = line.split_once(" - ")?;
            let point = mount.split(' ').nth(4)?.replace("\\040", " ");
            let kind = source.split(' ').next()?;
            folder.starts_with(&point).then_some((point.len(), kind))
        })
        // The last of equals wins, which is right: a later mount covers an earlier one.
        .max_by_key(|(length, _)| *length)
        .map(|(_, kind)| kind)
}

fn is_network(kind: &str) -> bool {
    let kind = kind.strip_prefix("fuse.").unwrap_or(kind);
    [
        "nfs", "cifs", "smb", "ceph", "gluster", "afs", "sshfs", "rclone", "9p",
    ]
    .iter()
    .any(|network| kind.starts_with(network))
}

/// Whether what is on it is gone when the container is replaced, because nothing is attached there.
// ponytail: Docker can also be set to keep containers on btrfs or zfs, which looks like a disk here.
fn is_layered(kind: &str) -> bool {
    ["overlay", "aufs", "fuse.fuse-overlayfs"].contains(&kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_network_file_systems() {
        let mounts = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/disk rw
30 22 0:50 / /mnt/nas rw shared:2 - nfs4 nas:/share rw
31 30 259:3 / /mnt/nas/local rw - xfs /dev/other rw
32 22 0:51 / /mnt/my\\040share rw - cifs //nas/share rw
33 22 0:52 / /mnt/ssh rw - fuse.sshfs nas: rw
34 22 0:53 / /mnt/pool rw - fuse.mergerfs pool rw";
        let is_wrong = |kind| warning_for(kind) == Some(Warning::DataOnNetworkShare);
        for (folder, kind, network) in [
            ("/config", "ext4", false),
            ("/mnt/nas/rustfin", "nfs4", true),
            ("/mnt/nasty", "ext4", false),
            ("/mnt/nas/local/rustfin", "xfs", false),
            ("/mnt/my share/rustfin", "cifs", true),
            ("/mnt/ssh", "fuse.sshfs", true),
            ("/mnt/pool", "fuse.mergerfs", false),
        ] {
            let found = file_system(mounts, Path::new(folder)).unwrap();
            assert_eq!((found, is_wrong(found)), (kind, network), "{folder}");
        }
    }

    #[test]
    fn finds_a_config_folder_inside_a_container() {
        let mounts = "\
22 1 0:50 / / rw,relatime - overlay overlay rw,lowerdir=/l
23 22 259:2 /volumes/rustfin/_data /config rw - ext4 /dev/disk rw";
        let is_lost = |kind| warning_for(kind) == Some(Warning::DataWillBeLost);
        for (folder, layered) in [
            ("/config", false),
            ("/config/deeper", false),
            ("/data", true),
        ] {
            let kind = file_system(mounts, Path::new(folder)).unwrap();
            assert_eq!(is_lost(kind), layered, "{folder}");
        }
        assert!(is_lost("fuse.fuse-overlayfs") && !is_lost("fuse.mergerfs"));
    }

    #[tokio::test]
    async fn opens_with_safe_settings_and_upkeep_empties_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        for (pragma, expected) in [
            ("synchronous", 2),
            ("foreign_keys", 1),
            ("busy_timeout", 5000),
        ] {
            let value: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("PRAGMA {pragma}")))
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(value, expected, "{pragma}");
        }
        let log = dir.path().join("rustfin.db-wal");
        assert!(fs::metadata(&log).unwrap().len() > 0);
        upkeep(db.clone()).await.unwrap();
        assert_eq!(fs::metadata(&log).unwrap().len(), 0);
    }
}
