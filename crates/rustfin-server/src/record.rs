//! The access record on disk: the file beside the database, its copy beside the backups, and the
//! warnings about both. The table it comes from is kept by triggers.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering::SeqCst},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use tokio::{
    sync::{Notify, oneshot},
    task::spawn_blocking,
    time::Instant,
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::Reason,
    api::{App, CommonErrors, ErrorCode, Failure, GuardErrors},
    backup::{new_file, open_plain},
    clock, db,
    edit_settings::replace,
    restore::{self, Case},
    sessions::Admin,
    settings::Folders,
};

pub const FILE: &str = "access-record.json";
const LOCK: &str = ".access-record.lock";
const COPY_LOCK: &str = ".access-record-copy.lock";
const FORMAT: u32 = 1;
/// Far more than any server has. A file in the backups folder can be anyone's.
const LONGEST: u64 = 64 * 1024 * 1024;
/// How often to look for changes that a command made.
const LOOK_EVERY: Duration = Duration::from_secs(1);
const COPY_RETRY: Duration = Duration::from_secs(60);

/// What one account may do. A column that the table gets later goes here, and in `restore::narrow`.
#[derive(Clone, Debug, Deserialize, FromRow, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub account_id: String,
    #[sqlx(json)]
    pub off: Vec<Reason>,
    /// `admin`, `regular` or `household`.
    pub role: String,
    #[sqlx(json)]
    pub libraries: Vec<String>,
    pub rating_cap: Option<u8>,
    pub password_stamp: Option<String>,
    #[sqlx(json)]
    pub api_keys: Vec<String>,
    pub household_id: Option<String>,
    pub pin_stamp: Option<String>,
    pub was_removed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    format: u32,
    /// The server's ID.
    pub server: String,
    pub change: i64,
    /// When the last change was, in milliseconds since 1970.
    pub changed_at: i64,
    pub accounts: Vec<Line>,
}

impl Record {
    /// What the database says. `db` is a transaction, or the parts could be of two moments.
    pub async fn of(db: &mut SqliteConnection) -> sqlx::Result<Self> {
        let (server, change, changed_at) =
            sqlx::query_as("SELECT id, access_change, access_changed_at FROM server")
                .fetch_one(&mut *db)
                .await?;
        let accounts = sqlx::query_as("SELECT * FROM access_record ORDER BY account_id");
        Ok(Self {
            format: FORMAT,
            server,
            change,
            changed_at,
            accounts: accounts.fetch_all(db).await?,
        })
    }

    /// None: there is none, or it can't be used.
    fn read(path: &Path) -> Option<Self> {
        let record: Self = serde_json::from_str(&read_text(path)?).ok()?;
        // A line that no database takes would stop every restore of a good backup.
        let mut ids = HashSet::new();
        let is_line = |line: &Line| {
            let cap_fits = |cap| cap <= 18 && line.role == "regular";
            line.rating_cap.is_none_or(cap_fits) && ids.insert(line.account_id.clone())
        };
        let is_usable = record.format == FORMAT
            && db::is_id(&record.server)
            && is_possible(record.change)
            && record.accounts.iter().all(is_line);
        is_usable.then_some(record)
    }

    pub fn text(&self) -> String {
        serde_json::to_string(self).expect("a record can be written as JSON") + "\n"
    }
}

fn read_text(path: &Path) -> Option<String> {
    let file = open_plain(path).ok()?;
    let mut text = String::new();
    file.take(LONGEST).read_to_string(&mut text).ok()?;
    Some(text)
}

/// The file that is locked while others have to wait. The lock ends with the file, also in a crash.
pub fn lock_file(folder: &Path, name: &str) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true).mode(0o600);
    options.open(folder.join(name))
}

