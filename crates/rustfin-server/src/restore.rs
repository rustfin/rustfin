//! Restoring a backup: preparing it beside the data, the question before it, and the swap at the next
//! start. The command, the setup page and `/v1` all go through here.
//!
//! What is in the `restore` folder says how far it is, and what a start does with it:
//!
//! | There is | A start |
//! |---|---|
//! | neither file below | throws the folder away: nothing has changed |
//! | `ready.json` | applies the access record to the new data and goes on. Doing that twice is the same as once |
//! | `swap.json` | puts the new data in place. From here on it only goes forward |

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, TryLockError},
    io::{self, BufRead, Read},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool, types};
use tokio::{
    sync::{Mutex, oneshot, watch},
    task::spawn_blocking,
    time::{Instant, timeout_at},
};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Reason},
    activity::What,
    api::{
        ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors,
        QueryErrors,
    },
    backup::{self, DATABASE, MANIFEST, Manifest, SETTINGS, read_json, refused},
    clock::{self, Clock, MINUTE},
    db, dns,
    edit_settings::{self, replace},
    https,
    record::{self, Keeper, Line, Record, lock_file},
    sessions::ConfirmedAdmin,
    settings::Settings,
    setup::ALREADY_SET_UP,
    tmdb,
};

/// The folder with the data that the last restore replaced, and its name in the list of backups.
pub const REPLACED: &str = "replaced";
const WORK: &str = "restore";
const READY: &str = "ready.json";
const SWAP: &str = "swap.json";
const OLD: &str = "old";
const LOCK: &str = ".restore.lock";
/// How long a prepared restore waits for an answer. Until then nobody can set the server up.
const ANSWER_WITHIN: i64 = 15 * MINUTE;
/// How many attempts the server remembers: those that want one restore, and the last cancelled ones.
const ATTEMPTS: usize = 100;
/// How long a request waits for a check. Well under `REQUEST_TIMEOUT` in `http.rs`, and under what proxies
/// and phones allow: a large backup takes longer than any of them.
const SAY_AFTER: Duration = Duration::from_secs(20);
const RECOVERY: &str = "rustfin recover-admin <name>";
const TOO_MANY: &str =
    "Too many tries want this restore already. Cancel it, then choose the backup again.";
const RUNNING: &str = "A restore is running already. Wait until it is done, or cancel it.";

/// Which access record a restore goes by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Case {
    /// This machine's own, and nothing is newer.
    Own,
    /// Another one is newer, and an admin has to know its date.
    Asked,
    /// None matches, or nobody confirmed it.
    Unknown,
}

/// For the tests that kill the program at each step.
pub fn step(_name: &str) {
    #[cfg(debug_assertions)]
    if std::env::var_os("KILL_RUSTFIN_AT").is_some_and(|at| at == _name) {
        // SAFETY: it only sends this process a signal.
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// For the tests of what takes long: it stands still here for as long as they keep this file.
pub async fn hold(_config: &Path, _file: &str) {
    #[cfg(debug_assertions)]
    while _config.join(_file).exists() {
        // That tells them that it does. Never makes the file again: they can have removed it by now.
        let file = File::options().write(true).open(_config.join(_file));
        let _ = file.and_then(|mut file| io::Write::write_all(&mut file, b"here"));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// An archive that can't be read any further once the server stops. Unpacking it has a thread of its own,
/// and the program only ends when that does.
struct UntilStop {
    archive: File,
    is_stopping: Arc<AtomicBool>,
    /// For the tests: it stands still while this is there.
    #[cfg(debug_assertions)]
    hold: PathBuf,
}

impl Read for UntilStop {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        #[cfg(debug_assertions)]
        while self.hold.exists() && !self.is_stopping.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.is_stopping.load(SeqCst) {
            return Err(io::Error::other("the server stops"));
        }
        self.archive.read(to)
    }
}

/// Makes the database allow only what it and the record both allow, signs everyone out and ends every
/// link and pass. `db` is a transaction. The record itself stays as it is, except for what is switched
/// off here for want of a sure record: people who aren't in this database keep their lines, so a wrong
/// backup and then the right one switches nobody off.
pub async fn apply(
    db: &mut SqliteConnection,
    record: &Record,
    case: Case,
    backup_change: i64,
) -> sqlx::Result<()> {
    let accounts: Vec<Line> = sqlx::query_as("SELECT * FROM access_now")
        .fetch_all(&mut *db)
        .await?;
    let lines: HashMap<_, _> = record.accounts.iter().map(|l| (&l.account_id, l)).collect();
    let is_household = |line: &Line| line.role == "household";
    // Numbers that are equal by chance, after two machines went their own ways: whoever the backup's own
    // record knows, and ours doesn't, was removed here.
    let in_backup: HashSet<String> = sqlx::query_scalar("SELECT account_id FROM access_record")
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .collect();
    for was in &accounts {
        let now = lines.get(&was.account_id);
        match now.filter(|now| is_household(now) == is_household(was)) {
            Some(now) => narrow(db, was, now).await?,
            None => {
                let id = &was.account_id;
                add_reason(db, id, Reason::RestoreReview).await?;
                keep_keys(db, id, &[]).await?;
                if was.pin_stamp.is_some() {
                    lose_pin(db, id).await?;
                }
                sqlx::query("UPDATE accounts SET was_removed = ? WHERE id = ?")
                    // The mark can also come with the backup, when that was made after a restore.
                    .bind(
                        was.was_removed
                            || record.change > backup_change
                            || (record.change == backup_change && in_backup.contains(id)),
                    )
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
            }
        }
    }
    let mut lines = record.accounts.clone();
    if case != Case::Own {
        sqlx::query("DELETE FROM api_keys")
            .execute(&mut *db)
            .await?;
        lines.iter_mut().for_each(|line| line.api_keys.clear());
    }
    if case == Case::Unknown {
        for query in [
            "INSERT OR IGNORE INTO account_off SELECT id, 'restore_review' FROM accounts",
            "INSERT OR IGNORE INTO account_off SELECT id, 'needs_password' FROM accounts WHERE role = 'admin'",
            "UPDATE accounts SET pin_hash = NULL, pin_stamp = NULL, pin_digits = NULL, pin_lost = 1
             WHERE pin_hash IS NOT NULL",
        ] {
            sqlx::query(query).execute(&mut *db).await?;
        }
        for line in &mut lines {
            let mut off = |reason| {
                if !line.off.contains(&reason) {
                    line.off.push(reason);
                }
            };
            off(Reason::RestoreReview);
            if line.role == "admin" {
                off(Reason::NeedsPassword);
            }
            line.pin_stamp = line.pin_stamp.take().map(|_| "lost".to_owned());
        }
    }
    // Neither the backup nor the record can put a grown-up without a password beside a kids' profile,
    // but a file that someone made can. Such a person stays off until they have one.
    sqlx::query(
        "INSERT OR IGNORE INTO account_off SELECT id, 'needs_password' FROM accounts
         WHERE rating_cap IS NULL AND password_hash IS NULL AND household_id IN
             (SELECT household_id FROM accounts WHERE rating_cap IS NOT NULL)",
    )
    .execute(&mut *db)
    .await?;
    backup::empty_what_stays_out(db).await?;

    // All of the above went through the triggers, and none of it counts as a change of access.
    sqlx::query("DELETE FROM access_record")
        .execute(&mut *db)
        .await?;
    for line in &lines {
        sqlx::query(
            "INSERT INTO access_record (account_id, off, role, libraries, rating_cap, password_stamp,
                 api_keys, household_id, pin_stamp, was_removed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&line.account_id)
        .bind(types::Json(&line.off))
        .bind(&line.role)
        .bind(types::Json(&line.libraries))
        .bind(line.rating_cap)
        .bind(&line.password_stamp)
        .bind(types::Json(&line.api_keys))
        .bind(&line.household_id)
        .bind(&line.pin_stamp)
        .bind(line.was_removed)
        .execute(&mut *db)
        .await?;
    }
    let (change, changed_at) = if case == Case::Own {
        (record.change, record.changed_at)
    } else {
        (record.change + 1, clock::now())
    };
    sqlx::query("UPDATE server SET access_change = ?")
        .bind(change)
        .execute(&mut *db)
        .await?;
    // Not in the write above: a trigger sets the date after it.
    sqlx::query("UPDATE server SET access_changed_at = ?, setup_opened_at = NULL, setup_done = 1")
        .bind(changed_at)
        .execute(&mut *db)
        .await?;
    Ok(())
}

/// Leaves one account what it `was` allowed in the backup and is allowed `now`.
async fn narrow(db: &mut SqliteConnection, was: &Line, now: &Line) -> sqlx::Result<()> {
    let id = &was.account_id;
    let (was_admin, is_admin) = (was.role == "admin", now.role == "admin");
    let cap = match (was.rating_cap, now.rating_cap) {
        (Some(one), Some(other)) => Some(one.min(other)),
        (one, other) => one.or(other),
    };
    sqlx::query(
        "UPDATE accounts SET role = iif(?1, role, 'regular'), rating_cap = ?2, was_removed = ?3,
             household_id = iif(household_id IS ?4, household_id, NULL)
         WHERE id = ?5",
    )
    .bind(is_admin)
    .bind(cap)
    // The record knows whether an admin has allowed them since.
    .bind(now.was_removed)
    .bind(&now.household_id)
    .bind(id)
    .execute(&mut *db)
    .await?;
    // An admin reaches every library, so the other side alone decides.
    if !is_admin {
        let libraries = types::Json(&now.libraries);
        let query = if was_admin {
            "INSERT INTO account_libraries SELECT ?1, id FROM libraries
             WHERE id IN (SELECT value FROM json_each(?2))"
        } else {
            "DELETE FROM account_libraries WHERE account_id = ?1
                 AND library_id NOT IN (SELECT value FROM json_each(?2))"
        };
        sqlx::query(query)
            .bind(id)
            .bind(libraries)
            .execute(&mut *db)
            .await?;
    }
    for reason in &now.off {
        add_reason(db, id, *reason).await?;
    }
    if was.password_stamp != now.password_stamp {
        add_reason(db, id, Reason::NeedsPassword).await?;
    }
    if was.pin_stamp != now.pin_stamp {
        lose_pin(db, id).await?;
    }
    keep_keys(db, id, &now.api_keys).await
}

async fn add_reason(db: &mut SqliteConnection, id: &str, reason: Reason) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO account_off (account_id, reason) VALUES (?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(reason)
    .execute(db)
    .await?;
    Ok(())
}

async fn lose_pin(db: &mut SqliteConnection, id: &str) -> sqlx::Result<()> {
    accounts::clear_pin(db, id).await?;
    sqlx::query("UPDATE accounts SET pin_lost = 1 WHERE id = ?")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

async fn keep_keys(db: &mut SqliteConnection, id: &str, keys: &[String]) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM api_keys WHERE account_id = ? AND id NOT IN (SELECT value FROM json_each(?))",
    )
    .bind(id)
    .bind(types::Json(keys))
    .execute(db)
    .await?;
    Ok(())
}

/// Whose access record a restore goes by.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum RecordFrom {
    /// This machine's own. It knows of every change.
    ThisMachine,
    /// The copy beside the backups.
    Copy,
    /// The backup's own, because it is newer than all others.
    Backup,
    /// There is none for this server.
    Nowhere,
}

struct Choice {
    record: Record,
    from: RecordFrom,
    /// The highest number any of them has.
    change: i64,
}

impl Choice {
    /// `live`: what the database of this machine says, if it can be read.
    async fn make(
        keeper: &Keeper,
        live: Option<Record>,
        backup: &Manifest,
        new: &mut SqliteConnection,
    ) -> sqlx::Result<Self> {
        // The replaced data was this machine's own until the last restore, so its record is too. It is needed
        // to go back after the backup of another server.
        let own = [keeper.replaced(), live, keeper.own()]
            .into_iter()
            .flatten();
        let own = own.filter(|record| record.server == backup.server);
        let own = own.map(|record| (record, RecordFrom::ThisMachine));
        let copy = keeper.copy_of(&backup.server);
        // The last of equals wins, and that has to be this machine's own.
        let all = copy.map(|record| (record, RecordFrom::Copy)).into_iter();
        let newest = all.chain(own).max_by_key(|(record, _)| record.change);
        let (record, from) = match newest {
            None => (Record::of(new).await?, RecordFrom::Nowhere),
            Some((record, _)) if record.change < backup.change => {
                (Record::of(new).await?, RecordFrom::Backup)
            }
            Some(newest) => newest,
        };
        let change = if from == RecordFrom::Copy || from == RecordFrom::ThisMachine {
            record.change
        } else {
            backup.change
        };
        Ok(Self {
            record,
            from,
            change,
        })
    }

    /// `confirmed`: the number of the record whose date an admin saw and confirmed. A newer one that
    /// came since is one they never saw.
    fn case(&self, confirmed: Option<i64>) -> Case {
        match self.from {
            RecordFrom::ThisMachine => Case::Own,
            RecordFrom::Copy | RecordFrom::Backup if confirmed == Some(self.change) => Case::Asked,
            _ => Case::Unknown,
        }
    }
}

/// Written last, and whole: from then on the restore happens.
#[derive(Deserialize, Serialize)]
struct Ready {
    backup: Manifest,
    confirmed: Option<i64>,
    at: i64,
    by: Option<(String, String)>,
    address: Option<IpAddr>,
}

#[derive(Deserialize, Serialize)]
struct Swap {
    /// Whether the data that goes is worth keeping. A server that nobody had set up isn't.
    keep_old: bool,
    /// None: it can't be read.
    old: Option<Manifest>,
    /// Its access record. That of a damaged database is the one on disk.
    record: Option<Record>,
}

/// Something no backup holds, so that someone has to type it in again.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TypeAgain {
    /// The token for the domain's DNS, for HTTPS. On the server's machine, `rustfin https` asks for it and
    /// for the server's name.
    DnsToken,
    /// The key for TMDb, for `setTmdbKey`.
    TmdbKey,
}

/// What a restore would do. Show it, and let an admin decide. Times are milliseconds since 1970.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = RestorePlan)]
pub struct Plan {
    /// For starting it.
    id: String,
    /// The prepared restore is thrown away then.
    answer_by: i64,
    backup_made_at: i64,
    /// Whose access record decides what is still allowed.
    record_from: RecordFrom,
    /// The last change of access that record knows of. None: there is no record for this server.
    record_at: Option<i64>,
    /// Ask whether nobody was removed and nothing was taken away since `record_at`, and send the answer
    /// as `nothing_revoked`. Without a yes every account is off after the restore. Either way every API
    /// key is revoked.
    asks: bool,
    /// How many accounts are not in the backup, so they will be gone.
    gone: usize,
    /// The names of those that this machine knows by name.
    gone_names: Vec<String>,
    /// Run this on the server's machine afterwards, because no admin will be able to sign in. None: one
    /// will. When `asks` is true this is about a yes, and after a no it is always needed.
    recovery_command: Option<String>,
    /// What the server of the backup had and this machine doesn't.
    type_again: Vec<TypeAgain>,
}

/// The work folder, as long as nothing is decided. The lock keeps others from starting a restore, and from
/// setting the server up. Whichever way a restore ends, by an error or a panic too, the folder goes with it:
/// it has the backup's password hashes.
struct Undecided {
    folder: PathBuf,
    is_decided: bool,
    lock: File,
}

impl Drop for Undecided {
    fn drop(&mut self) {
        // Before the lock, or it could be the folder of the next restore already.
        if !self.is_decided
            && let Err(error) = backup::remove_folder(&self.folder)
        {
            tracing::warn!(%error, "can't remove a restore that was given up");
        }
        // Closing the file is not enough: a program that starts right now, such as FFmpeg, has it open too for a moment.
        if let Err(error) = self.lock.unlock() {
            tracing::warn!(%error, "can't free the lock of a restore");
        }
    }
}

/// A restore that waits for an answer. Dropping it gives it up.
struct Pending {
    plan: Plan,
    change: i64,
    was_set_up: bool,
    /// The number of this machine's own last change of access. The plan knows of none after that.
    live_change: i64,
    backup: Manifest,
    work: Undecided,
}

/// Tells everyone who waits for a check how it ended. Gone without a word: ask again.
type Ended = watch::Sender<Answer>;
type Answer = Option<Result<Plan, Failure>>;

/// How far the restore is that someone asked this server for.
enum Stage {
    Checks {
        name: String,
        ended: Ended,
    },
    /// It can't be stopped halfway, and until it ends the folder is in use. What it finds is thrown away.
    Cancelled {
        ended: Ended,
    },
    /// Nobody was waiting to hear it.
    Refused {
        name: String,
        failure: Failure,
    },
    Waits {
        name: String,
        pending: Box<Pending>,
    },
}

struct Wanted {
    backup: String,
    is_setup: bool,
}

#[derive(Default)]
struct Progress {
    stage: Option<Stage>,
    /// Who wants what the stage has. When that was cancelled, and after its end: who waits to start their
    /// own.
    attempts: HashMap<String, Wanted>,
    /// The last ones, until the server stops.
    cancelled: VecDeque<String>,
}

