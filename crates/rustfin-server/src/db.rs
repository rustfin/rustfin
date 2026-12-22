//! The database: opening it, bringing it up to date, and its daily upkeep.

use std::{
    fs::{self, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use sqlx::{
    SqlitePool,
    migrate::{MigrateError, Migrator},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};

static MIGRATIONS: Migrator = sqlx::migrate!();

/// Opens the server's database in the config folder, creating it on the first start.
pub async fn open(folder: &Path) -> Result<SqlitePool> {
    if let Some(kind) = network_file_system(folder) {
        tracing::warn!(
            "{} is on a network file system ({kind}). The database can break there: use a local disk.",
            folder.display()
        );
    }

    let path = folder.join("rustfin.db");
    let context = || format!("can't open the database {}", path.display());
    // Created here because SQLite would let everyone read it. Its side files copy these rights.
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .with_context(context)?;
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .journal_mode(SqliteJournalMode::Wal)
        // Not NORMAL: a change that was confirmed, such as removing someone, must survive a power cut.
        .synchronous(SqliteSynchronous::Full)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));
    let db = SqlitePool::connect_with(options)
        .await
        .with_context(context)?;

    match MIGRATIONS.run(&db).await {
        Err(MigrateError::VersionMissing(version)) => bail!(
            "the database {} was made by a newer Rustfin (database version {version}, this program knows up to {}). Start that newer version instead.",
            path.display(),
            MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0),
        ),
        result => {
            result.with_context(|| format!("can't update the database {}", path.display()))?
        }
    }

    let mut id = [0; 16];
    getrandom::fill(&mut id).context("the system gave no random numbers")?;
    // Does nothing after the first start: the server keeps its ID.
    sqlx::query("INSERT INTO server (only_row, id) VALUES (1, ?) ON CONFLICT DO NOTHING")
        .bind(format!("{:032x}", u128::from_be_bytes(id)))
        .execute(&db)
        .await
        .context("can't save the server's ID")?;
    Ok(db)
}

/// Keeps queries fast and the write-ahead log small.
pub async fn upkeep(db: SqlitePool) -> Result<()> {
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

/// The kind of network file system `folder` is on. None means a local disk, or not known.
fn network_file_system(folder: &Path) -> Option<String> {
    let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let kind = file_system(&mounts, &folder.canonicalize().ok()?)?;
    is_network(kind).then(|| kind.to_owned())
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
            assert_eq!((found, is_network(found)), (kind, network), "{folder}");
        }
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