/// Puts the copy in its place, whatever is there: others may write in the backups folder, so nothing in it
/// is opened to write to, and no link is followed.
fn replace_copy(path: &Path, text: &str) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let new = folder.join(format!(".{name}.new"));
    let write = || {
        let mut to = new_file(&new)?;
        to.write_all(text.as_bytes())?;
        to.sync_all()?;
        fs::rename(&new, path)?;
        File::open(folder)?.sync_all()
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

/// Writes both files, for the server and for the commands that run beside it.
pub struct Keeper {
    config: PathBuf,
    backups: PathBuf,
    /// The change that is surely in the file.
    written: AtomicI64,
    /// The date of a copy that has more changes than this server.
    ahead: Mutex<Option<i64>>,
    copy_fails: AtomicBool,
    changed: Notify,
}

impl Keeper {
    pub fn new(folders: &Folders) -> Self {
        Self {
            config: folders.config.clone(),
            backups: folders.backups(),
            written: AtomicI64::new(-1),
            ahead: Mutex::default(),
            copy_fails: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }

    fn copy_path(&self, server: &str) -> PathBuf {
        self.backups.join(format!("access-record-{server}.json"))
    }

    /// The record this machine has on disk, whichever server it is of.
    pub fn own(&self) -> Option<Record> {
        Record::read(&self.config.join(FILE))
    }

    /// That of the data the last restore replaced. It was this machine's own until then.
    pub fn replaced(&self) -> Option<Record> {
        Record::read(&self.config.join(restore::REPLACED).join(FILE))
    }

    pub fn copy_of(&self, server: &str) -> Option<Record> {
        let record = Record::read(&self.copy_path(server))?;
        (record.server == server).then_some(record)
    }

    /// After a change of access, and before anyone hears that it is done.
    pub async fn saved(&self, db: &SqlitePool) -> Result<(), Failure> {
        self.save(db).await.map_err(|error| {
            tracing::error!(error = format!("{error:#}"), "can't write the access record");
            Failure::from(ErrorCode::InternalServerError).message(
                "The change counts, but the server can't write its access record. Check that its config folder has room and can be written to.",
            )
        })
    }

    /// Writes the file if the database has changes that aren't in it. At a start it always looks.
    pub async fn save(&self, db: &SqlitePool) -> Result<()> {
        let change: i64 = sqlx::query_scalar("SELECT access_change FROM server")
            .fetch_one(db)
            .await?;
        if change == self.written.load(SeqCst) {
            return Ok(());
        }
        let folder = self.config.clone();
        // What is read from here on is at least as new as what any earlier holder wrote.
        let locked = spawn_blocking(move || {
            let lock = lock_file(&folder, LOCK)?;
            lock.lock()?;
            io::Result::Ok((lock, Record::read(&folder.join(FILE))))
        });
        let (lock, old) = locked.await?.context("can't lock the access record")?;
        let mut record = Record::of(&mut *db.begin().await?).await?;
        if let Some(old) = &old {
            if old.server != record.server && record.change == 0 {
                // A new database in the folder of an older one, and nobody has set it up. The record
                // is still needed if a backup is restored now.
                return Ok(());
            }
            if old.server == record.server && old.change > record.change {
                tracing::warn!(
                    "the database is older than the access record, so it lost changes. What the record took away stays away, and everyone is signed out."
                );
                let mut change = db::change(db).await?;
                restore::apply(&mut change, old, Case::Own, record.change).await?;
                change.commit().await?;
                record = Record::of(&mut *db.begin().await?).await?;
            }
        }
        let change = record.change;
        if old.as_ref() != Some(&record) {
            let file = self.config.join(FILE);
            // The lock goes along: whoever asked can leave halfway.
            let write = spawn_blocking(move || {
                let _lock = lock;
                replace(&file, &record.text())
            });
            write.await?.context("can't write the access record")?;
        }
        self.written.fetch_max(change, SeqCst);
        self.changed.notify_one();
        Ok(())
    }

    /// Writes the copy, unless the one there has more changes.
    pub async fn copy(&self, db: &SqlitePool) -> Result<()> {
        let copied = self.try_copy(db).await;
        if copied.is_ok() {
            self.copy_fails.store(false, SeqCst);
        }
        copied
    }

    async fn try_copy(&self, db: &SqlitePool) -> Result<()> {
        let lock = lock_file(&self.config, COPY_LOCK)?;
        match lock.try_lock() {
            Err(TryLockError::WouldBlock) => return Ok(()), // Someone is at it, and it is looked at again.
            locked => locked?,
        }
        let record = Record::of(&mut *db.begin().await?).await?;
        if record.change == 0 {
            return Ok(());
        }
        let (change, path) = (record.change, self.copy_path(&record.server));
        let (done, answer) = oneshot::channel();
        // A thread of its own: a share that doesn't answer would hold up the stop of the server.
        std::thread::spawn(move || {
            let _lock = lock;
            let copy = || {
                let old = read_text(&path);
                // Only these, so that one from a newer version counts too.
                let there: Option<Dated> =
                    old.as_deref().and_then(|t| serde_json::from_str(t).ok());
                // A made-up number would be in the way for ever.
                let is_newer = |there: &Dated| there.change > change && is_possible(there.change);
                if let Some(there) = there.filter(is_newer) {
                    return Ok(Some(there.changed_at));
                }
                let text = record.text();
                if old.as_ref() != Some(&text) {
                    replace_copy(&path, &text)?;
                }
                io::Result::Ok(None)
            };
            let _ = done.send(copy());
        });
        let ahead = answer.await?.context("can't write to the backups folder")?;
        *self.ahead.lock().expect("no panic while locked") = ahead;
        if ahead.is_none() {
            sqlx::query("UPDATE server SET copy_behind_since = NULL WHERE access_change = ?")
                .bind(change)
                .execute(db)
                .await?;
        }
        Ok(())
    }

    /// Keeps both up to date for as long as the server runs, also after a command made a change.
    pub async fn keep(&self, db: SqlitePool) {
        let (mut has_changed, mut next_try) = (true, Instant::now());
        loop {
            if let Err(error) = self.save(&db).await {
                tracing::error!(
                    error = format!("{error:#}"),
                    "can't write the access record"
                );
            }
            let is_behind = || async {
                let behind = "SELECT copy_behind_since IS NOT NULL FROM server";
                sqlx::query_scalar(behind)
                    .fetch_one(&db)
                    .await
                    .unwrap_or(true)
            };
            // Also when the copy was newer: someone can have taken it away.
            let is_ahead = self.ahead.lock().expect("no panic while locked").is_some();
            if has_changed || (Instant::now() >= next_try && (is_ahead || is_behind().await)) {
                next_try = Instant::now() + COPY_RETRY;
                if let Err(error) = self.copy(&db).await
                    && !self.copy_fails.swap(true, SeqCst)
                {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "the copy of the access record is behind: trying again every minute"
                    );
                }
            }
            has_changed = tokio::select! {
                () = self.changed.notified() => true,
                () = tokio::time::sleep(LOOK_EVERY) => false,
            };
        }
    }

    async fn warnings(&self, db: &SqlitePool) -> sqlx::Result<Vec<Warning>> {
        let (change, changed_at, behind_since): (i64, i64, Option<i64>) = sqlx::query_as(
            "SELECT access_change, access_changed_at, copy_behind_since FROM server",
        )
        .fetch_one(db)
        .await?;
        let mut warnings = Vec::new();
        let ahead = *self.ahead.lock().expect("no panic while locked");
        if let Some(copy_at) = ahead {
            warnings.push(Warning::CopyIsNewer {
                copy_at,
                server_at: changed_at,
            });
        } else if let Some(since) = behind_since.filter(|_| change > 0) {
            warnings.push(Warning::CopyIsBehind { since });
        }
        let disk = |folder: &Path| fs::metadata(folder).map(|data| data.dev()).ok();
        if disk(&self.config) == disk(&self.backups) {
            warnings.push(Warning::BackupsOnSameDisk);
        }
        Ok(warnings)
    }
}

#[derive(Deserialize)]
struct Dated {
    change: i64,
    changed_at: i64,
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list_warnings))
}