impl Progress {
    /// A restore is over, and whoever wanted it wants nothing of the next one.
    fn end(&mut self) -> Option<Stage> {
        self.attempts.clear();
        self.stage.take()
    }

    /// Gives up a prepared restore that nobody answered.
    fn expire(&mut self, now: i64) {
        if matches!(&self.stage, Some(Stage::Waits { pending, .. }) if now >= pending.plan.answer_by)
        {
            self.end();
        }
    }

    /// Lets everyone who waits look again.
    fn wake(&self) {
        if let Some(Stage::Checks { ended, .. } | Stage::Cancelled { ended }) = &self.stage {
            ended.send_replace(None);
        }
    }
}

fn remember(cancelled: &mut VecDeque<String>, attempt: String) {
    cancelled.retain(|is| *is != attempt);
    cancelled.truncate(ATTEMPTS - 1);
    cancelled.push_front(attempt);
}

pub struct Restores {
    pub settings: Settings,
    keeper: Arc<Keeper>,
    /// Never locked while a check runs, or while someone waits for one.
    progress: Mutex<Progress>,
    /// The same as `Stage::Cancelled`. For `is_running`, which can't wait for the lock: it is called inside
    /// a write to the database, and `decide` waits for that write with the lock.
    is_cancelled: AtomicBool,
    /// Whether the last check here got as far as the file lock. Before that, someone else can have it.
    has_lock: AtomicBool,
    is_stopping: Arc<AtomicBool>,
}

fn exists(path: &Path) -> bool {
    // Not sure means yes: then nothing is started over it.
    path.try_exists().unwrap_or(true)
}

/// Whether a restore is decided, and only waits for the next start.
pub fn is_decided(config: &Path) -> bool {
    let work = config.join(WORK);
    exists(&work.join(READY)) || exists(&work.join(SWAP))
}

async fn is_set_up(db: &mut SqliteConnection) -> sqlx::Result<bool> {
    Ok(as_it_is(db).await?.0)
}

/// Whether the server is set up, and the number of its last change of access.
async fn as_it_is(db: &mut SqliteConnection) -> sqlx::Result<(bool, i64)> {
    sqlx::query_as("SELECT setup_done, access_change FROM server")
        .fetch_one(db)
        .await
}

impl Restores {
    pub fn new(settings: &Settings, keeper: Arc<Keeper>) -> Self {
        Self {
            settings: settings.clone(),
            keeper,
            progress: Mutex::default(),
            is_cancelled: AtomicBool::default(),
            has_lock: AtomicBool::default(),
            is_stopping: Arc::default(),
        }
    }

    fn work(&self) -> PathBuf {
        self.settings.folders.config.join(WORK)
    }

    /// Whether someone prepares a restore, waits for the answer, or has given it. Also in another
    /// process, such as `rustfin restore`. A check that was cancelled doesn't count, though it may still
    /// have the file lock.
    pub fn is_running(&self) -> bool {
        // Before the file lock: the check can end between the two.
        let is_ours = self.is_cancelled.load(SeqCst) && self.has_lock.load(SeqCst);
        let config = &self.settings.folders.config;
        let is_free = || {
            lock_file(config, LOCK)?
                .try_lock_shared()
                .map_err(io::Error::from)
        };
        is_decided(config) || (!is_ours && is_free().is_err())
    }

    async fn lock(&self) -> Result<File> {
        let config = &self.settings.folders.config;
        let lock = lock_file(config, LOCK)?;
        // `is_running` holds it for a moment too.
        for _ in 0..20 {
            match lock.try_lock() {
                Err(TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(25)).await
                }
                locked => {
                    locked?;
                    if is_decided(config) {
                        break;
                    }
                    return Ok(lock);
                }
            }
        }
        Err(refused(RUNNING))
    }

    /// Unpacks and checks a backup beside today's data, which stays as it is. `live`: none when the
    /// database of this machine is damaged.
    async fn prepare(
        &self,
        live: Option<&SqlitePool>,
        name: &str,
        clock: &Clock,
    ) -> Result<Pending> {
        hold(&self.settings.folders.config, "hold-lock").await;
        let lock = self.lock().await?;
        self.has_lock.store(true, SeqCst);
        let work = Undecided {
            folder: self.work(),
            is_decided: false,
            lock,
        };
        backup::new_folder(&work.folder)?;
        let prepared = self.prepare_in(work, live, name, clock).await;
        prepared.map_err(backup::in_short)
    }

    /// Applies the record to the prepared data as the next start will, to know whether an admin can sign in
    /// afterwards. `new` is a transaction that the caller takes back. `answer`: the number an admin
    /// confirmed, if they were asked already. Until then it is about a yes.
    async fn try_out(
        &self,
        new: &mut SqliteConnection,
        live: Option<Record>,
        backup: &Manifest,
        answer: Option<Option<i64>>,
    ) -> sqlx::Result<(Choice, bool)> {
        let choice = Choice::make(&self.keeper, live, backup, new).await?;
        let case = choice.case(answer.unwrap_or(Some(choice.change)));
        apply(new, &choice.record, case, backup.change).await?;
        Ok((choice, accounts::has_working_admin(new).await?))
    }

    async fn prepare_in(
        &self,
        mut work: Undecided,
        live: Option<&SqlitePool>,
        name: &str,
        clock: &Clock,
    ) -> Result<Pending> {
        let folders = &self.settings.folders;
        let database = work.folder.join(DATABASE);
        let backup = if name == REPLACED {
            let from = folders.config.join(REPLACED);
            let made: Manifest = read_json(&from.join(MANIFEST))
                .map_err(|_| refused("There is no replaced data."))?;
            let old = db::connect(&from.join(DATABASE)).await?;
            backup::copy_database(&old, &database).await?;
            old.close().await;
            fs::copy(from.join(SETTINGS), work.folder.join(SETTINGS))?;
            made
        } else {
            let archive = UntilStop {
                archive: backup::open_plain(&backup::find(folders, name)?)?,
                is_stopping: self.is_stopping.clone(),
                #[cfg(debug_assertions)]
                hold: folders.config.join("hold-unpacking"),
            };
            // The folder goes along: at a stop nobody waits here any more, and it must not be removed while
            // files are still being written in it.
            let unpack = spawn_blocking(move || {
                let unpacked = backup::unpack(archive, &work.folder);
                (work, unpacked)
            });
            let unpacked;
            (work, unpacked) = unpack.await?;
            unpacked?
        };
        step("unpacked");
        hold(&folders.config, "hold-check").await;
        let new = db::open_copy(&database).await?;
        backup::check_database(&new, &backup).await?;
        let taken = read_json(&work.folder.join(SETTINGS))?;
        edit_settings::with_taken(&self.settings.source, &taken)?;

        let (mut record, mut was_set_up, mut live_change) = (None, false, 0);
        if let Some(live) = live {
            let mut live = live.begin().await?;
            record = Some(Record::of(&mut live).await?);
            (was_set_up, live_change) = as_it_is(&mut live).await?;
        }
        let mut change = new.begin().await?;
        // Who had gone already when the backup was made: a record keeps their lines.
        let gone_before: Vec<String> = sqlx::query_scalar(
            "SELECT account_id FROM access_record WHERE account_id NOT IN (SELECT id FROM accounts)",
        )
        .fetch_all(&mut *change)
        .await?;
        let (choice, has_admin) = self.try_out(&mut change, record, &backup, None).await?;
        // The record also has people who went with an earlier restore, so it only counts when this machine
        // doesn't know better.
        let knows_all = was_set_up && choice.from == RecordFrom::ThisMachine;
        let lines = (!knows_all).then_some(&choice.record.accounts);
        let lines = lines.into_iter().flatten();
        let lines = lines.filter(|line| !gone_before.contains(&line.account_id));
        let (gone, gone_names) = gone(lines, live, &mut change).await?;
        change.rollback().await?;
        new.close().await;
        let has_record = choice.from != RecordFrom::Nowhere;
        let plan = Plan {
            id: db::random_id(),
            // From now, however long all of this took.
            answer_by: clock.now() + ANSWER_WITHIN,
            backup_made_at: backup.made_at,
            record_from: choice.from,
            record_at: has_record.then_some(choice.record.changed_at),
            asks: matches!(choice.from, RecordFrom::Copy | RecordFrom::Backup),
            gone,
            gone_names,
            recovery_command: (!has_admin).then(|| RECOVERY.to_owned()),
            type_again: [
                (backup.had_dns_token && !https::has_token(&folders.config))
                    .then_some(TypeAgain::DnsToken),
                (backup.had_tmdb_key && !tmdb::has_key(&folders.config))
                    .then_some(TypeAgain::TmdbKey),
            ]
            .into_iter()
            .flatten()
            .collect(),
        };
        step("prepared");
        Ok(Pending {
            plan,
            change: choice.change,
            was_set_up,
            live_change,
            backup,
            work,
        })
    }

    /// Writes the ready file. Returns the command to run afterwards, if no admin will be able to sign in.
    /// After an error nothing happens.
    async fn decide(
        &self,
        mut pending: Pending,
        live: Option<&SqlitePool>,
        nothing_revoked: bool,
        by: Option<(String, String)>,
        address: Option<IpAddr>,
    ) -> Result<Option<String>> {
        let decided = self.decide_on(&pending, live, nothing_revoked, by, address);
        let recovery = decided.await?;
        pending.work.is_decided = true;
        Ok(recovery)
    }

    async fn decide_on(
        &self,
        pending: &Pending,
        live: Option<&SqlitePool>,
        nothing_revoked: bool,
        by: Option<(String, String)>,
        address: Option<IpAddr>,
    ) -> Result<Option<String>> {
        // Setting up is a change too, so either that comes first and is seen here, or it finds the
        // ready file.
        let mut turn = match live {
            Some(live) => Some(db::change(live).await?),
            None => None,
        };
        if let Some(turn) = &mut turn
            && is_set_up(turn).await? != pending.was_set_up
        {
            return Err(refused(
                "Someone set the server up in the meantime, so nothing was restored. Sign in, then restore the backup from there.",
            ));
        }
        let is_confirmed = pending.plan.asks && nothing_revoked;
        let confirmed = is_confirmed.then_some(pending.change);
        // Again, because access can have changed since the question.
        let record = match &mut turn {
            Some(turn) => Some(Record::of(turn).await?),
            None => None,
        };
        let new = db::open_copy(&self.work().join(DATABASE)).await?;
        let mut change = new.begin().await?;
        let (_, has_admin) = self
            .try_out(&mut change, record, &pending.backup, Some(confirmed))
            .await?;
        change.rollback().await?;
        new.close().await;
        let ready = Ready {
            backup: pending.backup.clone(),
            confirmed,
            at: clock::now(),
            by,
            address,
        };
        step("before ready");
        replace(&self.work().join(READY), &serde_json::to_string(&ready)?)?;
        step("ready");
        Ok((!has_admin).then(|| RECOVERY.to_owned()))
    }

    pub async fn expire(&self, now: i64) {
        self.progress.lock().await.expire(now);
    }

    /// The server stops: nothing is unpacked any more, and nobody waits for a check.
    pub async fn stop(&self) {
        self.is_stopping.store(true, SeqCst);
        self.progress.lock().await.wake();
    }

    /// Stops the server once a restore is decided, here or by a command.
    pub async fn watch(&self, app: App) {
        loop {
            if is_decided(&self.settings.folders.config) {
                tracing::info!("restoring a backup: starting again");
                app.restart.send_replace(true);
                return;
            }
            self.expire(app.clock.now()).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

/// Who won't be there any more: how many, and the names this machine knows.
async fn gone(
    lines: impl Iterator<Item = &Line>,
    live: Option<&SqlitePool>,
    new: &mut SqliteConnection,
) -> sqlx::Result<(usize, Vec<String>)> {
    let mut all: HashMap<String, Option<String>> = HashMap::new();
    for line in lines {
        all.insert(line.account_id.clone(), None);
    }
    if let Some(live) = live {
        // As bytes: a name that can't be shown must not stop the way back.
        let named = sqlx::query_as("SELECT id, name FROM accounts");
        let named: Vec<(String, Vec<u8>)> = named.fetch_all(live).await?;
        let shown = |name: Vec<u8>| String::from_utf8_lossy(&name).into_owned();
        all.extend(named.into_iter().map(|(id, name)| (id, Some(shown(name)))));
    }
    let stay: Vec<String> = sqlx::query_scalar("SELECT id FROM accounts")
        .fetch_all(new)
        .await?;
    for id in stay {
        all.remove(&id);
    }
    let mut names: Vec<_> = all.values().flatten().cloned().collect();
    names.sort_unstable();
    Ok((all.len(), names))
}

/// Waits until nobody else has the lock.
async fn wait_for(lock: File, who: &str) -> Result<File> {
    if lock.try_lock().is_ok() {
        return Ok(lock);
    }
    tracing::info!("waiting for {who}");
    // A thread of its own: a command can stand still, and the server has to be able to stop all the same.
    let (done, locked) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(lock.lock().map(|()| lock));
    });
    Ok(locked.await??)
}

/// For a new password, inside its write: a restore that is decided takes the old data, and then neither the
/// new password nor the one before it works.
pub fn refuse_if_decided(config: &Path) -> Result<(), Failure> {
    if is_decided(config) {
        return Err(Failure::from(ErrorCode::Conflict)
            .message("A restore is about to happen. Try again once the server is back."));
    }
    Ok(())
}

/// At a start, before anything reads the database. It can be cut off anywhere. Returns whether the data was replaced: then the
/// program starts once more, with the settings that came along.
pub async fn finish(settings: &Settings) -> Result<bool> {
    let config = &settings.folders.config;
    let work = config.join(WORK);
    if !work.exists() {
        return Ok(false);
    }
    let lock = lock_file(config, LOCK)?;
    match lock.try_lock() {
        // A command prepares one right now. `watch` sees when it is decided.
        Err(TryLockError::WouldBlock) if !is_decided(config) => return Ok(false),
        // That command is about to end, or a second server on this folder is swapping the data. Never go
        // on from here: there can be no database at this moment, and a start would make an empty one.
        Err(TryLockError::WouldBlock) => {
            wait_for(lock, "another restore").await?;
            return Ok(true);
        }
        locked => locked?,
    }
    if !is_decided(config) {
        // An empty one is left when a restore that was done is cut off at the very end.
        if fs::read_dir(&work)?.next().is_some() {
            tracing::warn!("a restore was cut off before it was decided, so nothing has changed");
        }
        backup::remove_folder(&work)?;
        return Ok(false);
    }
    let in_use = lock_file(config, db::IN_USE)?;
    let _in_use = wait_for(in_use, "a rustfin command that uses the database").await?;
    let swap = work.join(SWAP);
    if !swap.exists() {
        match apply_ready(settings, &work).await {
            Ok(plan) => replace(&swap, &serde_json::to_string(&plan)?)?,
            Err(error) => {
                let error = format!("{error:#}");
                tracing::error!(error, "the restore failed, so nothing has changed");
                fs::remove_file(work.join(READY))?;
                backup::remove_folder(&work)?;
                return Ok(false);
            }
        }
        step("decided to swap");
    }
    swap_in(settings, &work)
        .context("can't put the restored data in place. Start again to go on")?;
    tracing::info!("the backup is restored");
    Ok(true)
}