/// Something an admin should know about. Times are milliseconds since 1970.
// Each variant has its own `rename_all`, because utoipa ignores `rename_all_fields`.
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Warning {
    /// The copy of the access record beside the backups misses changes. A restore on another machine
    /// would not know about them. The server tries again every minute.
    #[serde(rename_all = "snake_case")]
    CopyIsBehind {
        /// The first change it misses.
        since: i64,
    },
    /// This server's data is older than the copy of the access record beside the backups, as when a
    /// machine that was replaced is switched on again. The copy stays as it is. Restoring the newest
    /// backup fixes it.
    #[serde(rename_all = "snake_case")]
    CopyIsNewer {
        /// The last change in the copy.
        copy_at: i64,
        /// The last change on this server.
        server_at: i64,
    },
    /// The backups are on the same disk as the data, so both are lost when it breaks.
    BackupsOnSameDisk,
}

/// What is wrong with the server right now. Empty: nothing it knows of. For admins.
#[utoipa::path(
    get,
    path = "/warnings",
    operation_id = "listWarnings",
    responses((status = 200, description = "The warnings", body = Vec<Warning>), GuardErrors, CommonErrors)
)]
async fn list_warnings(_by: Admin, State(app): State<App>) -> Result<Json<Vec<Warning>>, Failure> {
    Ok(Json(app.record.warnings(&app.db).await?))
}