/// Applies the newest access record to the new data. Nobody can change anything any more, so what the
/// record says now is the last word.
async fn apply_ready(settings: &Settings, work: &Path) -> Result<Swap> {
    let ready: Ready = read_json(&work.join(READY))?;
    let config = &settings.folders.config;
    let keeper = Keeper::new(&settings.folders);
    let mut swap = Swap {
        keep_old: false,
        old: None,
        record: keeper.own(),
    };
    let mut live = None;
    let mut dns_records = Vec::new();
    let mut folders: Vec<(String, String)> = Vec::new();
    let mut ratings = "[]".to_owned();
    if config.join(DATABASE).exists() {
        match db::open(config).await {
            Ok(db) => {
                let mut old = db.begin().await?;
                live = Some(Record::of(&mut old).await?);
                swap.record.clone_from(&live);
                swap.old = Some(Manifest::of(&mut old, ready.at).await?);
                swap.keep_old = is_set_up(&mut old).await?;
                dns_records = dns::all(&mut old).await?;
                let confirmed = "SELECT library_id, path FROM library_folders WHERE confirmed";
                folders = sqlx::query_as(confirmed).fetch_all(&mut *old).await?;
                let all = "SELECT json_group_array(json_array(id, library_id, key, age_rating,
                     (SELECT iif(count(DISTINCT tmdb_id) = 1, max(tmdb_id), NULL) FROM files WHERE title_id = titles.id)))
                     FROM titles WHERE series_id IS NULL";
                ratings = sqlx::query_scalar(all).fetch_one(&mut *old).await?;
                old.rollback().await?;
                db.close().await;
            }
            Err(error) if db::is_damaged(&error) => swap.keep_old = true,
            Err(error) => return Err(error),
        }
    }
    step("read the live data");
    if let Some(record) = &swap.record {
        // The next start only knows the ID of the server that takes this one's place.
        backup::clean_up(&settings.folders, &record.server);
    }
    let new = db::open_copy(&work.join(DATABASE)).await?;
    let mut change = new.begin().await?;
    let choice = Choice::make(&keeper, live, &ready.backup, &mut change).await?;
    let case = choice.case(ready.confirmed);
    apply(&mut change, &choice.record, case, ready.backup.change).await?;
    dns::put_back(&mut change, &dns_records).await?;
    confirm_folders(&mut change, &folders).await?;
    narrow_ratings(&mut change, &ratings).await?;
    // No backup has the pictures, and a rating can be missing now. The jobs have to get them again.
    sqlx::query(
        "UPDATE titles SET poster = NULL, poster_from = NULL, backdrop = NULL, backdrop_from = NULL,
             still = NULL, still_from = NULL, tmdb_at = NULL",
    )
    .execute(&mut *change)
    .await?;
    // Once, also when this is done again after a crash.
    sqlx::query(
        "INSERT INTO activity (at, what, by_id, by_name, address) SELECT ?1, ?2, ?3, ?4, ?5
         WHERE NOT EXISTS (SELECT 1 FROM activity WHERE at = ?1 AND what = ?2)",
    )
    .bind(ready.at)
    .bind(What::BackupRestored)
    .bind(ready.by.as_ref().map(|by| &by.0))
    .bind(ready.by.as_ref().map(|by| &by.1))
    .bind(ready.address.map(|address| address.to_string()))
    .execute(&mut *change)
    .await?;
    change.commit().await?;
    new.close().await;
    step("applied the record");
    Ok(swap)
}

/// Leaves only those folders of libraries confirmed that this machine had `before`, each for the same library.
/// Any other could be made up, to have the server hand out files that nobody put in a library.
async fn confirm_folders(
    db: &mut SqliteConnection,
    before: &[(String, String)],
) -> sqlx::Result<()> {
    sqlx::query("UPDATE library_folders SET confirmed = 0")
        .execute(&mut *db)
        .await?;
    for (library, path) in before {
        sqlx::query("UPDATE library_folders SET confirmed = 1 WHERE library_id = ? AND path = ?")
            .bind(library)
            .bind(path)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// Gives each title that this machine had only the age rating that both sides allow: none, so that nobody with a
/// rating cap sees it, if either has none, or else the higher one. `before` has the ID, library, key and rating of
/// every film and series here, and the ID at TMDb if the names of its files say one, as JSON.
async fn narrow_ratings(db: &mut SqliteConnection, before: &str) -> sqlx::Result<()> {
    for query in [
        "UPDATE titles SET age_rating = max(age_rating, was.rating)
         FROM (SELECT value ->> 0 AS id, value ->> 3 AS rating FROM json_each(?)) AS was
         WHERE titles.id = was.id",
        // The same film, found again under another ID, so not one that is here as it was. Nor do two films with
        // one name count, whose files say which is which. `max` leaves out what is none, so they are counted.
        "WITH was AS (SELECT value ->> 0 AS id, value ->> 1 AS library, value ->> 2 AS key, value ->> 3 AS rating,
                 value ->> 4 AS told FROM json_each(?)),
             again AS (SELECT t.id, iif(count(*) = count(was.rating), max(was.rating), NULL) AS rating
                 FROM titles t JOIN was ON was.library = t.library_id AND was.key = t.key
                 WHERE t.series_id IS NULL AND (t.id, t.key) NOT IN (SELECT id, key FROM was)
                     AND (was.told <> (SELECT iif(count(DISTINCT tmdb_id) = 1, max(tmdb_id), NULL) FROM files
                         WHERE title_id = t.id)) IS NOT TRUE
                 GROUP BY t.id)
         UPDATE titles SET age_rating = max(age_rating, again.rating) FROM again WHERE titles.id = again.id",
    ] {
        sqlx::query(query).bind(before).execute(&mut *db).await?;
    }
    Ok(())
}

/// Puts the new data in place and keeps the old. It can be cut off anywhere and begun again: each step
/// first looks whether it was done already.
fn swap_in(settings: &Settings, work: &Path) -> Result<()> {
    let config = &settings.folders.config;
    let swap: Swap = read_json(&work.join(SWAP))?;
    let (new, old) = (work.join(DATABASE), work.join(OLD));
    let sync = |folder: &Path| File::open(folder)?.sync_all();
    // While it is there, the database in the config folder is the one that goes.
    if new.exists() {
        if swap.keep_old {
            if !old.exists() {
                backup::new_folder(&old)?;
            }
            if !old.join(SETTINGS).exists() {
                let moving = edit_settings::moving(&settings.source).unwrap_or_default();
                replace(&old.join(SETTINGS), &serde_json::to_string(&moving)?)?;
            }
            if let Some(manifest) = &swap.old {
                replace(&old.join(MANIFEST), &serde_json::to_string(manifest)?)?;
            }
            if let Some(record) = &swap.record {
                replace(&old.join(record::FILE), &record.text())?;
            }
        }
        step("saved the old settings");
        // Its side files belong to it, and must never meet the new one. It goes first, so that nobody can
        // open it without them.
        for ending in ["", "-wal", "-shm"] {
            let name = format!("{DATABASE}{ending}");
            let from = config.join(&name);
            if swap.keep_old {
                match fs::rename(&from, old.join(&name)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    moved => moved?,
                }
            } else {
                backup::remove_file(&from)?;
            }
            if ending.is_empty() {
                step("moved the old database away");
            }
        }
        if swap.keep_old {
            sync(&old)?;
            sync(work)?;
        }
        sync(config)?;
        step("moved the old data away");
        let taken = read_json(&work.join(SETTINGS))?;
        let write = || {
            let text = edit_settings::with_taken(&settings.source, &taken)?;
            Ok(replace(&settings.source.file, &text)?)
        };
        let written: Result<()> = write();
        if let Err(error) = written {
            use io::ErrorKind::{QuotaExceeded, StorageFull};
            let kind = error.downcast_ref().map(io::Error::kind);
            // That can be put right, and then a start goes on from here.
            ensure!(
                !matches!(kind, Some(QuotaExceeded | StorageFull)),
                "there is no room to write {}",
                settings.source.file.display()
            );
            // Not the error: it can repeat what is in the file.
            tracing::warn!(
                "the settings from the backup can't be written to the settings file, so it stays as it is"
            );
        }
        step("changed the settings");
        fs::rename(&new, config.join(DATABASE))?;
        sync(config)?;
        step("moved the new data in");
    }
    if old.exists() {
        let replaced = config.join(REPLACED);
        backup::remove_folder(&replaced)
            .with_context(|| format!("can't remove {}", replaced.display()))?;
        step("removed the older data");
        fs::rename(&old, &replaced)?;
        sync(config)?;
    }
    step("kept the old data");
    // `swap.json` goes last: without it, a start would say that nothing has changed.
    for name in [READY, SETTINGS, MANIFEST] {
        backup::remove_file(&work.join(name))?;
    }
    sync(work)?;
    step("cleaned up");
    Ok(backup::remove_folder(work)?)
}

/// `rustfin restore`.
#[tokio::main(flavor = "current_thread")]
pub async fn restore_by_command(settings: Settings, name: String) -> Result<()> {
    let live = match db::open_existing(&settings.folders.config).await {
        Ok(db) => Some(db),
        Err(error) if db::is_damaged(&error) => {
            println!(
                "The database of this server is damaged. It is kept, and the backup takes its place."
            );
            None
        }
        Err(error) => return Err(error),
    };
    let restores = Restores::new(&settings, Arc::new(Keeper::new(&settings.folders)));
    let pending = restores
        .prepare(live.as_deref(), &name, &Clock::default())
        .await?;
    let question = describe(&pending.plan);
    println!("{question}");
    let Some(answer) = read_answer() else {
        bail!("no answer in 15 minutes, so nothing was restored");
    };
    let is_yes = answer == "yes";
    if !is_yes && !(pending.plan.asks && answer == "no") {
        println!("Nothing was restored.");
        return Ok(());
    }
    let recovery = restores
        .decide(pending, live.as_deref(), is_yes, None, None)
        .await?;
    println!(
        "The backup is ready. A running server starts again with it within a few seconds, or once a backup that it is making is done. One that is off takes it at its next start."
    );
    if let Some(command) = recovery {
        println!("No admin can sign in then. Once it is back, run: {command}");
    }
    Ok(())
}

fn describe(plan: &Plan) -> String {
    let show = |at| format!("{} UTC", clock::show(at));
    let mut lines = vec![format!(
        "This backup is from {}. Restoring it signs everyone out and ends every invite and reset link.",
        show(plan.backup_made_at)
    )];
    if plan.gone > 0 {
        let names = plan.gone_names.join(", ");
        let names = if names.is_empty() {
            names
        } else {
            format!(": {names}")
        };
        lines.push(format!(
            "Accounts that will be gone, because they are not in it: {}{names}",
            plan.gone
        ));
    }
    if plan.recovery_command.is_some() {
        lines.push(format!(
            "No admin will be able to sign in. Afterwards, run: {RECOVERY}"
        ));
    }
    for again in &plan.type_again {
        lines.push(match again {
            TypeAgain::DnsToken => "The server of this backup had HTTPS with a token for its domain's DNS, which is never in a backup. To have HTTPS here, run afterwards: rustfin https".to_owned(),
            TypeAgain::TmdbKey => "The server of this backup had a key for TMDb, which is never in a backup. To go on getting descriptions and pictures of films, type it in again afterwards.".to_owned(),
        });
    }
    match (plan.asks, plan.record_at) {
        (true, Some(at)) => {
            lines.push(format!(
                "The newest list of who may do what is from {}. Every API key is revoked. If anyone was removed, or anything was taken away after that, this server doesn't know.",
                show(at)
            ));
            lines.push("Type yes if nothing was, and no to restore with every account off until you allow it. Anything else stops here.".to_owned());
        }
        (_, None) => {
            lines.push("There is no list of who may do what now, so every account is off until you allow it, and every API key is revoked.".to_owned());
            lines.push("Type yes to restore. Anything else stops here.".to_owned());
        }
        _ => lines.push("Type yes to restore. Anything else stops here.".to_owned()),
    }
    lines.join("\n")
}

/// One line from the console. None: nobody typed one in time.
fn read_answer() -> Option<String> {
    let (typed, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().lock().read_line(&mut line);
        let _ = typed.send(line.trim().to_lowercase());
    });
    let limit = Duration::from_millis(ANSWER_WITHIN as u64);
    answer.recv_timeout(limit).ok()
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(prepare, cancel))
        .routes(routes!(start))
}

const CANT_USE: &str = "This backup can't be restored: it is damaged, or not a backup of Rustfin. Nothing has changed. The server's log says more.";

/// How far a check is.
#[derive(Serialize, ToSchema)]
pub struct PreparedRestore {
    /// None: it is still being checked. Ask again for the same backup.
    plan: Option<Plan>,
}

/// Whether an app can have made this up. Not too short, or two of them would have the same.
fn check_attempt(attempt: &str) -> Result<(), Failure> {
    let is_plain = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    if (16..=64).contains(&attempt.len()) && attempt.bytes().all(is_plain) {
        return Ok(());
    }
    Err(accounts::wrong_input(
        "An attempt is 16 to 64 letters, digits, - or _.",
    ))
}

/// Checks a backup and says what restoring it would do, for the setup page and for admins. Whoever asks
/// for the same one again joins the check, or gets the same plan if that is still right. `is_setup`: the
/// caller only had the setup code, which counts for nothing once the server is set up.
pub async fn prepare_for(
    app: &App,
    attempt: String,
    name: String,
    is_setup: bool,
) -> Result<Json<PreparedRestore>, Failure> {
    check_attempt(&attempt)?;
    let restores = &app.restores;
    let mut ended: Option<watch::Receiver<Answer>> = None;
    let mut is_late = false;
    let until = Instant::now() + SAY_AFTER;
    loop {
        if restores.is_stopping.load(SeqCst) {
            return Err(stopping());
        }
        let mut locked = restores.progress.lock().await;
        let progress = &mut *locked;
        // Each time: it can happen while this waits for a cancelled check to end. Under the lock, or it
        // could still be put beside an admin's below.
        if is_setup && is_set_up(&mut *app.db.acquire().await?).await? {
            return Err(Failure::from(ErrorCode::Conflict).message(ALREADY_SET_UP));
        }
        if !is_setup {
            // There is an admin, so whoever only had the setup code can't restore any more.
            progress.attempts.retain(|_, is| !is.is_setup);
        }
        progress.expire(app.clock.now());
        // Under the lock, or a check that ends right now could take us for someone who still listens.
        let answer = ended.take().and_then(|ended| ended.borrow().clone());
        if progress.cancelled.contains(&attempt) {
            return Err(Failure::from(ErrorCode::Conflict)
                .message("The restore was cancelled. Nothing has changed."));
        }
        if let Some(answer) = answer {
            return answer.map(|plan| Json(PreparedRestore { plan: Some(plan) }));
        }
        if is_late {
            return Ok(Json(PreparedRestore { plan: None }));
        }
        if let Some(Stage::Waits { name: is, pending }) = &progress.stage {
            let (is_set_up, change) = as_it_is(&mut *app.db.acquire().await?).await?;
            // One from before the server was set up can never be started. And one from before a change of
            // access may not say who will be gone.
            if is_set_up != pending.was_set_up || (*is == name && change != pending.live_change) {
                progress.end();
            }
        }
        if matches!(progress.stage, Some(Stage::Refused { .. })) {
            // Only for whoever asked then. The file can have been put right since.
            let has_asked = progress.attempts.contains_key(&attempt);
            if let Some(Stage::Refused { name: is, failure }) = progress.end()
                && is == name
                && has_asked
            {
                return Err(failure);
            }
        }
        match &progress.stage {
            Some(Stage::Waits { name: is, .. } | Stage::Checks { name: is, .. }) if *is != name => {
                return Err(Failure::from(ErrorCode::Conflict).message(RUNNING));
            }
            None => {
                let folders = &restores.settings.folders;
                let is_there = match &*name {
                    REPLACED => folders.config.join(REPLACED).join(MANIFEST).exists(),
                    name => backup::find(folders, name).is_ok(),
                };
                if !is_there {
                    return Err(backup::no_backup());
                }
                // Whoever waited for this backup gets this check too.
                progress.attempts.retain(|_, is| is.backup == name);
            }
            _ => {}
        }
        let is_full = progress.attempts.len() >= ATTEMPTS;
        if is_full && !progress.attempts.contains_key(&attempt) {
            return Err(Failure::from(ErrorCode::Conflict).message(TOO_MANY));
        }
        let backup = name.clone();
        let wanted = Wanted { backup, is_setup };
        progress.attempts.insert(attempt.clone(), wanted);
        let wait_for = match &mut progress.stage {
            Some(Stage::Waits { pending, .. }) => {
                let plan = Some(pending.plan.clone());
                return Ok(Json(PreparedRestore { plan }));
            }
            Some(Stage::Checks { ended, .. } | Stage::Cancelled { ended }) => ended,
            stage => {
                restores.has_lock.store(false, SeqCst);
                // Its own task, so a visitor who leaves can't stop it halfway.
                tokio::spawn(check(app.clone(), name.clone(), is_setup));
                let begun = stage.insert(Stage::Checks {
                    name: name.clone(),
                    ended: Ended::default(),
                });
                let Stage::Checks { ended, .. } = begun else {
                    unreachable!("it was put there a moment ago");
                };
                ended
            }
        };
        let ended = ended.insert(wait_for.subscribe());
        drop(locked);
        is_late = timeout_at(until, ended.changed()).await.is_err();
    }
}

fn stopping() -> Failure {
    Failure::from(ErrorCode::ServiceUnavailable)
        .message("The server is stopping. Ask again once it is back.")
}

async fn check(app: App, name: String, is_setup: bool) {
    let preparing = tokio::spawn({
        let (app, name) = (app.clone(), name.clone());
        async move {
            let prepared = app.restores.prepare(Some(&app.db), &name, &app.clock);
            let prepared = prepared.await;
            let pending = prepared.map_err(|error| {
                // Then the backup isn't to blame.
                if app.restores.is_stopping.load(SeqCst) {
                    return stopping();
                }
                backup::failed(error, CANT_USE)
            })?;
            if is_setup {
                // Someone can have begun to set the server up before the file lock was taken. This waits for
                // their write. Whoever begins after it finds the lock.
                let mut turn = db::change(&app.db).await?;
                let is_too_late = is_set_up(&mut turn).await?;
                turn.rollback().await?;
                if is_too_late {
                    return Ok(None);
                }
            }
            Ok::<_, Failure>(Some(pending))
        }
    });
    // A fault of ours must not hold everything until the next start.
    let prepared = preparing.await;
    let prepared = prepared.unwrap_or_else(|_| Err(ErrorCode::InternalServerError.into()));
    let restores = &app.restores;
    let progress = &mut *restores.progress.lock().await;
    let Some(Stage::Checks { ended, .. }) = progress.stage.take() else {
        drop(prepared);
        // Only now, when the file lock is free.
        restores.is_cancelled.store(false, SeqCst);
        return;
    };
    let answer = match prepared {
        // Whoever waits looks again, and hears that the server is set up.
        Ok(None) => {
            progress.end();
            return;
        }
        Ok(Some(pending)) => {
            let plan = pending.plan.clone();
            let pending = Box::new(pending);
            progress.stage = Some(Stage::Waits { name, pending });
            Ok(plan)
        }
        Err(failure) => {
            if ended.receiver_count() == 0 {
                let failure = failure.clone();
                progress.stage = Some(Stage::Refused { name, failure });
            } else {
                progress.end();
            }
            Err(failure)
        }
    };
    ended.send_replace(Some(answer));
}

/// What the last page says.
#[derive(Serialize, ToSchema)]
pub struct RestoreStarted {
    /// Run this on the server's machine once it is back, because no admin can sign in. None: one can,
    /// unless a newer access record arrives in the backups folder before the server is back: then every
    /// account is off, and `rustfin recover-admin <name>` helps.
    recovery_command: Option<String>,
}

/// Which prepared restore to start.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreAnswer {
    /// The `id` of the plan.
    #[schema(max_length = 64)]
    pub id: String,
    /// When the plan `asks`: whether nobody was removed and nothing was taken away since its `record_at`.
    pub nothing_revoked: Option<bool>,
}

pub async fn start_for(
    app: &App,
    answer: RestoreAnswer,
    by: Option<(String, String)>,
    address: IpAddr,
) -> Result<Json<RestoreStarted>, Failure> {
    // Its own task, so a visitor who leaves can't stop it halfway.
    let started = tokio::spawn(start_now(app.clone(), answer, by, address));
    let started = started.await;
    started.unwrap_or_else(|_| Err(ErrorCode::InternalServerError.into()))
}

async fn start_now(
    app: App,
    answer: RestoreAnswer,
    by: Option<(String, String)>,
    address: IpAddr,
) -> Result<Json<RestoreStarted>, Failure> {
    let restores = &app.restores;
    // Until it is decided, so that a second click waits here.
    let mut progress = restores.progress.lock().await;
    progress.expire(app.clock.now());
    let asks = match &progress.stage {
        Some(Stage::Waits { pending, .. }) if pending.plan.id == answer.id => pending.plan.asks,
        // The second click.
        _ if is_decided(&restores.settings.folders.config) => {
            return Err(running_already());
        }
        _ => {
            return Err(Failure::from(ErrorCode::Conflict).message(
                "This restore was cancelled or checked again, or it waited longer than 15 minutes. Start again.",
            ));
        }
    };
    if asks && answer.nothing_revoked.is_none() {
        return Err(accounts::wrong_input(
            "Say whether nothing was revoked since the date of the access record.",
        ));
    }
    let Some(Stage::Waits { pending, .. }) = progress.end() else {
        return Err(ErrorCode::InternalServerError.into());
    };
    let is_confirmed = answer.nothing_revoked == Some(true);
    let decided = restores.decide(*pending, Some(&app.db), is_confirmed, by, Some(address));
    let recovery_command = decided.await.map_err(|error| {
        backup::failed(
            error,
            "The restore can't be started. Nothing has changed. The server's log says more.",
        )
    })?;
    Ok(Json(RestoreStarted { recovery_command }))
}

fn running_already() -> Failure {
    Failure::from(ErrorCode::Conflict).message("The restore is running already.")
}