/// Whether a server can have made so many changes. A file can say anything, and a number near the largest
/// there is would leave no room for our own. No server makes one every millisecond, so this limit is always
/// ahead of them. The fixed number is for a machine whose clock starts at 1970.
pub fn is_possible(change: i64) -> bool {
    const IN_2026: i64 = 1_767_225_600_000;
    (0..=clock::now().max(IN_2026)).contains(&change)
}

#[cfg(test)]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt, sync::Arc};

    use serde_json::{Value, json};

    use super::*;
    use crate::testing::{ADMIN_PASSWORD, PASSWORD, TestServer};

    async fn change(server: &TestServer) -> i64 {
        let change = sqlx::query_scalar("SELECT access_change FROM server");
        change.fetch_one(&server.app.db).await.unwrap()
    }

    fn on_disk(server: &TestServer) -> Record {
        server.app.record.own().unwrap()
    }

    async fn in_database(server: &TestServer) -> Record {
        let mut db = server.app.db.acquire().await.unwrap();
        Record::of(&mut db).await.unwrap()
    }

    async fn warnings(server: &TestServer, admin: &str) -> Vec<Value> {
        let answer = server.ask(admin, "GET /v1/warnings", Value::Null).await;
        assert_eq!(answer.status, 200);
        let mut warnings = answer.body.as_array().unwrap().clone();
        // In a test the backups are always on the same disk.
        let on_same_disk = json!({"kind": "backups_on_same_disk"});
        assert!(warnings.contains(&on_same_disk));
        warnings.retain(|warning| *warning != on_same_disk);
        warnings
    }

    /// Setting up, joining and new passwords by link are writes of their own, without `Change`.
    #[tokio::test]
    async fn every_answer_comes_after_the_file() {
        let server = TestServer::not_set_up(&Default::default()).await;
        let code = "0123-4567-89AB-CDEF";
        fs::write(server.config().join("setup-code"), code).unwrap();
        let ask = async |token: &str, what: &str, body: Value| {
            let headers = [("host", "localhost"), ("authorization", token)];
            let headers = if token.is_empty() {
                &headers[..1]
            } else {
                &headers
            };
            let before = change(&server).await;
            let answer = server.ask_with(what, body, headers).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            let record = in_database(&server).await;
            assert_eq!(
                record.change > before,
                !what.contains("link") && !what.contains("invite") && !what.contains("tokens"),
                "{what}"
            );
            if record.change > 0 {
                assert!(on_disk(&server) == record, "{what}");
            }
            answer.body
        };
        let first = json!({"code": code, "name": "alex", "password": ADMIN_PASSWORD});
        ask("", "POST /v1/setup", first).await;
        let sent = json!({"name": "alex", "password": ADMIN_PASSWORD});
        let token = ask("", "POST /v1/tokens", sent).await["token"].clone();
        let admin = format!("Bearer {}", token.as_str().unwrap());
        let secret = |link: &Value| {
            link["path"]
                .as_str()
                .unwrap()
                .split_once('#')
                .unwrap()
                .1
                .to_owned()
        };
        let invite = ask(&admin, "POST /v1/invites", json!({})).await;
        let join = json!({"secret": secret(&invite), "name": "sam", "password": PASSWORD});
        let sam = ask("", "POST /v1/join", join).await["account"]["id"].clone();
        let link = format!("POST /v1/accounts/{}/reset-link", sam.as_str().unwrap());
        let link = ask(&admin, &link, Value::Null).await;
        let reset = json!({"secret": secret(&link), "password": "nine red kites over the hill"});
        ask("", "POST /v1/reset-password", reset).await;
        ask(
            &admin,
            "POST /v1/accounts",
            json!({"name": "robin", "role": "regular"}),
        )
        .await;
        let mode = fs::metadata(server.config().join(FILE)).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn nobody_hears_done_when_the_file_cannot_be_written() {
        // As a user who may write anything, no folder refuses.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.app.record.save(&server.app.db).await.unwrap();
        let lock = |mode| {
            fs::set_permissions(server.config(), Permissions::from_mode(mode)).unwrap();
        };
        lock(0o500);
        let new = json!({"name": "sam", "role": "regular"});
        let answer = server.ask(&admin, "POST /v1/accounts", new).await;
        lock(0o700);
        assert_eq!(answer.status, 500);
        assert!(answer.body["message"].as_str().unwrap().contains("counts"));
        assert!(on_disk(&server).change < change(&server).await);
        server.app.record.save(&server.app.db).await.unwrap();
        assert!(on_disk(&server) == in_database(&server).await);
    }

    /// `recover-admin` writes beside the running server.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_writers_never_leave_the_older_record() {
        let server = TestServer::new().await;
        let other = Arc::new(Keeper::new(&server.app.restores.settings.folders));
        for _ in 0..10 {
            let writes = [server.app.record.clone(), other.clone()].map(|keeper| {
                let db = server.app.db.clone();
                tokio::spawn(async move {
                    for _ in 0..5 {
                        sqlx::query("UPDATE accounts SET password_stamp = hex(randomblob(4))")
                            .execute(&db)
                            .await
                            .unwrap();
                        keeper.save(&db).await.unwrap();
                    }
                })
            });
            for write in writes {
                write.await.unwrap();
            }
            assert!(on_disk(&server) == in_database(&server).await);
        }
    }

    #[tokio::test]
    async fn a_copy_that_cannot_be_written_is_a_warning_until_it_can() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let (db, keeper) = (&server.app.db, &server.app.record);
        keeper.copy(db).await.unwrap();
        assert_eq!(warnings(&server, &admin).await, [""; 0]);

        // Not a folder any more, as when a share is gone.
        fs::rename(server.backups(), server.config().join("away")).unwrap();
        fs::write(server.backups(), "").unwrap();
        server.add(&admin, "sam", "regular").await;
        let first = in_database(&server).await.changed_at;
        assert!(keeper.copy(db).await.is_err());
        server.add(&admin, "robin", "regular").await;
        assert!(keeper.copy(db).await.is_err());
        let found = warnings(&server, &admin).await;
        assert_eq!(found[0]["kind"], "copy_is_behind");
        // Since the first change, not the last. Adding sam is a few changes in a row.
        let since = found[0]["since"].as_i64().unwrap();
        assert!(since <= first, "{since} {first}");

        fs::remove_file(server.backups()).unwrap();
        fs::rename(server.config().join("away"), server.backups()).unwrap();
        keeper.copy(db).await.unwrap();
        assert_eq!(warnings(&server, &admin).await, [""; 0]);
        let record = in_database(&server).await;
        assert!(keeper.copy_of(&record.server).unwrap() == record);
        let mode = fs::metadata(keeper.copy_path(&record.server))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn a_copy_with_more_changes_is_never_overwritten() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let mut newer = in_database(&server).await;
        let path = server.app.record.copy_path(&newer.server);
        newer.change += 1;
        newer.changed_at = 5;
        // Also when it is of a version that writes more in it.
        let mut text = serde_json::to_value(&newer).unwrap();
        text["later"] = json!(1);
        for text in [newer.text(), text.to_string()] {
            fs::write(&path, &text).unwrap();
            server.app.record.copy(&server.app.db).await.unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            let warnings = warnings(&server, &admin).await;
            let ours = in_database(&server).await.changed_at;
            let expected = json!({"kind": "copy_is_newer", "copy_at": 5, "server_at": ours});
            assert_eq!(warnings, [expected]);
        }
        server.add(&admin, "sam", "regular").await;
        server.app.record.copy(&server.app.db).await.unwrap();
        assert_eq!(warnings(&server, &admin).await, [""; 0]);
    }

    #[tokio::test]
    async fn a_start_repairs_whichever_side_is_behind() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let file = server.config().join(FILE);
        let record = in_database(&server).await;
        for broken in ["", "{", "{}"] {
            fs::write(&file, broken).unwrap();
            server.start_again().await;
            assert!(on_disk(&server) == record, "{broken}");
        }
        let mut older = record.clone();
        older.change -= 1;
        older.accounts.clear();
        fs::write(&file, older.text()).unwrap();
        server.start_again().await;
        assert!(on_disk(&server) == record);
        assert!(in_database(&server).await == record);

        // The database lost that sam was switched off and that robin came.
        let mut newer = record.clone();
        newer.change += 3;
        let mut robin = newer.accounts[0].clone();
        robin.account_id = db::random_id();
        newer.accounts.push(robin);
        let line = newer
            .accounts
            .iter_mut()
            .find(|line| line.account_id == sam);
        line.unwrap().off = vec![Reason::SwitchedOff];
        fs::write(&file, newer.text()).unwrap();
        server.start_again().await;
        newer
            .accounts
            .sort_by(|a, b| a.account_id.cmp(&b.account_id));
        assert!(in_database(&server).await == newer && on_disk(&server) == newer);
        assert_eq!(
            server.ask(&admin, "GET /v1/me", Value::Null).await.status,
            401
        );
        let admin = server.admin().await;
        let accounts = server.ask(&admin, "GET /v1/accounts", Value::Null).await;
        assert_eq!(accounts.body[1]["off"], json!(["switched_off"]));
    }

    #[tokio::test]
    async fn a_new_database_leaves_the_record_of_the_lost_one_until_it_is_set_up() {
        let mut server = TestServer::not_set_up(&Default::default()).await;
        let lost = Record {
            format: FORMAT,
            server: db::random_id(),
            change: 7,
            changed_at: 7,
            accounts: Vec::new(),
        };
        fs::write(server.config().join(FILE), lost.text()).unwrap();
        server.start_again().await;
        assert!(on_disk(&server) == lost);
        server.recover("alex").await;
        server.app.record.save(&server.app.db).await.unwrap();
        assert!(on_disk(&server) == in_database(&server).await);
    }

    /// Anyone who can write in the backups folder can write a copy. One that no server makes counts as none,
    /// or it would stop the restore of every good backup, now or later.
    #[tokio::test]
    async fn a_copy_that_no_server_makes_is_ignored() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let backup = server.back_up().await;
        let good = in_database(&server).await;
        let path = server.app.record.copy_path(&good.server);
        let put = |change: &dyn Fn(&mut Record)| {
            let mut copy = good.clone();
            copy.change += 1;
            change(&mut copy);
            fs::write(&path, copy.text()).unwrap();
        };
        let from = async || {
            let chosen = json!({"backup": backup});
            let plan = server.ask(&admin, "POST /v1/restore", chosen).await;
            assert_eq!(plan.status, 200, "{}", plan.body);
            server.ask(&admin, "DELETE /v1/restore", Value::Null).await;
            plan.body["record_from"].as_str().unwrap().to_owned()
        };
        let admins = |copy: &Record| {
            let mut lines = copy.accounts.iter();
            lines.position(|line| line.role == "admin").unwrap()
        };
        put(&|_| {});
        assert_eq!(from().await, "copy");
        put(&|copy| copy.change = clock::now());
        assert_eq!(from().await, "copy");
        put(&|copy| copy.change = clock::now() + 60_000);
        assert_eq!(from().await, "this_machine");
        // And it isn't in the way of a good one.
        server.app.record.copy(&server.app.db).await.unwrap();
        assert!(server.app.record.copy_of(&good.server).unwrap() == good);
        put(&|copy| copy.accounts.push(copy.accounts[0].clone()));
        assert_eq!(from().await, "this_machine");
        put(&|copy| copy.accounts[0].rating_cap = Some(19));
        assert_eq!(from().await, "this_machine");
        put(&|copy| {
            let admin = admins(copy);
            copy.accounts[admin].rating_cap = Some(5);
        });
        assert_eq!(from().await, "this_machine");
    }
}