/// Ends one attempt, or without one the restore that this server checks or that waits for an answer here,
/// for everyone who wants it.
pub async fn cancel_for(app: &App, attempt: Option<String>) -> Result<StatusCode, Failure> {
    if let Some(attempt) = &attempt {
        check_attempt(attempt)?;
    }
    let restores = &app.restores;
    let mut progress = restores.progress.lock().await;
    let Progress {
        stage,
        attempts,
        cancelled,
    } = &mut *progress;
    if let Some(attempt) = &attempt {
        attempts.remove(attempt);
        // Also one that never asked: its question can still be on the way.
        remember(cancelled, attempt.clone());
    }
    // Whatever the stage says: someone can have asked again since the start.
    if is_decided(&restores.settings.folders.config) {
        return Err(running_already());
    }
    if attempt.is_none() {
        // Nothing is there, or it was cancelled already, and nobody waits to start their own.
        if matches!(stage, None | Some(Stage::Cancelled { .. })) && attempts.is_empty() {
            return Err(
                Failure::from(ErrorCode::Conflict).message("No restore waits for an answer here.")
            );
        }
        for (attempt, _) in attempts.drain() {
            remember(cancelled, attempt);
        }
    }
    if attempts.is_empty() {
        *stage = match stage.take() {
            Some(Stage::Checks { ended, .. } | Stage::Cancelled { ended }) => {
                restores.is_cancelled.store(true, SeqCst);
                Some(Stage::Cancelled { ended })
            }
            Some(Stage::Waits { .. } | Stage::Refused { .. }) | None => None,
        };
    }
    // Whoever was cancelled hears it now.
    progress.wake();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct RestoreChoice {
    /// A random ID that the app makes up for each try, and sends again each time it asks again.
    #[schema(pattern = "^[A-Za-z0-9_-]{16,64}$")]
    attempt: String,
    /// The `name` of a backup in the list.
    #[schema(max_length = 255)]
    backup: String,
}

/// Prepare a restore: checks the backup beside today's data, and says what restoring it would do. It
/// changes nothing. For admins, after their own password.
///
/// A large backup takes minutes. When the check isn't done after 20 seconds, `plan` is `null`: ask again
/// with the same `attempt` and `backup`, which goes on with the same check. If that failed in between, you
/// hear it then. Once there is a plan, asking again gives the same one, or checks again if someone's access
/// on this server changed since. Another attempt for the same backup joins too. Then call `startRestore` or
/// `cancelRestore` within 15 minutes. Cancelling also works during the check. A cancelled attempt is refused
/// from then on: the server remembers the last 100, until it stops. A new one waits until the cancelled
/// check has ended, and until then `plan` is `null` too. At most 100 can want one restore at a time.
#[utoipa::path(
    post,
    path = "/restore",
    operation_id = "prepareRestore",
    request_body = RestoreChoice,
    responses(
        (status = 200, description = "What it would do, or that it is still being checked", body = PreparedRestore),
        (status = 404, description = "No such backup", body = ApiError),
        (status = 409, description = "The backup can't be used, another restore is running, this one was cancelled, or too many attempts want it", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn prepare(
    _by: ConfirmedAdmin,
    State(app): State<App>,
    Input(sent): Input<RestoreChoice>,
) -> Result<Json<PreparedRestore>, Failure> {
    prepare_for(&app, sent.attempt, sent.backup, false).await
}

/// Restore the prepared backup. For admins, after their own password.
///
/// The server stops within seconds, puts the backup in place and is back by itself. If a backup is being
/// made, it finishes that first, and answers nobody meanwhile. Everyone is signed out, and every link has
/// ended. What was replaced is in the list of backups until the next restore.
#[utoipa::path(
    post,
    path = "/restore/start",
    operation_id = "startRestore",
    request_body = RestoreAnswer,
    responses(
        (status = 200, description = "It starts", body = RestoreStarted),
        (status = 409, description = "It was cancelled, waited too long, or is running already", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn start(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(sent): Input<RestoreAnswer>,
) -> Result<Json<RestoreStarted>, Failure> {
    let who = (by.account.id.clone(), by.account.name.clone());
    start_for(&app, sent, Some(who), by.session.address).await
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Which {
    /// The `attempt` of `prepareRestore`. None: the restore ends for everyone who wants it.
    #[param(pattern = "^[A-Za-z0-9_-]{16,64}$")]
    attempt: Option<String>,
}

/// Cancel a restore, also while the backup is still being checked. For admins, after their own password.
///
/// With an `attempt` only that one ends, now or when it only arrives later. A restore that another attempt
/// wants too goes on.
#[utoipa::path(
    delete,
    path = "/restore",
    operation_id = "cancelRestore",
    params(Which),
    responses(
        (status = 204, description = "Cancelled. With an `attempt` also when there was nothing to cancel"),
        (status = 409, description = "The restore has started already. Without an `attempt` also: there is none to cancel here", body = ApiError),
        (status = 422, description = "Not an `attempt`", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn cancel(
    _by: ConfirmedAdmin,
    State(app): State<App>,
    Query(which): Query<Which>,
) -> Result<StatusCode, Failure> {
    cancel_for(&app, which.attempt).await
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        settings::Http,
        testing::{ADMIN_PASSWORD, Answer, PASSWORD, TestServer, choice},
        titles,
    };

    const NEW_PASSWORD: &str = "nine red kites over the hill";

    /// A server with every kind of access: alex is an admin with a PIN, and sam has all else.
    struct Full {
        server: TestServer,
        admin: String,
        ids: HashMap<&'static str, String>,
        sams_key: String,
        alexs_key: String,
    }

    impl Full {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let sam = server.add(&admin, "sam", "regular").await;
            let home = server.add_household(&admin, "home").await;
            let films = server.add_library(&admin, "Films").await;
            let shows = server.add_library(&admin, "Shows").await;
            let access =
                json!({"household_id": home, "libraries": [films, shows], "rating_cap": 16});
            server.change(&admin, &sam, access).await;
            let token = server.sign_in("sam", PASSWORD).await;
            for (token, pin) in [(&token, "2580"), (&admin, "271828")] {
                let answer = server
                    .ask(token, "POST /v1/me/pin", json!({"pin": pin}))
                    .await;
                assert_eq!(answer.status, 204);
            }
            let (sams_key, key) = server.add_key(&token).await;
            let (alexs_key, _) = server.add_key(&admin).await;
            let alex = server.ask(&admin, "GET /v1/me", Value::Null).await.body;
            let alex = alex["account"]["id"].as_str().unwrap().to_owned();
            let ids = [
                ("alex", alex),
                ("sam", sam),
                ("home", home),
                ("films", films),
                ("shows", shows),
                ("key", key),
            ];
            Self {
                server,
                admin,
                ids: ids.into(),
                sams_key,
                alexs_key,
            }
        }

        async fn ask(&self, what: &str, body: Value) -> Answer {
            let answer = self.server.ask(&self.admin, what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            answer
        }

        async fn change_sam(&self, new: Value) {
            self.server.change(&self.admin, &self.ids["sam"], new).await;
        }

        /// Restores with the admin's routes and starts again. Returns the plan and the last answer.
        async fn restore(&mut self, name: &str, nothing_revoked: Value) -> (Value, Value) {
            let plan = self.ask("POST /v1/restore", choice(name)).await.body["plan"].take();
            let answer = json!({"id": plan["id"], "nothing_revoked": nothing_revoked});
            let started = self.ask("POST /v1/restore/start", answer).await.body;
            self.server.start_again().await;
            (plan, started)
        }
    }

    async fn status(server: &TestServer, token: &str) -> u16 {
        server.ask(token, "GET /v1/me", Value::Null).await.status
    }

    async fn line(db: &mut SqliteConnection, id: &str) -> Line {
        let line = sqlx::query_as("SELECT * FROM access_now WHERE account_id = ?");
        line.bind(id).fetch_one(db).await.unwrap()
    }

    /// By name: why each account is off, and whether it was removed after the backup.
    async fn off(server: &TestServer) -> Value {
        let accounts: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, (SELECT json_group_array(reason ORDER BY reason) FROM account_off
                 WHERE account_id = id) FROM accounts ORDER BY name",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        let read = |(name, off): (String, String)| (name, serde_json::from_str(&off).unwrap());
        Value::Object(accounts.into_iter().map(read).collect())
    }

    /// Changes one column of someone's line in the record at a time. A column that a restore doesn't
    /// apply changes nothing, and a new one isn't in the list below.
    #[tokio::test]
    async fn every_column_of_the_record_counts() {
        let full = Full::new().await;
        let db = &full.server.app.db;
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('access_record')")
                .fetch_all(db)
                .await
                .unwrap();
        assert_eq!(columns.len(), 10);
        for column in columns {
            let mut change = db.begin().await.unwrap();
            let id = &full.ids[if column == "role" { "alex" } else { "sam" }];
            let before = line(&mut change, id).await;
            let mut record = Record::of(&mut change).await.unwrap();
            let backup_change = record.change;
            record.change += 1;
            let wanted = record
                .accounts
                .iter_mut()
                .find(|l| l.account_id == *id)
                .unwrap();
            let mut expected = before.clone();
            match &*column {
                "account_id" => {
                    wanted.account_id = db::random_id();
                    expected.off = vec![Reason::RestoreReview];
                    expected.api_keys.clear();
                    expected.pin_stamp = Some("lost".to_owned());
                    expected.was_removed = true;
                }
                "off" => {
                    wanted.off = vec![Reason::SwitchedOff];
                    expected.off = vec![Reason::SwitchedOff];
                }
                "role" => {
                    wanted.role = "regular".to_owned();
                    wanted.libraries = vec![full.ids["films"].clone(), db::random_id()];
                    expected.role = "regular".to_owned();
                    expected.libraries = vec![full.ids["films"].clone()];
                }
                "libraries" => {
                    wanted.libraries = vec![full.ids["films"].clone()];
                    expected.libraries = wanted.libraries.clone();
                }
                "rating_cap" => {
                    wanted.rating_cap = Some(12);
                    expected.rating_cap = Some(12);
                }
                "password_stamp" => {
                    wanted.password_stamp = Some("another".to_owned());
                    expected.off = vec![Reason::NeedsPassword];
                }
                "api_keys" => {
                    wanted.api_keys.clear();
                    expected.api_keys.clear();
                }
                "household_id" => {
                    wanted.household_id = None;
                    expected.household_id = None;
                }
                "pin_stamp" => {
                    wanted.pin_stamp = Some("another".to_owned());
                    expected.pin_stamp = Some("lost".to_owned());
                }
                "was_removed" => {
                    wanted.was_removed = true;
                    expected.was_removed = true;
                }
                other => panic!("a restore doesn't apply {other}"),
            }
            apply(&mut change, &record, Case::Own, backup_change)
                .await
                .unwrap();
            assert_eq!(line(&mut change, id).await, expected, "{column}");
            // And applying it is no change to the record.
            let after = Record::of(&mut change).await.unwrap();
            assert_eq!(after.change, record.change);
            assert_eq!(after.changed_at, record.changed_at);
            record
                .accounts
                .sort_by(|a, b| a.account_id.cmp(&b.account_id));
            assert_eq!(after.accounts, record.accounts, "{column}");
            // Dropping it would undo it a little later, in the way of the next one.
            change.rollback().await.unwrap();
        }
    }

    /// The other way around: what someone got after the backup doesn't come with it.
    #[tokio::test]
    async fn the_record_never_gives_more_than_the_backup() {
        let full = Full::new().await;
        let films = full.ids["films"].clone();
        full.change_sam(json!({"libraries": [films], "rating_cap": 6, "household_id": null}))
            .await;
        let off = format!("POST /v1/accounts/{}/switch-off", full.ids["sam"]);
        full.ask(&off, Value::Null).await;
        let mut change = full.server.app.db.begin().await.unwrap();
        let before = line(&mut change, &full.ids["sam"]).await;
        for role in ["regular", "admin"] {
            let mut record = Record::of(&mut change).await.unwrap();
            let sam = record
                .accounts
                .iter_mut()
                .find(|l| l.account_id == full.ids["sam"])
                .unwrap();
            sam.role = role.to_owned();
            sam.off.clear();
            sam.rating_cap = (role == "regular").then_some(18);
            sam.household_id = Some(full.ids["home"].clone());
            sam.api_keys.push(db::random_id());
            let all = sqlx::query_scalar("SELECT id FROM libraries ORDER BY id");
            sam.libraries = all.fetch_all(&mut *change).await.unwrap();
            let number = record.change;
            apply(&mut change, &record, Case::Own, number)
                .await
                .unwrap();
            assert_eq!(line(&mut change, &full.ids["sam"]).await, before, "{role}");
        }
    }

    #[tokio::test]
    async fn what_was_taken_away_after_the_backup_stays_away_also_after_two_restores() {
        let mut full = Full::new().await;
        full.server
            .app
            .record
            .save(&full.server.app.db)
            .await
            .unwrap();
        let first = full.server.back_up().await;
        let link = full.ask("POST /v1/invites", json!({})).await.body;
        let secret = link["path"]
            .as_str()
            .unwrap()
            .split_once('#')
            .unwrap()
            .1
            .to_owned();
        full.server
            .add_title(&full.ids["films"], "film", None, b"film")
            .await;
        let film = json!({"title_id": "film", "on_chromecast": true});
        let film = full.ask("POST /v1/me/playback", film).await.body;
        let pass = format!("GET {}", film["address"].as_str().unwrap());
        assert_eq!(
            full.server.ask_with(&pass, Value::Null, &[]).await.status,
            200
        );
        full.server.add(&full.admin, "robin", "regular").await;
        let second = full.server.back_up().await;

        let films = json!([full.ids["films"]]);
        full.change_sam(json!({"libraries": films, "rating_cap": 12}))
            .await;
        let sam = full.server.sign_in("sam", PASSWORD).await;
        let answer = full
            .server
            .ask(&sam, "POST /v1/me/pin", json!({"pin": "1470"}))
            .await;
        assert_eq!(answer.status, 204);
        let remove = format!("DELETE /v1/me/api-keys/{}", full.ids["key"]);
        assert_eq!(
            full.server.ask(&sam, &remove, Value::Null).await.status,
            204
        );
        let changes = Record::of(&mut full.server.app.db.acquire().await.unwrap())
            .await
            .unwrap();

        // The wrong one, without robin. Then the right one, with robin, who was never removed.
        for (backup, gone, everyone) in [
            (
                &first,
                json!(["robin"]),
                json!({"alex": [], "home": [], "sam": []}),
            ),
            (
                &second,
                json!([]),
                json!({"alex": [], "home": [], "robin": [], "sam": []}),
            ),
            (
                &first,
                json!(["robin"]),
                json!({"alex": [], "home": [], "sam": []}),
            ),
        ] {
            let (plan, started) = full.restore(backup, Value::Null).await;
            assert_eq!(
                (&plan["asks"], &plan["record_from"]),
                (&json!(false), &json!("this_machine"))
            );
            assert_eq!(plan["gone_names"], gone);
            assert_eq!(plan["gone"], gone.as_array().unwrap().len());
            assert_eq!(plan["recovery_command"], Value::Null);
            assert_eq!(started, json!({"recovery_command": null}));
            let server = &full.server;
            assert_eq!(off(server).await, everyone);
            let record = Record::of(&mut server.app.db.acquire().await.unwrap())
                .await
                .unwrap();
            assert!(record == changes, "a restore changed the record");
            assert!(server.app.record.own().unwrap() == changes);

            assert_eq!(
                (
                    status(server, &full.admin).await,
                    status(server, &sam).await
                ),
                (401, 401)
            );
            assert_eq!(status(server, &full.sams_key).await, 401);
            assert_eq!(status(server, &full.alexs_key).await, 200);
            let playbacks = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM playbacks");
            assert_eq!(playbacks.fetch_one(&server.app.db).await.unwrap(), 0);
            assert_eq!(server.ask_with(&pass, Value::Null, &[]).await.status, 404);
            let sent = json!({"secret": secret});
            assert_eq!(
                server
                    .ask_with("POST /v1/check-link", sent, &[])
                    .await
                    .status,
                404
            );
            let token = server.sign_in("sam", PASSWORD).await;
            let me = server.ask(&token, "GET /v1/me", Value::Null).await.body;
            assert_eq!(me["account"]["libraries"], films);
            assert_eq!(me["account"]["rating_cap"], 12);
            assert_eq!(
                (&me["account"]["has_pin"], &me["account"]["needs_new_pin"]),
                (&json!(false), &json!(true))
            );

            // Neither the old PIN nor nothing at all opens the profile: only the password does.
            let mut tv = server.tv("home").await;
            for (sent, code) in [
                (json!({}), "secret_needed"),
                (json!({"pin": "2580"}), "pin_off"),
                (json!({"pin": "1470"}), "pin_off"),
            ] {
                let answer = server.switch(&mut tv, &full.ids["sam"], sent).await;
                assert_eq!(answer.body["error"], code);
            }
            let sent = json!({"password": PASSWORD});
            assert_eq!(
                server.switch(&mut tv, &full.ids["sam"], sent).await.status,
                200
            );
            full.admin = server.admin().await;
        }
        // A new PIN ends that.
        let sam = full.server.sign_in("sam", PASSWORD).await;
        full.server
            .ask(&sam, "POST /v1/me/pin", json!({"pin": "3691"}))
            .await;
        let list = full
            .ask("GET /v1/restored-accounts", Value::Null)
            .await
            .body;
        assert_eq!(list, json!([]));
    }

    #[tokio::test]
    async fn passwords_admins_and_people_removed_since() {
        let mut full = Full::new().await;
        full.server.add(&full.admin, "robin", "admin").await;
        let kim = full.server.add(&full.admin, "kim", "admin").await;
        let backup = full.server.back_up().await;
        let sam = full.server.sign_in("sam", PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": NEW_PASSWORD});
        full.server.ask(&sam, "POST /v1/me/password", new).await;
        let list = full.ask("GET /v1/accounts", Value::Null).await.body;
        let robin = list
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "robin")
            .unwrap()["id"]
            .clone();
        let robin = robin.as_str().unwrap().to_owned();
        full.server
            .change(&full.admin, &robin, json!({"role": "regular"}))
            .await;
        full.ask(&format!("DELETE /v1/accounts/{kim}"), Value::Null)
            .await;

        full.restore(&backup, Value::Null).await;
        full.admin = full.server.admin().await;
        let expected = json!({"alex": [], "home": [], "kim": ["restore_review"], "robin": [],
            "sam": ["needs_password"]});
        assert_eq!(off(&full.server).await, expected);
        let token = full.server.sign_in("robin", ADMIN_PASSWORD).await;
        let me = full
            .server
            .ask(&token, "GET /v1/me", Value::Null)
            .await
            .body;
        assert_eq!(
            (&me["account"]["role"], &me["account"]["libraries"]),
            (&json!("regular"), &json!([]))
        );

        let list = full
            .ask("GET /v1/restored-accounts", Value::Null)
            .await
            .body;
        let short = |list: &Value| -> Vec<(String, bool)> {
            let one = |a: &Value| {
                (
                    a["name"].as_str().unwrap().to_owned(),
                    a["removed_after_backup"] == true,
                )
            };
            list.as_array().unwrap().iter().map(one).collect()
        };
        assert_eq!(
            short(&list),
            [("kim".to_owned(), true), ("sam".to_owned(), false)]
        );
        let left = full
            .ask("POST /v1/restored-accounts/allow", Value::Null)
            .await
            .body;
        assert_eq!(
            short(&left)[0],
            ("kim".to_owned(), true),
            "allowed with all others"
        );

        // It is still known after a change to that account, and another restore.
        full.server
            .change(&full.admin, &kim, json!({"name": "kimmy"}))
            .await;
        full.ask(&format!("POST /v1/accounts/{kim}/switch-off"), Value::Null)
            .await;
        full.restore(&backup, Value::Null).await;
        full.admin = full.server.admin().await;
        let left = full
            .ask("POST /v1/restored-accounts/allow", Value::Null)
            .await
            .body;
        assert_eq!(short(&left)[0], ("kim".to_owned(), true));
        full.ask(&format!("POST /v1/accounts/{kim}/switch-on"), Value::Null)
            .await;
        let allowed = full
            .ask(&format!("POST /v1/accounts/{kim}/allow"), Value::Null)
            .await;
        assert_eq!(allowed.body["off"], json!([]));
        full.server.sign_in("kim", ADMIN_PASSWORD).await;
    }

    /// A new machine with the backups folder of the old one, and its setup code.
    async fn new_machine(old: &TestServer) -> TestServer {
        let server = TestServer::not_set_up(&Http::default()).await;
        for file in fs::read_dir(old.backups()).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), server.backups().join(file.file_name())).unwrap();
        }
        fs::write(server.config().join("setup-code"), CODE).unwrap();
        server
    }

    const CODE: &str = "0123-4567-89AB-CDEF";

    async fn with_code(server: &TestServer, what: &str, mut body: Value) -> Answer {
        body["code"] = json!(CODE);
        server.ask_with(what, body, &[("host", "localhost")]).await
    }

    async fn restore_new(server: &mut TestServer, name: &str, answer: Value) -> (Value, Value) {
        let mut plan = with_code(server, "POST /v1/setup/restore", choice(name)).await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.body["plan"].take();
        let sent = json!({"id": plan["id"], "nothing_revoked": answer});
        let started = with_code(server, "POST /v1/setup/restore/start", sent).await;
        assert_eq!(started.status, 200, "{}", started.body);
        server.start_again().await;
        (plan, started.body)
    }

    #[tokio::test]
    async fn on_a_new_machine_the_copy_counts_after_a_question() {
        let full = Full::new().await;
        let old = &full.server;
        let robin = old.add(&full.admin, "robin", "regular").await;
        let backup = old.back_up().await;
        full.ask(&format!("DELETE /v1/accounts/{robin}"), Value::Null)
            .await;
        old.add(&full.admin, "kim", "regular").await;
        old.app.record.copy(&old.app.db).await.unwrap();
        let record = Record::of(&mut old.app.db.acquire().await.unwrap())
            .await
            .unwrap();

        // Confirmed.
        let mut server = new_machine(old).await;
        let (plan, started) = restore_new(&mut server, &backup, json!(true)).await;
        let said = json!({"asks": true, "from": "copy", "at": record.changed_at, "gone": 1, "names": [], "run": null});
        let found = json!({"asks": plan["asks"], "from": plan["record_from"], "at": plan["record_at"],
            "gone": plan["gone"], "names": plan["gone_names"], "run": plan["recovery_command"]});
        assert_eq!(found, said);
        assert_eq!(started["recovery_command"], Value::Null);
        let expected = json!({"alex": [], "home": [], "robin": ["restore_review"], "sam": []});
        assert_eq!(off(&server).await, expected);
        for key in [&full.sams_key, &full.alexs_key] {
            assert_eq!(status(&server, key).await, 401);
        }
        let now = Record::of(&mut server.app.db.acquire().await.unwrap())
            .await
            .unwrap();
        assert_eq!(
            (&now.server, now.change),
            (&record.server, record.change + 1)
        );
        assert!(now.accounts.iter().all(|line| line.api_keys.is_empty()));
        assert_eq!(
            now.accounts.len(),
            4,
            "kim, who isn't in the backup, keeps the line"
        );
        let setup = server
            .ask_with("GET /v1/setup", Value::Null, &[])
            .await
            .body;
        assert_eq!(setup["open"], false);
        assert!(
            !server.config().join(REPLACED).exists(),
            "an empty server isn't worth keeping"
        );
        server.app.record.copy(&server.app.db).await.unwrap();
        assert!(server.app.record.copy_of(&record.server).unwrap() == now);
        server.admin().await;

        // Not confirmed.
        let mut server = new_machine(old).await;
        let (_, started) = restore_new(&mut server, &backup, json!(false)).await;
        assert_eq!(started["recovery_command"], RECOVERY);
        all_off(&mut server).await;
        // This machine's own record is the newest now, and a restore goes on where it is.
        let admin = server.admin().await;
        let list = server
            .ask(&admin, "GET /v1/restored-accounts", Value::Null)
            .await
            .body;
        let removed = list
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["removed_after_backup"] == true);
        assert_eq!(removed.map(|a| &a["name"]).collect::<Vec<_>>(), ["robin"]);
        let left = server
            .ask(&admin, "POST /v1/restored-accounts/allow", Value::Null)
            .await
            .body;
        assert_eq!(
            left.as_array().unwrap().len(),
            2,
            "robin, and sam without a PIN: {left}"
        );
        server.sign_in("sam", PASSWORD).await;

        // Without any record.
        let mut server = new_machine(old).await;
        fs::remove_file(
            server
                .backups()
                .join(format!("access-record-{}.json", record.server)),
        )
        .unwrap();
        // One of another server doesn't count, whatever its name says.
        let mut other = record.clone();
        other.server = db::random_id();
        let name = format!("access-record-{}.json", record.server);
        fs::write(
            server.backups().join(name),
            serde_json::to_string(&other).unwrap(),
        )
        .unwrap();
        let (plan, started) = restore_new(&mut server, &backup, Value::Null).await;
        assert_eq!(
            (&plan["asks"], &plan["record_from"], &plan["record_at"]),
            (&json!(false), &json!("nowhere"), &Value::Null)
        );
        assert_eq!(
            (&plan["recovery_command"], &started["recovery_command"]),
            (&json!(RECOVERY), &json!(RECOVERY))
        );
        all_off(&mut server).await;
    }

    #[tokio::test]
    async fn where_people_are_in_films_comes_back() {
        let mut full = Full::new().await;
        let server = &full.server;
        let films = &full.ids["films"];
        server.add_title(films, "film", None, b"film").await;
        for add in [
            "INSERT INTO progress SELECT id, 'film', 60000, 0, 1, 1 FROM accounts WHERE name = 'sam'",
            "INSERT INTO subtitle_files SELECT 'beside', id, path || '.srt', 1, 1, 'en', NULL, 0, 0 FROM files",
        ] {
            sqlx::query(add).execute(&server.app.db).await.unwrap();
        }
        let backup = server.back_up().await;
        let clear = "DELETE FROM progress; DELETE FROM subtitle_files";
        sqlx::raw_sql(clear).execute(&server.app.db).await.unwrap();
        full.restore(&backup, json!(false)).await;
        let there =
            "SELECT (SELECT position_ms FROM progress), (SELECT language FROM subtitle_files)";
        let there: (i64, String) = sqlx::query_as(there)
            .fetch_one(&full.server.app.db)
            .await
            .unwrap();
        assert_eq!(there, (60_000, "en".to_owned()));
    }

    /// A backup can name any folder, as one that has the server's secrets.
    #[tokio::test]
    async fn only_folders_that_this_machine_had_are_read_after_a_restore() {
        let mut full = Full::new().await;
        let films = full.ids["films"].clone();
        let server = &full.server;
        for (id, library) in [("film", &films), ("show", &full.ids["shows"])] {
            server.add_title(library, id, None, b"film").await;
        }
        let set = "UPDATE titles SET poster = 'v1', tmdb_at = 1 WHERE id = 'film'";
        sqlx::query(set).execute(&server.app.db).await.unwrap();
        let backup = server.back_up().await;
        let mut new = new_machine(server).await;
        // By title: whether its file is opened.
        let opens = async |server: &TestServer| -> HashMap<String, bool> {
            let files: Vec<(String, String, String)> =
                sqlx::query_as("SELECT title_id, library_id, path FROM files")
                    .fetch_all(&server.app.db)
                    .await
                    .unwrap();
            let mut opens = HashMap::new();
            for (title, library, path) in files {
                let opened = titles::open_path(&server.app, &library, &path).await;
                opens.insert(title, opened.unwrap().is_ok());
            }
            opens
        };
        let both = |film, show| HashMap::from([("film".into(), film), ("show".into(), show)]);
        assert_eq!(opens(server).await, both(true, true));

        restore_new(&mut new, &backup, json!(false)).await;
        assert_eq!(opens(&new).await, both(false, false));

        // Here the folder of the shows belongs to another library since, which not everyone may see.
        let moved = "INSERT INTO libraries (id, name) VALUES ('other', 'Other');
             UPDATE library_folders SET library_id = 'other'
             WHERE library_id = (SELECT id FROM libraries WHERE name = 'Shows')";
        sqlx::raw_sql(moved).execute(&server.app.db).await.unwrap();
        full.restore(&backup, Value::Null).await;
        let server = &full.server;
        assert_eq!(opens(server).await, both(true, false));
        // The pictures aren't in the backup, and are asked for again.
        let film: (Option<String>, Option<i64>) =
            sqlx::query_as("SELECT poster, tmdb_at FROM titles WHERE id = 'film'")
                .fetch_one(&server.app.db)
                .await
                .unwrap();
        assert_eq!(film, (None, None));
    }

    /// A child must not see a film because a backup says something else about it.
    #[tokio::test]
    async fn an_age_rating_is_only_what_both_the_backup_and_this_machine_allow() {
        let mut full = Full::new().await;
        let films = full.ids["films"].clone();
        let shows = full.ids["shows"].clone();
        // The rating in the backup, the one here, and what counts.
        let cases = [
            ("lower-here", Some(12), Some(6), Some(12)),
            ("higher-here", Some(6), Some(12), Some(12)),
            ("none-here", Some(6), None, None),
            ("none-there", None, Some(6), None),
            ("again", Some(6), Some(16), Some(16)),
            ("again-none", Some(6), None, None),
            ("again-twice", Some(6), Some(6), None),
            ("elsewhere", Some(6), Some(18), Some(6)),
            ("gone-here", Some(6), Some(18), Some(6)),
            // Films with one name, and nothing about them has changed.
            ("twin-1", Some(6), Some(6), Some(6)),
            ("twin-2", Some(18), Some(18), Some(18)),
            ("twin", Some(12), Some(12), Some(12)),
            // The one here says that it is another film.
            ("again-other", Some(6), Some(18), Some(6)),
        ];
        for (id, there, ..) in cases {
            full.server.add_title(&films, id, there, b"film").await;
        }
        let db = &full.server.app.db;
        let set = "UPDATE titles SET tmdb_at = 1, key = iif(key LIKE 'twin%', 'twin', key);
             UPDATE files SET tmdb_id = 101 WHERE id IN ('twin-1', 'again-other');
             UPDATE files SET tmdb_id = 202 WHERE id = 'twin-2'";
        sqlx::raw_sql(set).execute(db).await.unwrap();
        let backup = full.server.back_up().await;
        for (id, _, here, _) in cases {
            let set = sqlx::query("UPDATE titles SET age_rating = ? WHERE id = ?");
            set.bind(here).bind(id).execute(db).await.unwrap();
        }
        // Its file has another name now.
        let renamed = "UPDATE titles SET key = 'renamed' WHERE id = 'none-here'";
        sqlx::query(renamed).execute(db).await.unwrap();
        // Found again: another ID and the same key.
        for (id, key, library, rating) in [
            ("new-1", "again", &films, Some(16)),
            ("new-2", "again none", &films, None),
            ("new-3", "again twice", &films, Some(6)),
            ("new-4", "again twice", &films, None),
            ("new-5", "elsewhere", &shows, Some(18)),
            ("new-6", "again other", &films, Some(18)),
        ] {
            full.server.add_title(library, id, rating, b"film").await;
            let set = sqlx::query("UPDATE titles SET key = ? WHERE id = ?");
            set.bind(key).bind(id).execute(db).await.unwrap();
        }
        let gone = "UPDATE files SET tmdb_id = 202 WHERE id = 'new-6';
             DELETE FROM titles WHERE id LIKE 'again%' OR id IN ('elsewhere', 'gone-here')";
        sqlx::raw_sql(gone).execute(db).await.unwrap();
        full.restore(&backup, Value::Null).await;
        let found: Vec<(String, Option<u8>, Option<i64>)> =
            sqlx::query_as("SELECT id, age_rating, tmdb_at FROM titles ORDER BY id")
                .fetch_all(&full.server.app.db)
                .await
                .unwrap();
        let mut expected = cases.map(|(id, .., counts)| (id.to_owned(), counts, None));
        expected.sort();
        assert_eq!(found, expected);
    }

    /// Restore case 3: nobody is in until an admin says so, and the way back in works.
    async fn all_off(server: &mut TestServer) {
        let waits = json!(["restore_review"]);
        let expected = json!({"alex": ["needs_password", "restore_review"], "home": waits,
            "robin": waits, "sam": waits});
        assert_eq!(off(server).await, expected);
        let mut db = server.app.db.acquire().await.unwrap();
        let pins: i64 = sqlx::query_scalar("SELECT count(pin_hash) FROM accounts")
            .fetch_one(&mut *db)
            .await
            .unwrap();
        let lost: i64 = sqlx::query_scalar("SELECT sum(pin_lost) FROM accounts")
            .fetch_one(&mut *db)
            .await
            .unwrap();
        let keys: i64 = sqlx::query_scalar("SELECT count(*) FROM api_keys")
            .fetch_one(&mut *db)
            .await
            .unwrap();
        assert_eq!((pins, lost, keys), (0, 2, 0));
        let record = Record::of(&mut db).await.unwrap();
        assert!(
            record
                .accounts
                .iter()
                .all(|line| line.off.contains(&Reason::RestoreReview))
        );
        drop(db);
        // It stays so at the next start.
        server.start_again().await;
        assert_eq!(off(server).await, expected);
        server.recover("alex").await;
    }

    /// The record remembers what an unconfirmed restore switched off, so the same backup again brings
    /// back neither another admin's password nor an old PIN.
    #[tokio::test]
    async fn a_second_restore_keeps_what_an_unconfirmed_one_took() {
        let mut full = Full::new().await;
        full.server.add(&full.admin, "robin", "admin").await;
        let backup = full.server.back_up().await;
        let mut server = new_machine(&full.server).await;
        restore_new(&mut server, &backup, Value::Null).await;
        server.recover("alex").await;
        full.admin = server.admin().await;
        full.server = server;
        let (plan, _) = full.restore(&backup, Value::Null).await;
        assert_eq!(plan["record_from"], "this_machine");
        let expected = json!({"alex": ["needs_password"], "home": ["restore_review"],
            "robin": ["needs_password", "restore_review"], "sam": ["restore_review"]});
        assert_eq!(off(&full.server).await, expected);
        let pins = "SELECT count(*) FROM accounts WHERE pin_hash IS NOT NULL OR NOT pin_lost AND name = 'sam'";
        let pins: i64 = sqlx::query_scalar(pins)
            .fetch_one(&full.server.app.db)
            .await
            .unwrap();
        assert_eq!(pins, 0);
    }

    #[tokio::test]
    async fn a_backup_newer_than_every_record_is_a_question_too() {
        let mut full = Full::new().await;
        full.server
            .app
            .record
            .save(&full.server.app.db)
            .await
            .unwrap();
        let old = fs::read_to_string(full.server.config().join("access-record.json")).unwrap();
        full.server.back_up().await;
        let before = Record::of(&mut full.server.app.db.acquire().await.unwrap())
            .await
            .unwrap();
        full.server.add(&full.admin, "robin", "regular").await;
        let newer = full.server.back_up().await;
        let at = Record::of(&mut full.server.app.db.acquire().await.unwrap())
            .await
            .unwrap();
        // As if this were a machine that was off in the meantime.
        let mut db = full.server.app.db.begin().await.unwrap();
        apply(&mut db, &before, Case::Own, before.change)
            .await
            .unwrap();
        db.commit().await.unwrap();
        fs::write(full.server.config().join("access-record.json"), old).unwrap();
        full.server.start_again().await;
        full.admin = full.server.admin().await;

        let (plan, _) = full.restore(&newer, json!(true)).await;
        assert_eq!(
            (&plan["asks"], &plan["record_from"]),
            (&json!(true), &json!("backup"))
        );
        assert_eq!(plan["record_at"], at.changed_at);
        assert_eq!(
            off(&full.server).await,
            json!({"alex": [], "home": [], "robin": [], "sam": []})
        );
        assert_eq!(status(&full.server, &full.alexs_key).await, 401);
        let now = Record::of(&mut full.server.app.db.acquire().await.unwrap())
            .await
            .unwrap();
        assert_eq!(now.change, at.change + 1);
    }

    /// Someone else writes a newer copy between the answer and the restore: nobody saw its date.
    #[tokio::test]
    async fn a_record_that_came_after_the_answer_was_not_confirmed() {
        let full = Full::new().await;
        let old = &full.server;
        let backup = old.back_up().await;
        old.app.record.copy(&old.app.db).await.unwrap();
        let mut server = new_machine(old).await;
        let plan = with_code(&server, "POST /v1/setup/restore", choice(&backup))
            .await
            .body["plan"]
            .take();
        let sent = json!({"id": plan["id"], "nothing_revoked": true});
        with_code(&server, "POST /v1/setup/restore/start", sent).await;
        // Until the server stops, nobody can set it up.
        let first = json!({"name": "kim", "password": ADMIN_PASSWORD});
        assert_eq!(
            with_code(&server, "POST /v1/setup", first).await.status,
            409
        );
        old.add(&full.admin, "robin", "regular").await;
        old.app.record.copy(&old.app.db).await.unwrap();
        for file in fs::read_dir(old.backups()).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), server.backups().join(file.file_name())).unwrap();
        }
        server.start_again().await;
        assert_eq!(off(&server).await["sam"], json!(["restore_review"]));
    }

    #[tokio::test]
    async fn a_restore_holds_setup_until_it_is_answered_or_too_old() {
        let full = Full::new().await;
        let backup = full.server.back_up().await;
        let server = new_machine(&full.server).await;
        let set_up = async || {
            let sent = json!({"name": "robin", "password": ADMIN_PASSWORD});
            with_code(&server, "POST /v1/setup", sent).await
        };
        let restoring = async || {
            let answer = server.ask_with("GET /v1/setup", Value::Null, &[]).await;
            answer.body["restoring"].clone()
        };
        let list = with_code(&server, "POST /v1/setup/backups", json!({}))
            .await
            .body;
        assert_eq!(
            (&list[0]["name"], &list[0]["is_of_this_server"]),
            (&json!(backup), &json!(false))
        );
        let prepare = async || {
            let sent = choice(&backup);
            with_code(&server, "POST /v1/setup/restore", sent).await
        };
        // Every one of them needs the code.
        for what in ["backups", "restore", "restore/start", "restore/cancel"] {
            let mut sent = json!({"code": "0000-0000-0000-0000"});
            if what == "restore" {
                sent["backup"] = json!(backup);
                sent["attempt"] = json!(db::random_id());
            }
            if what == "restore/start" {
                sent["id"] = json!("x");
            }
            let what = format!("POST /v1/setup/{what}");
            let refused = server
                .ask_with(&what, sent.clone(), &[("host", "localhost")])
                .await;
            assert_eq!(refused.body["error"], "wrong_code", "{what}");
            let outside = server
                .ask_from([203, 0, 113, 5], &what, sent, &[("host", "localhost")])
                .await;
            assert_eq!(outside.body["error"], "forbidden", "{what}");
        }
        assert_eq!(restoring().await, false);
        let plan = prepare().await;
        assert_eq!((plan.status, restoring().await), (200, json!(true)));
        assert_eq!(set_up().await.status, 409);
        assert_eq!(
            prepare().await.body,
            plan.body,
            "an answer that got lost can be asked for again"
        );
        let cancelled = with_code(&server, "POST /v1/setup/restore/cancel", json!({})).await;
        assert_eq!((cancelled.status, restoring().await), (204, json!(false)));
        assert!(!server.config().join(WORK).exists());

        // A backup that can't be used holds nothing.
        fs::write(server.backups().join("bad.zip"), "bad").unwrap();
        let bad = with_code(&server, "POST /v1/setup/restore", choice("bad.zip")).await;
        assert_eq!((bad.status, restoring().await), (409, json!(false)));

        let plan = prepare().await.body["plan"].take();
        server.app.clock.move_on(Duration::from_secs(14 * 60 + 50));
        assert_eq!(set_up().await.status, 409);
        server.app.clock.move_on(Duration::from_secs(10));
        let sent = json!({"id": plan["id"], "nothing_revoked": true});
        let late = with_code(&server, "POST /v1/setup/restore/start", sent).await;
        assert_eq!(late.status, 409);
        assert!(!server.config().join(WORK).exists());
        let old = prepare().await.body;
        server.app.clock.move_on(Duration::from_secs(15 * 60));
        assert_ne!(prepare().await.body, old, "a new check");
        server.app.clock.move_on(Duration::from_secs(15 * 60));
        assert_eq!(set_up().await.status, 200, "the same code");
    }

    /// A new machine whose checks stand still until `go_on`, and two names for the same backup.
    struct Slow {
        server: TestServer,
        names: [String; 2],
    }

    impl Slow {
        async fn new() -> Self {
            let old = TestServer::new().await;
            let name = old.back_up().await;
            let server = new_machine(&old).await;
            let backups = server.backups();
            fs::copy(backups.join(&name), backups.join("other.zip")).unwrap();
            let slow = Self {
                server,
                names: [name, "other.zip".to_owned()],
            };
            slow.stand_still();
            slow
        }

        fn stand_still(&self) {
            fs::write(self.server.config().join("hold-check"), "").unwrap();
        }

        /// Until the check has unpacked everything and stands still. A test that hangs here has failed.
        async fn until_it_stands_still(&self) {
            let hold = self.server.config().join("hold-check");
            while fs::metadata(&hold).unwrap().len() == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        fn go_on(&self) {
            fs::remove_file(self.server.config().join("hold-check")).unwrap();
        }

        async fn prepare(&self, which: usize) -> Answer {
            self.prepare_as(&db::random_id(), which).await
        }

        async fn prepare_as(&self, attempt: &str, which: usize) -> Answer {
            let sent = json!({"attempt": attempt, "backup": self.names[which]});
            with_code(&self.server, "POST /v1/setup/restore", sent).await
        }

        async fn cancel_as(&self, attempt: &str) -> u16 {
            let what = "POST /v1/setup/restore/cancel";
            let sent = json!({"attempt": attempt});
            with_code(&self.server, what, sent).await.status
        }

        async fn cancel(&self) -> u16 {
            let what = "POST /v1/setup/restore/cancel";
            with_code(&self.server, what, json!({})).await.status
        }

        async fn is_restoring(&self) -> bool {
            let answer = self.server.ask_with("GET /v1/setup", Value::Null, &[]);
            answer.await.body["restoring"] == true
        }

        async fn until(&self, is_so: impl Fn(Option<&Stage>) -> bool) {
            let look = async {
                while !is_so(
                    self.server
                        .app
                        .restores
                        .progress
                        .lock()
                        .await
                        .stage
                        .as_ref(),
                ) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            // Only so that a fault here fails instead of standing still.
            let limit = Duration::from_secs(120);
            tokio::time::timeout(limit, look)
                .await
                .expect("it never got there");
        }

        /// Until this many wait for the check.
        async fn until_asked_by(&self, count: usize) {
            self.until(|stage| match stage {
                Some(Stage::Checks { ended, .. } | Stage::Cancelled { ended }) => {
                    ended.receiver_count() == count
                }
                _ => false,
            })
            .await;
        }

        /// Asks, and lets the seconds pass at once when it waits. Returns the attempt.
        async fn prepare_in_vain(&self, which: usize) -> String {
            let attempt = db::random_id();
            let (answer, ()) = tokio::join!(self.prepare_as(&attempt, which), async {
                self.until_asked_by(1).await;
                tokio::time::pause();
                tokio::time::advance(SAY_AFTER).await;
                // Or the clock would run on to the server's own limit while the database works.
                tokio::time::resume();
            });
            assert_eq!(
                (answer.status, answer.body),
                (200, json!({"plan": null})),
                "before the server's own limit"
            );
            attempt
        }

        /// The check that stands still will fail.
        async fn damage(&self) {
            let database = self.server.config().join(WORK).join(DATABASE);
            while !database.exists() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            // Another file in its place: the first may still be written.
            fs::remove_file(&database).unwrap();
            fs::write(database, "damaged in the meantime").unwrap();
        }

        fn is_locked(&self) -> bool {
            let lock = lock_file(self.server.config(), LOCK).unwrap();
            lock.try_lock().is_err()
        }
    }

    #[tokio::test]
    async fn asking_again_joins_a_long_check_and_gets_the_same_plan() {
        let slow = Slow::new().await;
        slow.prepare_in_vain(0).await;
        assert!(slow.is_restoring().await);
        assert_eq!(slow.prepare(1).await.status, 409, "another one");
        // The time to answer only starts when there is something to answer.
        slow.server.app.clock.move_on(Duration::from_secs(20 * 60));
        let (one, two, ()) = tokio::join!(slow.prepare(0), slow.prepare(0), async {
            slow.until_asked_by(2).await;
            slow.go_on();
        });
        assert!(one.body["plan"]["id"].is_string(), "{}", one.body);
        assert_eq!(one.body, two.body);
        assert_eq!(one.body, slow.prepare(0).await.body);
        assert_eq!(slow.prepare(1).await.status, 409, "another one");
        slow.server
            .app
            .clock
            .move_on(Duration::from_secs(14 * 60 + 30));
        assert!(slow.is_restoring().await);
        slow.server.app.clock.move_on(Duration::from_secs(30));
        assert!(!slow.is_restoring().await);
    }

    #[tokio::test]
    async fn a_refusal_that_nobody_heard_is_kept_for_whoever_asked() {
        let slow = Slow::new().await;
        let fail = async || {
            slow.stand_still();
            let attempt = slow.prepare_in_vain(0).await;
            slow.damage().await;
            slow.go_on();
            slow.until(|stage| matches!(stage, Some(Stage::Refused { .. })))
                .await;
            assert!(!slow.is_restoring().await);
            attempt
        };
        let attempt = fail().await;
        let refused = slow.prepare_as(&attempt, 0).await;
        assert_eq!(refused.body["message"], CANT_USE);
        // Once. Then there is a new check.
        let again = slow.prepare_as(&attempt, 0).await;
        assert!(again.body["plan"].is_object());
        assert_eq!(slow.cancel().await, 204);

        // Anyone else gets a check of their own at once: the file can have been put right since.
        fail().await;
        assert!(slow.prepare(0).await.body["plan"].is_object());
        assert_eq!(slow.cancel().await, 204);

        // And it is about that one backup.
        let attempt = fail().await;
        let other = slow.prepare_as(&attempt, 1).await;
        assert!(other.body["plan"].is_object());
        assert_eq!(slow.cancel().await, 204);
        assert!(slow.prepare(0).await.body["plan"].is_object());
        assert_eq!(slow.cancel().await, 204);

        fail().await;
        assert_eq!(slow.cancel().await, 204);
        assert!(slow.prepare(0).await.body["plan"].is_object());
        assert_eq!(slow.cancel().await, 204);

        // Everyone who waits hears it, and then it isn't kept.
        slow.stand_still();
        let (one, two, ()) = tokio::join!(slow.prepare(0), slow.prepare(0), async {
            slow.until_asked_by(2).await;
            slow.damage().await;
            slow.go_on();
        });
        assert_eq!(one.body["message"], CANT_USE);
        assert_eq!(one.body, two.body);
        assert!(slow.prepare(0).await.body["plan"].is_object());
    }

    #[tokio::test]
    async fn a_check_that_is_cancelled_holds_nothing_and_never_becomes_a_plan() {
        let slow = Slow::new().await;
        let (joined, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            assert_eq!(slow.cancel().await, 204);
        });
        assert_eq!(joined.status, 409, "or it would start it again");
        assert!(!slow.is_restoring().await);
        assert_eq!(slow.cancel().await, 409, "there is nothing left to cancel");
        // Its files are still being written, so nobody else may start.
        assert!(slow.is_locked());
        for which in [0, 1] {
            slow.prepare_in_vain(which).await;
            assert!(!slow.is_restoring().await);
        }
        // Whoever waits for its end can be cancelled too, or theirs would start with nobody there.
        let (waited, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            assert_eq!(slow.cancel().await, 204);
        });
        assert_eq!(waited.status, 409);
        assert!(!slow.is_restoring().await && slow.is_locked());
        assert_eq!(slow.cancel().await, 409, "nobody waits any more");
        // Only a new check of the same backup has a plan now.
        slow.damage().await;
        let (again, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            slow.go_on();
        });
        assert!(again.body["plan"].is_object(), "{}", again.body);
        assert!(slow.is_restoring().await);
        assert_eq!(slow.cancel().await, 204);

        // One that ends well leaves nothing either.
        slow.stand_still();
        slow.prepare_in_vain(0).await;
        assert_eq!(slow.cancel().await, 204);
        slow.go_on();
        slow.until(|stage| stage.is_none()).await;
        assert!(!slow.is_locked() && !slow.server.config().join(WORK).exists());
    }

    #[tokio::test]
    async fn cancelling_one_attempt_leaves_the_others_alone() {
        let slow = Slow::new().await;
        let is_refused = async |attempt: &str| {
            let answer = slow.prepare_as(attempt, 0).await;
            let message = answer.body["message"].as_str().unwrap_or_default();
            assert!(message.contains("was cancelled"), "{}", answer.body);
        };
        let [early, one, two, three] = [(); 4].map(|()| db::random_id());
        // It overtook its own question.
        assert_eq!(slow.cancel_as(&early).await, 204);
        is_refused(&early).await;
        assert!(!slow.is_locked() && !slow.is_restoring().await);

        let (left, stays, ()) =
            tokio::join!(slow.prepare_as(&one, 0), slow.prepare_as(&two, 0), async {
                slow.until_asked_by(2).await;
                assert_eq!(slow.cancel_as(&one).await, 204);
                // It is told at once, and the other one goes on.
                slow.until_asked_by(1).await;
                is_refused(&one).await;
                assert_eq!(slow.cancel_as(&one).await, 204);
                assert_eq!(slow.cancel_as(&early).await, 204);
                assert!(slow.is_restoring().await);
                slow.go_on();
            });
        assert_eq!(left.status, 409);
        assert!(stays.body["plan"].is_object(), "{}", stays.body);
        // The same with a plan. Whoever joins has to be cancelled too.
        assert_eq!(slow.prepare_as(&three, 0).await.body, stays.body);
        is_refused(&one).await;
        assert_eq!(slow.cancel_as(&two).await, 204);
        assert!(slow.is_restoring().await);
        assert_eq!(slow.cancel_as(&three).await, 204);
        assert!(!slow.is_restoring().await && !slow.is_locked());
        is_refused(&three).await;
        assert_eq!(slow.cancel().await, 409, "there is nothing left to cancel");

        // Whoever wanted a plan that waited too long wants nothing of the next check.
        let [old, new] = [(); 2].map(|()| db::random_id());
        assert!(slow.prepare_as(&old, 0).await.body["plan"].is_object());
        slow.server.app.clock.move_on(Duration::from_secs(15 * 60));
        assert!(slow.prepare_as(&new, 0).await.body["plan"].is_object());
        // A program that the server starts right now has all its open files for a moment, and so the lock too.
        let program = match &slow.server.app.restores.progress.lock().await.stage {
            Some(Stage::Waits { pending, .. }) => pending.work.lock.try_clone().unwrap(),
            _ => panic!("nothing waits"),
        };
        assert_eq!(slow.cancel_as(&new).await, 204);
        assert!(!slow.is_restoring().await && !slow.is_locked());
        drop(program);
    }

    #[tokio::test]
    async fn cancelling_without_an_attempt_ends_all_of_them() {
        let slow = Slow::new().await;
        let [one, two, waits, stays] = [(); 4].map(|()| db::random_id());
        let ((), (), ()) = tokio::join!(
            async { assert_eq!(slow.prepare_as(&one, 0).await.status, 409) },
            async { assert_eq!(slow.prepare_as(&two, 0).await.status, 409) },
            async {
                slow.until_asked_by(2).await;
                assert_eq!(slow.cancel().await, 204);
            }
        );
        assert!(!slow.is_restoring().await && slow.is_locked());
        // They wait for the end of that check, for one of their own.
        let (cancelled, plan, ()) = tokio::join!(
            slow.prepare_as(&waits, 0),
            slow.prepare_as(&stays, 1),
            async {
                slow.until_asked_by(2).await;
                assert_eq!(slow.cancel_as(&waits).await, 204);
                slow.until_asked_by(1).await;
                slow.go_on();
            }
        );
        assert_eq!(cancelled.status, 409);
        assert!(plan.body["plan"].is_object(), "{}", plan.body);
        assert_eq!(slow.cancel().await, 204);
        // A page that had no network in the meantime starts nothing.
        for attempt in [&one, &two, &waits, &stays] {
            assert_eq!(slow.prepare_as(attempt, 1).await.status, 409);
        }
        assert!(!slow.is_locked());
    }

    #[tokio::test]
    async fn cancelling_for_everyone_also_ends_who_waits_between_two_questions() {
        let slow = Slow::new().await;
        slow.prepare_in_vain(0).await;
        assert_eq!(slow.cancel().await, 204);
        let waits = async || {
            let attempt = slow.prepare_in_vain(0).await;
            let other = slow.prepare_in_vain(1).await;
            slow.go_on();
            slow.until(|stage| stage.is_none()).await;
            slow.stand_still();
            (attempt, other)
        };
        let is_refused = async |attempt: &str| {
            let answer = slow.prepare_as(attempt, 0).await;
            let message = answer.body["message"].as_str().unwrap_or_default();
            assert!(message.contains("was cancelled"), "{}", answer.body);
        };
        // The check they waited for has ended, and nobody has begun the next.
        let (one, two) = waits().await;
        assert_eq!(slow.cancel().await, 204);
        is_refused(&one).await;
        is_refused(&two).await;
        assert_eq!(slow.cancel().await, 409, "there is nothing left to cancel");

        // Someone else has begun it.
        slow.prepare_in_vain(0).await;
        assert_eq!(slow.cancel().await, 204);
        let (same, _) = waits().await;
        slow.prepare_in_vain(0).await;
        assert_eq!(slow.cancel().await, 204);
        is_refused(&same).await;

        // Whoever waits for another backup doesn't want this one.
        waits().await;
        let last = slow.prepare_in_vain(1).await;
        slow.cancel_as(&last).await;
        assert!(
            slow.is_restoring().await,
            "the other one of the same backup"
        );
        assert_eq!(slow.cancel().await, 204);
        let other = slow.prepare_in_vain(0).await;
        slow.go_on();
        slow.until(|stage| stage.is_none()).await;
        let mine = db::random_id();
        assert!(slow.prepare_as(&mine, 1).await.body["plan"].is_object());
        assert_eq!(slow.cancel_as(&mine).await, 204);
        assert!(!slow.is_restoring().await, "{other} waits for another");
    }

    #[tokio::test]
    async fn whoever_wanted_a_restore_that_is_over_holds_nothing_of_the_next() {
        let slow = Slow::new().await;
        slow.go_on();
        let next_is_alone = async |why: &str| {
            let next = db::random_id();
            let answer = slow.prepare_as(&next, 0).await;
            assert!(answer.body["plan"].is_object(), "{why}: {}", answer.body);
            assert_eq!(slow.cancel_as(&next).await, 204, "{why}");
            assert!(!slow.is_restoring().await, "{why}");
        };
        slow.prepare(0).await;
        slow.server.app.clock.move_on(Duration::from_secs(15 * 60));
        next_is_alone("too old").await;

        slow.prepare(0).await;
        let change = sqlx::query("UPDATE server SET access_change = access_change + 1");
        change.execute(&slow.server.app.db).await.unwrap();
        next_is_alone("out of date").await;

        let plan = slow.prepare(0).await.body["plan"].take();
        fs::remove_file(slow.server.config().join(WORK).join(DATABASE)).unwrap();
        let sent = json!({"id": plan["id"], "nothing_revoked": true});
        let start = with_code(&slow.server, "POST /v1/setup/restore/start", sent).await;
        assert_eq!(start.status, 409);
        next_is_alone("it couldn't be started").await;

        slow.stand_still();
        let (refused, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            slow.damage().await;
            slow.go_on();
        });
        assert_eq!(refused.body["message"], CANT_USE);
        next_is_alone("refused").await;

        slow.stand_still();
        slow.prepare_in_vain(0).await;
        slow.damage().await;
        slow.go_on();
        slow.until(|stage| matches!(stage, Some(Stage::Refused { .. })))
            .await;
        next_is_alone("refused, and nobody heard").await;
    }

    #[tokio::test]
    async fn a_restore_has_room_for_so_many_attempts_and_pushes_none_out() {
        let slow = Slow::new().await;
        slow.go_on();
        let ask = async |number: usize| {
            let attempt = format!("attempt-number-{number}");
            slow.prepare_as(&attempt, 0).await
        };
        for number in 0..ATTEMPTS {
            assert_eq!(ask(number).await.status, 200, "{number}");
        }
        let refused = ask(ATTEMPTS).await;
        assert_eq!(refused.body["message"], TOO_MANY);
        assert_eq!(ask(0).await.status, 200, "one of those that are in");
        assert_eq!(slow.cancel_as("attempt-number-1").await, 204);
        assert_eq!(ask(ATTEMPTS).await.status, 200, "there is room again");
        assert_eq!(slow.cancel().await, 204);
        assert_eq!(ask(0).await.status, 409, "cancelled with all others");
    }

    #[tokio::test]
    async fn an_attempt_has_one_form_and_only_the_last_cancelled_ones_are_kept() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        for wrong in ["", "0123456789abcde", &"x".repeat(65), "0123456789 abcdef"] {
            let sent = json!({"attempt": wrong, "backup": "x.zip"});
            let asked = server.ask(&admin, "POST /v1/restore", sent).await;
            assert_eq!(asked.status, 422, "{wrong}");
            let cancel = format!("DELETE /v1/restore?attempt={}", wrong.replace(' ', "+"));
            let cancelled = server.ask(&admin, &cancel, Value::Null).await;
            assert_eq!(cancelled.status, 422, "{wrong}");
        }
        // The first one is cancelled once more near the end, so the second is the oldest.
        for number in (0..ATTEMPTS).chain([0, ATTEMPTS]) {
            let cancel = format!("DELETE /v1/restore?attempt=attempt-number-{number}");
            let cancelled = server.ask(&admin, &cancel, Value::Null).await;
            assert_eq!(cancelled.status, 204);
        }
        let ask = async |number: usize| {
            let attempt = format!("attempt-number-{number}");
            let sent = json!({"attempt": attempt, "backup": "x.zip"});
            server.ask(&admin, "POST /v1/restore", sent).await.status
        };
        assert_eq!(ask(1).await, 404, "forgotten, and there is no such backup");
        for number in [0, 2, ATTEMPTS] {
            assert_eq!(ask(number).await, 409, "{number}");
        }
    }

    #[tokio::test]
    async fn a_restore_that_has_started_is_not_cancelled() {
        let slow = Slow::new().await;
        slow.go_on();
        let attempt = db::random_id();
        let plan = slow.prepare_as(&attempt, 0).await.body["plan"].take();
        let sent = json!({"id": plan["id"], "nothing_revoked": true});
        let started = with_code(&slow.server, "POST /v1/setup/restore/start", sent).await;
        assert_eq!(started.status, 200);
        for sent in [json!({"attempt": attempt}), json!({})] {
            let what = "POST /v1/setup/restore/cancel";
            let refused = with_code(&slow.server, what, sent).await;
            assert_eq!(refused.body["message"], "The restore is running already.");
        }
        assert!(is_decided(slow.server.config()));
    }

    #[tokio::test]
    async fn a_stop_ends_the_unpacking_and_blames_no_backup() {
        let slow = Slow::new().await;
        slow.go_on();
        fs::write(slow.server.config().join("hold-unpacking"), "").unwrap();
        let (answer, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            while !slow.server.config().join(WORK).exists() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            slow.server.app.restores.stop().await;
        });
        assert_eq!(answer.body["error"], "service_unavailable");
        slow.until(|stage| !matches!(stage, Some(Stage::Checks { .. })))
            .await;
        assert!(!slow.server.config().join(WORK).exists() && !slow.is_locked());

        // The rest of a check ends with the program, and nobody waits for that.
        let slow = Slow::new().await;
        let ((answer, at), paused) = tokio::join!(
            async {
                let answer = slow.prepare(0).await;
                (answer, Instant::now())
            },
            async {
                slow.until_asked_by(1).await;
                // A stop before that ends the unpacking, and with it the check.
                slow.until_it_stands_still().await;
                // From here on the clock only goes on when there is nothing left to do.
                tokio::time::pause();
                let paused = Instant::now();
                slow.server.app.restores.stop().await;
                paused
            }
        );
        assert_eq!(answer.body["error"], "service_unavailable");
        // Without a word it would have waited for the rest of its 20 seconds.
        assert!(at - paused < Duration::from_secs(1));
        assert!(slow.is_locked(), "the check still stands still");
    }

    #[tokio::test]
    async fn a_server_set_up_during_a_cancelled_check_stays_as_it_is() {
        let slow = Slow::new().await;
        slow.prepare_in_vain(0).await;
        let sent = json!({"name": "robin", "password": ADMIN_PASSWORD});
        let set_up = async || with_code(&slow.server, "POST /v1/setup", sent.clone()).await;
        assert_eq!(set_up().await.status, 409);
        assert_eq!(slow.cancel().await, 204);
        // Someone else, who only knows the setup code, waits for a check of their own.
        let (late, ()) = tokio::join!(slow.prepare(1), async {
            slow.until_asked_by(1).await;
            assert_eq!(set_up().await.status, 200);
            slow.go_on();
        });
        assert_eq!(late.body["message"], ALREADY_SET_UP);
        slow.until(|stage| stage.is_none()).await;
        assert!(!is_decided(slow.server.config()) && !slow.server.config().join(WORK).exists());
        assert!(!slow.is_locked());
        assert_eq!(off(&slow.server).await, json!({"robin": []}));
        // The one who came too late holds nothing of an admin's restore, also not of the same backup.
        let robin = slow.server.sign_in("robin", ADMIN_PASSWORD).await;
        let mine = db::random_id();
        let sent = json!({"attempt": mine, "backup": slow.names[1]});
        let plan = slow.server.ask(&robin, "POST /v1/restore", sent).await;
        assert!(plan.body["plan"].is_object(), "{}", plan.body);
        let cancel = format!("DELETE /v1/restore?attempt={mine}");
        let cancelled = slow.server.ask(&robin, &cancel, Value::Null).await;
        assert_eq!(cancelled.status, 204);
        assert!(!slow.server.app.restores.is_running());
        // And a check from now on counts again.
        let chosen = choice(&slow.names[0]);
        let plan = slow.server.ask(&robin, "POST /v1/restore", chosen).await;
        assert!(plan.body["plan"].is_object(), "{}", plan.body);
        assert!(slow.server.app.restores.is_running());
    }

    /// Its request can come before that of the restore, and be done after it. The command never asks.
    #[tokio::test]
    async fn a_server_set_up_during_the_check_gets_no_plan_from_the_setup_page() {
        let slow = Slow::new().await;
        let (late, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            slow.server.recover("robin").await;
            slow.go_on();
        });
        assert_eq!(late.body["message"], ALREADY_SET_UP);
        assert!(!slow.is_locked() && !slow.server.config().join(WORK).exists());
        // Whoever wanted that check holds nothing of an admin's.
        let robin = slow.server.sign_in("robin", ADMIN_PASSWORD).await;
        let mine = db::random_id();
        let sent = json!({"attempt": mine, "backup": slow.names[0]});
        let plan = slow.server.ask(&robin, "POST /v1/restore", sent).await;
        assert!(plan.body["plan"].is_object(), "{}", plan.body);
        let cancel = format!("DELETE /v1/restore?attempt={mine}");
        slow.server.ask(&robin, &cancel, Value::Null).await;
        assert!(!slow.server.app.restores.is_running());

        // The write of someone who sets the server up is still under way when the check is done.
        let slow = Slow::new().await;
        let mut turn = db::change(&slow.server.app.db).await.unwrap();
        let (late, ()) = tokio::join!(slow.prepare(0), async {
            slow.until_asked_by(1).await;
            slow.go_on();
            // Long enough for a check that doesn't wait for it. A slow machine only makes this test weaker.
            tokio::time::sleep(Duration::from_millis(500)).await;
            let set_up = sqlx::query("UPDATE server SET setup_done = 1");
            set_up.execute(&mut *turn).await.unwrap();
            turn.commit().await.unwrap();
        });
        assert_eq!(late.body["message"], ALREADY_SET_UP);
        assert!(!slow.is_locked() && !slow.server.config().join(WORK).exists());
    }

    #[tokio::test]
    async fn a_plan_from_before_a_change_of_access_is_not_given_again() {
        let full = Full::new().await;
        let backup = full.server.back_up().await;
        let ask = async || {
            let sent = choice(&backup);
            let mut answer = full.ask("POST /v1/restore", sent).await;
            answer.body["plan"].take()
        };
        let old = ask().await;
        assert_eq!(old["gone_names"], json!([]));
        full.server.add(&full.admin, "kim", "regular").await;
        assert_eq!(ask().await["gone_names"], json!(["kim"]));
        let sent = json!({"id": old["id"]});
        let start = full
            .server
            .ask(&full.admin, "POST /v1/restore/start", sent)
            .await;
        assert_eq!(start.status, 409, "the old one: {}", start.body);

        // One that the setup page asked for can't be started any more, so it is in no admin's way.
        let slow = Slow::new().await;
        slow.go_on();
        assert!(slow.prepare(0).await.body["plan"].is_object());
        slow.server.recover("robin").await;
        let robin = slow.server.sign_in("robin", ADMIN_PASSWORD).await;
        let other = choice(&slow.names[1]);
        let plan = slow.server.ask(&robin, "POST /v1/restore", other).await;
        assert_eq!(plan.body["plan"]["gone_names"], json!(["robin"]));
    }

    #[tokio::test]
    async fn a_start_goes_on_when_the_visitor_leaves() {
        let slow = Slow::new().await;
        slow.go_on();
        let plan = slow.prepare(0).await.body["plan"].take();
        let sent = json!({"id": plan["id"], "nothing_revoked": true});
        // It waits for this in the middle.
        let turn = db::change(&slow.server.app.db).await.unwrap();
        let stage = &slow.server.app.restores.progress;
        tokio::select! {
            _ = with_code(&slow.server, "POST /v1/setup/restore/start", sent) => panic!("it didn't wait"),
            () = async {
                while stage.try_lock().is_ok() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            } => {}
        }
        turn.rollback().await.unwrap();
        drop(stage.lock().await);
        assert!(is_decided(slow.server.config()));
    }

    #[tokio::test]
    async fn a_restore_by_another_process_refuses_ours() {
        let slow = Slow::new().await;
        // One that had the lock and is over changes nothing.
        slow.go_on();
        slow.prepare(0).await;
        assert_eq!(slow.cancel().await, 204);
        let lock = lock_file(slow.server.config(), LOCK).unwrap();
        lock.try_lock().unwrap();
        assert!(slow.is_restoring().await);
        assert_eq!(slow.prepare(0).await.body["message"], RUNNING);
        assert_eq!(slow.cancel().await, 409);
        assert!(slow.is_restoring().await);

        // A check of ours that is cancelled while it still waits for that lock.
        let before = slow.server.config().join("hold-lock");
        fs::write(&before, "").unwrap();
        slow.prepare_in_vain(0).await;
        assert_eq!(slow.cancel().await, 204);
        assert!(slow.is_restoring().await, "the lock isn't ours");
        let sent = json!({"name": "robin", "password": ADMIN_PASSWORD});
        let set_up = with_code(&slow.server, "POST /v1/setup", sent).await;
        assert_eq!(set_up.status, 409);
        fs::remove_file(before).unwrap();
        slow.until(|stage| stage.is_none()).await;
    }

    /// The command that makes an admin doesn't ask whether a restore is waiting.
    #[tokio::test]
    async fn a_new_admin_is_never_wiped_by_a_restore_that_was_prepared_before() {
        let full = Full::new().await;
        let backup = full.server.back_up().await;
        let server = new_machine(&full.server).await;
        let name = choice(&backup);
        let plan = with_code(&server, "POST /v1/setup/restore", name)
            .await
            .body["plan"]
            .take();
        server.recover("robin").await;
        let stage = server.app.restores.progress.lock().await.stage.take();
        let Some(Stage::Waits { pending, .. }) = stage else {
            panic!("there is no plan");
        };
        assert_eq!(json!(pending.plan.id), plan["id"]);
        let decided = server
            .app
            .restores
            .decide(*pending, Some(&server.app.db), true, None, None);
        assert!(
            decided
                .await
                .unwrap_err()
                .to_string()
                .contains("set the server up")
        );
        assert!(!is_decided(server.config()) && !server.config().join(WORK).exists());
    }

    #[tokio::test]
    async fn a_grown_up_without_a_password_beside_a_child_stays_off() {
        let full = Full::new().await;
        let mut change = full.server.app.db.begin().await.unwrap();
        // Only a database that someone made can say this.
        sqlx::query("INSERT INTO accounts (id, name, name_key, role, household_id) VALUES ('x', 'x', 'x', 'regular', ?)")
            .bind(&full.ids["home"])
            .execute(&mut *change)
            .await
            .unwrap();
        let record = Record::of(&mut change).await.unwrap();
        apply(&mut change, &record, Case::Own, record.change)
            .await
            .unwrap();
        assert_eq!(line(&mut change, "x").await.off, [Reason::NeedsPassword]);

        // And a person never takes the place of a household.
        let mut record = Record::of(&mut change).await.unwrap();
        let sam = &full.ids["sam"];
        let swapped = record.accounts.iter_mut().find(|l| l.account_id == *sam);
        swapped.unwrap().role = "household".to_owned();
        let number = record.change;
        apply(&mut change, &record, Case::Own, number)
            .await
            .unwrap();
        let off = line(&mut change, sam).await.off;
        assert!(off.contains(&Reason::RestoreReview));
    }

    #[tokio::test]
    async fn going_back_from_another_servers_backup_switches_nobody_off() {
        let mut full = Full::new().await;
        let other = Full::new().await;
        let backup = other.server.back_up().await;
        let from = other.server.backups().join(&backup);
        fs::copy(from, full.server.backups().join("other.zip")).unwrap();
        let sent = choice(REPLACED);
        let nothing = full.server.ask(&full.admin, "POST /v1/restore", sent);
        assert_eq!(nothing.await.status, 404);

        let (plan, _) = full.restore("other.zip", Value::Null).await;
        assert_eq!(plan["record_from"], "nowhere");
        // Everyone here now, though the other server never had them.
        assert_eq!(plan["gone_names"], json!(["alex", "home", "sam"]));
        full.server.recover("alex").await;
        full.admin = full.server.admin().await;
        let (plan, _) = full.restore(REPLACED, Value::Null).await;
        assert_eq!(plan["record_from"], "this_machine");
        let all_on = json!({"alex": [], "home": [], "sam": []});
        assert_eq!(off(&full.server).await, all_on);
        assert_eq!(status(&full.server, &full.sams_key).await, 200);
    }

    #[tokio::test]
    async fn a_damaged_database_can_be_replaced() {
        let mut full = Full::new().await;
        full.server
            .app
            .record
            .save(&full.server.app.db)
            .await
            .unwrap();
        let backup = full.server.back_up().await;
        full.server.app.db.close().await;
        fs::write(
            full.server.config().join(DATABASE),
            "not a database, and long enough to be looked at",
        )
        .unwrap();
        let restores = &full.server.app.restores;
        let error = db::open_existing(full.server.config()).await.unwrap_err();
        assert!(db::is_damaged(&error));
        let pending = restores
            .prepare(None, &backup, &Clock::default())
            .await
            .unwrap();
        assert_eq!(pending.plan.record_from, RecordFrom::ThisMachine);
        restores
            .decide(pending, None, true, None, None)
            .await
            .unwrap();
        full.server.start_again().await;
        assert_eq!(
            off(&full.server).await,
            json!({"alex": [], "home": [], "sam": []})
        );
        let kept = fs::read_to_string(full.server.config().join("replaced/rustfin.db")).unwrap();
        assert!(kept.starts_with("not a database"));
    }

    /// Restores with a new sign-in, and returns the plan.
    async fn restore(server: &mut TestServer, name: &str) -> Value {
        let admin = server.admin().await;
        let chosen = choice(name);
        let mut plan = server.ask(&admin, "POST /v1/restore", chosen).await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.body["plan"].take();
        let answer = json!({"id": plan["id"]});
        let started = server.ask(&admin, "POST /v1/restore/start", answer).await;
        assert_eq!(started.status, 200, "{}", started.body);
        server.start_again().await;
        plan
    }

    /// Whether robin is marked as removed, and gets in once an admin has allowed everyone.
    async fn robin(server: &TestServer) -> (Value, bool) {
        let admin = server.admin().await;
        let list = server.ask(&admin, "GET /v1/restored-accounts", Value::Null);
        let list = list.await.body;
        let mark = list[0]["removed_after_backup"].clone();
        let allow = "POST /v1/restored-accounts/allow";
        assert_eq!(server.ask(&admin, allow, Value::Null).await.status, 200);
        let sent = json!({"name": "robin", "password": PASSWORD});
        let sign_in = server.ask_with("POST /v1/tokens", sent, &[]).await;
        (mark, sign_in.status == 200)
    }

    #[tokio::test]
    async fn whoever_was_removed_stays_marked_until_an_admin_allows_them_by_name() {
        // The backup is made after a restore and has the mark itself, or an undo is undone.
        for again in [None, Some("replaced")] {
            let mut server = TestServer::new().await;
            let admin = server.admin().await;
            let id = server.add(&admin, "robin", "regular").await;
            let first = server.back_up().await;
            let remove = format!("DELETE /v1/accounts/{id}");
            assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 200);
            restore(&mut server, &first).await;
            let second = server.back_up().await;
            if let Some(name) = again {
                restore(&mut server, name).await;
            }
            let plan = restore(&mut server, again.unwrap_or(&second)).await;
            assert_eq!(plan["gone"], 0, "{again:?}");
            assert_eq!(robin(&server).await, (json!(true), false), "{again:?}");

            // By name. After that the record has robin, so an older mark says nothing any more.
            let admin = server.admin().await;
            let allow = format!("POST /v1/accounts/{id}/allow");
            assert_eq!(server.ask(&admin, &allow, Value::Null).await.status, 200);
            restore(&mut server, &second).await;
            assert_eq!(robin(&server).await, (json!(false), true), "{again:?}");
        }
    }

    /// The record then says more than the database, and still has to forget it.
    #[tokio::test]
    async fn what_is_removed_beside_the_wrong_backup_is_gone_after_the_right_one_too() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        let home = server.add_household(&admin, "home").await;
        let films = server.add_library(&admin, "Films").await;
        let shows = server.add_library(&admin, "Shows").await;
        server
            .change(
                &admin,
                &sam,
                json!({"libraries": [films], "household_id": home}),
            )
            .await;
        let wrong = server.back_up().await;
        let access = json!({"libraries": [films, shows], "household_id": home});
        server.change(&admin, &sam, access).await;
        let right = server.back_up().await;
        restore(&mut server, &wrong).await;
        let admin = server.admin().await;
        for what in [format!("libraries/{films}"), format!("accounts/{home}")] {
            let what = format!("DELETE /v1/{what}");
            assert!(server.ask(&admin, &what, Value::Null).await.status < 300);
        }
        restore(&mut server, &right).await;
        let mut db = server.app.db.acquire().await.unwrap();
        let sam = line(&mut db, &sam).await;
        assert_eq!((sam.libraries, sam.household_id), (vec![shows], None));
    }

    #[tokio::test]
    async fn whoever_went_with_an_earlier_restore_is_not_counted_again() {
        let mut server = TestServer::new().await;
        let old = server.back_up().await;
        let admin = server.admin().await;
        server.add(&admin, "robin", "regular").await;
        let plan = restore(&mut server, &old).await;
        assert_eq!(
            (&plan["gone"], &plan["gone_names"]),
            (&json!(1), &json!(["robin"]))
        );
        let new = server.back_up().await;
        let plan = restore(&mut server, &new).await;
        assert_eq!(
            (&plan["gone"], &plan["gone_names"]),
            (&json!(0), &json!([]))
        );
        // Nor on a new machine, by the copy or by the backup's own record.
        server.app.record.copy(&server.app.db).await.unwrap();
        for from in ["copy", "nowhere"] {
            let machine = new_machine(&server).await;
            if from == "nowhere" {
                for file in fs::read_dir(machine.backups()).unwrap() {
                    let path = file.unwrap().path();
                    if path.extension().is_some_and(|ending| ending == "json") {
                        fs::remove_file(path).unwrap();
                    }
                }
            }
            let chosen = choice(&new);
            let plan = with_code(&machine, "POST /v1/setup/restore", chosen)
                .await
                .body["plan"]
                .take();
            assert_eq!(
                (&plan["record_from"], &plan["gone"]),
                (&json!(from), &json!(0))
            );
        }
    }

    /// Two machines that went their own ways can get to the same number.
    #[tokio::test]
    async fn an_equal_number_does_not_hide_that_someone_was_removed() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let robin = server.add(&admin, "robin", "regular").await;
        let mut change = server.app.db.begin().await.unwrap();
        let mut record = Record::of(&mut change).await.unwrap();
        record.accounts.retain(|line| line.account_id != robin);
        let number = record.change;
        apply(&mut change, &record, Case::Own, number)
            .await
            .unwrap();
        assert!(line(&mut change, &robin).await.was_removed);
    }

    /// The copy beside the backups can be missing. What this machine knew before the mistake still counts.
    #[tokio::test]
    async fn another_servers_backup_by_mistake_makes_nobody_forgotten() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let id = server.add(&admin, "robin", "regular").await;
        let right = server.back_up().await;
        let remove = format!("DELETE /v1/accounts/{id}");
        assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 200);
        let other = TestServer::new().await;
        let wrong = other.back_up().await;
        let (from, to) = (
            other.backups().join(&wrong),
            server.backups().join("wrong.zip"),
        );
        fs::copy(from, to).unwrap();
        restore(&mut server, "wrong.zip").await;
        server.recover("alex").await;
        assert_eq!(
            restore(&mut server, &right).await["record_from"],
            "this_machine"
        );
        assert_eq!(robin(&server).await, (json!(true), false));
    }

    #[tokio::test]
    async fn the_answer_says_who_can_sign_in_as_things_are_then() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let backup = server.back_up().await;
        let chosen = choice(&backup);
        let plan = server.ask(&admin, "POST /v1/restore", chosen).await.body["plan"].take();
        assert_eq!(plan["recovery_command"], Value::Null);
        let new = json!({"current": ADMIN_PASSWORD, "new": NEW_PASSWORD});
        let changed = server.ask(&admin, "POST /v1/me/password", new).await;
        assert!(changed.status < 300, "{}", changed.body);
        let answer = json!({"id": plan["id"]});
        let start = async || {
            server
                .ask(&admin, "POST /v1/restore/start", answer.clone())
                .await
        };
        assert_eq!(start().await.body["recovery_command"], RECOVERY);
        // The second click.
        let again = start().await;
        assert_eq!(again.status, 409);
        let message = again.body["message"].as_str().unwrap();
        assert!(message.contains("running already"), "{message}");
        // It names a command that someone can run too early. That would change the data that goes.
        let password = NEW_PASSWORD.into();
        let password = server
            .app
            .passwords
            .make(&password, "alex", accounts::Role::Admin);
        let password = password.await.unwrap();
        let (db, config) = (&server.app.db, server.config());
        let early = accounts::recover_admin(db, config, "alex", &password, 0).await;
        assert!(matches!(early.unwrap_err().error, ErrorCode::Conflict));
        let new = json!({"current": NEW_PASSWORD, "new": "four tall ships in the morning"});
        let early = server.ask(&admin, "POST /v1/me/password", new).await;
        assert_eq!(early.status, 409, "{}", early.body);
        server.start_again().await;
        assert_eq!(off(&server).await, json!({"alex": ["needs_password"]}));
    }

    #[tokio::test]
    async fn a_name_that_is_no_text_does_not_stop_the_way_back() {
        let mut server = TestServer::new().await;
        let backup = server.back_up().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        sqlx::query("UPDATE accounts SET name = CAST(x'ff41' AS TEXT) WHERE id = ?")
            .bind(sam)
            .execute(&server.app.db)
            .await
            .unwrap();
        let plan = restore(&mut server, &backup).await;
        assert_eq!(plan["gone_names"], json!(["\u{fffd}A"]));
        assert_eq!(off(&server).await, json!({"alex": []}));
    }
}
