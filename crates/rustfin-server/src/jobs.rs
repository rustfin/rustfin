//! Scheduled jobs: each runs again a fixed time after its last finished run, also across restarts.
//! Admins see them and can start one now.

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};

use anyhow::Result;
use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use sqlx::{FromRow, SqliteExecutor, SqlitePool};
use tokio::{
    sync::{Notify, watch},
    task::JoinSet,
    time,
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id},
    clock::now,
    logging::redact,
    sessions::{Admin, OrKey},
};

const FIRST_RETRY: Duration = Duration::from_secs(60);
// Sleeping in short steps notices a changed clock and a machine that was suspended.
const LONGEST_SLEEP: Duration = Duration::from_secs(60 * 60);

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(start_now))
}

/// Every job there is. The loops of `Jobs` and the routes share it.
#[derive(Clone, Default)]
pub struct JobList(Arc<Mutex<Vec<Arc<Job>>>>);

struct Job {
    name: &'static str,
    every: Duration,
    /// Also true for the moment between being asked to start and starting.
    is_running: AtomicBool,
    start_now: Notify,
}

impl JobList {
    fn all(&self) -> Vec<Arc<Job>> {
        self.0.lock().expect("no panic while locked").clone()
    }

    /// After `want`: runs the job now, or once more when the run that goes on is over.
    pub fn start_wanted(&self, name: &str) {
        if let Some(job) = self.all().into_iter().find(|job| job.name == name) {
            job.is_running.store(true, SeqCst);
            job.start_now.notify_one();
        }
    }
}

/// Asks for a run, whatever failed before. A server that runs already only begins it after `start_wanted`,
/// others at their start: one that needs a restart first would use it up with its old settings.
pub async fn want(db: impl SqliteExecutor<'_>, name: &str) -> sqlx::Result<()> {
    let want = sqlx::query(
        "INSERT INTO jobs (name, is_wanted) VALUES (?, 1) ON CONFLICT DO UPDATE SET is_wanted = 1",
    );
    want.bind(name).execute(db).await.map(drop)
}

/// A run that was asked for begins. As if there had been none before: when it is cut off, the job is due at
/// the next start, and when it fails, the waits start over.
async fn begin_wanted(db: &SqlitePool, name: &str) -> sqlx::Result<()> {
    let begin = sqlx::query(
        "UPDATE jobs SET is_wanted = 0, finished_at = NULL, failures = 0
         WHERE name = ? AND is_wanted = 1",
    );
    begin.bind(name).execute(db).await.map(drop)
}

/// Saves what the run that begins goes by, for `want_if_changed`.
pub async fn goes_by(db: &SqlitePool, name: &str, what: &str) -> sqlx::Result<()> {
    let save = sqlx::query(
        "INSERT INTO jobs (name, went_by) VALUES (?, ?)
         ON CONFLICT DO UPDATE SET went_by = excluded.went_by WHERE went_by IS NOT excluded.went_by",
    );
    save.bind(name).bind(what).execute(db).await.map(drop)
}

/// Asks for a run if the last one went by something else: what went wrong then says nothing about now.
pub async fn want_if_changed(db: &SqlitePool, name: &str, what: &str) -> sqlx::Result<()> {
    let want = sqlx::query("UPDATE jobs SET is_wanted = 1 WHERE name = ? AND went_by IS NOT ?");
    want.bind(name).bind(what).execute(db).await.map(drop)
}

/// Lets a job run at once when the server starts, whenever it last ran.
pub async fn make_due(db: &SqlitePool, name: &str) -> sqlx::Result<()> {
    let forget = sqlx::query("UPDATE jobs SET finished_at = NULL, failed_at = NULL WHERE name = ?");
    forget.bind(name).execute(db).await.map(drop)
}

/// What went wrong, if the last run failed. None also when a run was asked for since, because someone did
/// something about it.
pub async fn last_error(db: &SqlitePool, name: &str) -> sqlx::Result<Option<String>> {
    let last = LastRun::read(db, name).await?;
    Ok(last.error.filter(|_| last.failures > 0 && !last.is_wanted))
}

pub struct Jobs {
    db: SqlitePool,
    list: JobList,
    stop: watch::Sender<()>,
    loops: JoinSet<()>,
}

impl Jobs {
    pub fn new(db: SqlitePool, list: JobList) -> Self {
        Self {
            db,
            list,
            stop: watch::Sender::new(()),
            loops: JoinSet::new(),
        }
    }

    /// Runs `run` when it is due or an admin asks, from now on. One loop per job, so it never
    /// overlaps itself.
    pub fn start<F, Fut>(&mut self, name: &'static str, every: Duration, run: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let db = self.db.clone();
        let mut stop = self.stop.subscribe();
        let job = Arc::new(Job {
            name,
            every,
            is_running: AtomicBool::new(false),
            start_now: Notify::new(),
        });
        let mut list = self.list.0.lock().expect("no panic while locked");
        list.push(job.clone());
        self.loops.spawn(async move {
            let run = || {
                job.is_running.store(true, SeqCst);
                run()
            };
            // While the server was off, or right before. Without an answer the run says what is wrong.
            let last = LastRun::read(&db, name).await;
            let mut is_asked = last.map_or(true, |last| last.is_wanted);
            loop {
                let done = if is_asked {
                    let run = async {
                        begin_wanted(&db, name).await?;
                        run_now(&db, name, now, &run).await
                    };
                    run.await.map(|()| Duration::ZERO)
                } else {
                    run_if_due(&db, name, every, now, &run).await
                };
                // Not after only looking: an admin can have asked for a start in the meantime.
                if done.as_ref().map_or(true, Duration::is_zero) {
                    job.is_running.store(false, SeqCst);
                }
                let wait = done.unwrap_or_else(|error| {
                    tracing::error!(job = name, %error, "can't read or save when a job ran");
                    FIRST_RETRY
                });
                is_asked = tokio::select! {
                    biased;
                    _ = stop.changed() => return,
                    () = job.start_now.notified() => true,
                    () = time::sleep(wait.min(LONGEST_SLEEP)) => false,
                };
            }
        });
    }

    /// Starts no more jobs and waits up to `grace` for the running ones.
    pub async fn stop(self, grace: Duration) {
        let Self {
            stop, mut loops, ..
        } = self;
        drop(stop);
        let finished = time::timeout(grace, async { while loops.join_next().await.is_some() {} });
        if finished.await.is_err() {
            tracing::warn!("a job was still running at exit: it runs again at the next start");
        }
    }
}

#[derive(Default, FromRow)]
struct LastRun {
    finished_at: Option<i64>,
    failed_at: Option<i64>,
    failures: u32,
    error: Option<String>,
    is_wanted: bool,
}

impl LastRun {
    async fn read(db: &SqlitePool, name: &str) -> sqlx::Result<Self> {
        let last = sqlx::query_as(
            "SELECT finished_at, failed_at, failures, error, is_wanted FROM jobs WHERE name = ?",
        );
        let last = last.bind(name).fetch_optional(db).await?;
        Ok(last.unwrap_or_default())
    }

    /// How long until the job is due. Zero means now.
    fn wait(&self, every: Duration, now: i64) -> Duration {
        let (last, gap) = if self.failures > 0 {
            let doubled = FIRST_RETRY.saturating_mul(2u32.saturating_pow(self.failures - 1));
            (self.failed_at, doubled.min(every))
        } else {
            (self.finished_at, every)
        };
        // A last run in the future means the clock was set back: run now rather than wait for it.
        let since = last.and_then(|last| u64::try_from(now - last).ok());
        since.map_or(Duration::ZERO, |since| {
            gap.saturating_sub(Duration::from_millis(since))
        })
    }
}

/// Runs the job if it is due and saves how it went. Returns how long to wait before asking again:
/// zero after a run.
async fn run_if_due<F, Fut>(
    db: &SqlitePool,
    name: &str,
    every: Duration,
    now: impl Fn() -> i64,
    job: &F,
) -> sqlx::Result<Duration>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    let wait = LastRun::read(db, name).await?.wait(every, now());
    if wait.is_zero() {
        run_now(db, name, now, job).await?;
    }
    Ok(wait)
}

/// Runs the job and saves how it went.
async fn run_now<F, Fut>(
    db: &SqlitePool,
    name: &str,
    now: impl Fn() -> i64,
    job: &F,
) -> sqlx::Result<()>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    // Its own task, so a panic counts as a failure and doesn't end the loop.
    let mut task = JoinSet::new();
    task.spawn(job());
    let result = match task.join_next().await {
        Some(Ok(result)) => result.map_err(|error| redact(&format!("{error:#}"))),
        _ => Err("it panicked".to_owned()),
    };
    match result {
        Ok(()) => {
            sqlx::query(
                "INSERT INTO jobs (name, finished_at) VALUES (?, ?)
                 ON CONFLICT DO UPDATE SET finished_at = excluded.finished_at, failures = 0",
            )
            .bind(name)
            .bind(now())
            .execute(db)
            .await?;
        }
        Err(error) => {
            tracing::error!(job = name, error, "job failed");
            sqlx::query(
                "INSERT INTO jobs (name, failed_at, failures, error) VALUES (?, ?, 1, ?)
                 ON CONFLICT DO UPDATE SET failed_at = excluded.failed_at,
                     failures = failures + 1, error = excluded.error",
            )
            .bind(name)
            .bind(now())
            .bind(error)
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

/// A scheduled job.
#[derive(Serialize, ToSchema)]
struct JobState {
    name: &'static str,
    is_running: bool,
    /// When its last run ended, in milliseconds since 1970. None: it never ran, or it starts over: since a
    /// restart, or because of something new such as a token.
    last_run_at: Option<i64>,
    /// When it runs again by itself, in milliseconds since 1970.
    next_run_at: i64,
    /// What went wrong, if its last run failed.
    last_error: Option<String>,
}

/// The scheduled jobs. For admins, and their API keys.
#[utoipa::path(
    get,
    path = "/jobs",
    operation_id = "listJobs",
    responses((status = 200, description = "The jobs", body = Vec<JobState>), GuardErrors, CommonErrors)
)]
async fn list(_by: OrKey<Admin>, State(app): State<App>) -> Result<Json<Vec<JobState>>, Failure> {
    let mut jobs = Vec::new();
    for job in app.jobs.all() {
        // First, so that a run that ends in between is in what is read next.
        let is_running = job.is_running.load(SeqCst);
        let last = LastRun::read(&app.db, job.name).await?;
        let now = app.clock.now();
        jobs.push(JobState {
            name: job.name,
            is_running,
            last_run_at: last.finished_at.max(last.failed_at),
            next_run_at: now + last.wait(job.every, now).as_millis() as i64,
            last_error: last.error.filter(|_| last.failures > 0),
        });
    }
    Ok(Json(jobs))
}

/// Start a job now. For admins, and their API keys.
#[utoipa::path(
    post,
    path = "/jobs/{name}/start",
    operation_id = "startJob",
    params(("name" = String, Path)),
    responses(
        (status = 204, description = "It starts"),
        (status = 404, description = "No such job", body = ApiError),
        (status = 409, description = "It is running", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn start_now(
    _by: OrKey<Admin>,
    State(app): State<App>,
    Id(name): Id,
) -> Result<StatusCode, Failure> {
    let job = app.jobs.all().into_iter().find(|job| job.name == name);
    let job =
        job.ok_or_else(|| Failure::from(ErrorCode::NotFound).message("There is no such job."))?;
    if job.is_running.swap(true, SeqCst) {
        return Err(Failure::from(ErrorCode::Conflict).message("This job is running already."));
    }
    job.start_now.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    };

    use anyhow::bail;
    use serde_json::Value;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::testing::TestServer;

    const HOUR: Duration = Duration::from_secs(3600);
    const MINUTE: i64 = 60_000;

    async fn database() -> (tempfile::TempDir, SqlitePool) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(dir.path()).await.unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn runs_when_due_and_retries_failures_with_a_growing_wait() {
        let (_dir, db) = database().await;
        let runs = AtomicU32::new(0);
        let fail = AtomicBool::new(false);
        let job = || {
            runs.fetch_add(1, SeqCst);
            let fail = fail.load(SeqCst);
            async move {
                if fail {
                    bail!("no luck with rf_k_MARKED")
                }
                Ok(())
            }
        };
        // (minutes on the clock, does the job fail, runs so far, minutes to wait afterwards)
        for (minute, failing, total, wait) in [
            (0, false, 1, 60),   // never ran: due at once
            (59, false, 1, 1),   // not due yet
            (60, true, 2, 1),    // due, fails: try again in 1 minute
            (61, true, 3, 2),    // then 2
            (63, true, 4, 4),    // then 4
            (67, false, 5, 60),  // works again: back to every hour
            (500, false, 6, 60), // overdue: runs once, not once for each missed hour
            (100, false, 7, 60), // the clock was set back
        ] {
            fail.store(failing, SeqCst);
            let look = || run_if_due(&db, "test", HOUR, || minute * MINUTE, &job);
            let mut next = look().await.unwrap();
            if next.is_zero() {
                next = look().await.unwrap();
            }
            let seen = (runs.load(SeqCst), next.as_secs() / 60);
            assert_eq!(seen, (total, wait), "at minute {minute}");
        }
        let saved: (i64, String) = sqlx::query_as("SELECT failed_at, error FROM jobs")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(saved, (63 * MINUTE, "no luck with rf_k_…".to_owned()));
    }

    #[tokio::test]
    async fn a_job_made_due_runs_and_what_went_wrong_stays_known_until_then() {
        let (_dir, db) = database().await;
        let runs = AtomicU32::new(0);
        let job = || {
            runs.fetch_add(1, SeqCst);
            async { bail!("no luck") }
        };
        let look = async || {
            run_if_due(&db, "test", HOUR, || 0, &job).await.unwrap();
            runs.load(SeqCst)
        };
        let error = async || last_error(&db, "test").await.unwrap();
        assert_eq!(error().await, None);
        assert_eq!((look().await, look().await), (1, 1));
        make_due(&db, "test").await.unwrap();
        assert_eq!(error().await.as_deref(), Some("no luck"));
        assert_eq!((look().await, look().await), (2, 2));
        want(&db, "test").await.unwrap();
        assert_eq!(error().await, None);
    }

    #[tokio::test]
    async fn a_wish_for_a_run_outlives_the_run_that_goes_on_and_a_restart() {
        let (_dir, db) = database().await;
        let gate = Arc::new(Semaphore::new(0));
        let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
        // Every run fails once it is let through.
        let server = || {
            let list = JobList::default();
            let mut jobs = Jobs::new(db.clone(), list.clone());
            let (gate, started) = (gate.clone(), started.clone());
            jobs.start("test", HOUR, move || {
                started.send(()).unwrap();
                let gate = gate.clone();
                async move {
                    gate.acquire().await?.forget();
                    bail!("no luck")
                }
            });
            (jobs, list)
        };
        let failures = async |expected: i64| {
            let read = "SELECT failures FROM jobs WHERE is_wanted = 0";
            // A test that hangs here has failed.
            while sqlx::query_scalar(read).fetch_optional(&db).await.unwrap() != Some(expected) {
                time::sleep(Duration::from_millis(5)).await;
            }
        };
        let failed_often = "UPDATE jobs SET failures = 9";

        // In the server itself: the run that goes on has failed often, and the next one begins right after.
        let (jobs, list) = server();
        starts.recv().await.unwrap();
        want(&db, "test").await.unwrap();
        list.start_wanted("test");
        sqlx::query(failed_often).execute(&db).await.unwrap();
        gate.add_permits(1);
        starts.recv().await.unwrap();
        gate.add_permits(1);
        failures(1).await;

        // By a command, while a run goes on: it is for the next start.
        want(&db, "test").await.unwrap();
        list.start_wanted("test");
        starts.recv().await.unwrap();
        want(&db, "test").await.unwrap();
        gate.add_permits(1);
        jobs.stop(HOUR).await;
        sqlx::query(failed_often).execute(&db).await.unwrap();
        assert!(starts.is_empty());

        // Cut off in the middle of it, so it begins again at the start after.
        for _ in 0..2 {
            let (jobs, _) = server();
            starts.recv().await.unwrap();
            jobs.stop(Duration::ZERO).await;
        }
        let (jobs, _) = server();
        starts.recv().await.unwrap();
        gate.add_permits(1);
        failures(1).await;
        jobs.stop(HOUR).await;
        // And only once.
        let (jobs, _) = server();
        jobs.stop(HOUR).await;
        assert!(starts.is_empty());
    }

    #[test]
    fn a_long_row_of_failures_waits_no_longer_than_the_job_interval() {
        let last = LastRun {
            failed_at: Some(0),
            failures: u32::MAX,
            ..Default::default()
        };
        assert_eq!(last.wait(HOUR, 0), HOUR);
    }

    #[tokio::test]
    async fn a_panic_is_a_failure() {
        let (_dir, db) = database().await;
        let job = || async { panic!("on purpose") };
        run_if_due(&db, "test", HOUR, || 0, &job).await.unwrap();
        let failures: i64 = sqlx::query_scalar("SELECT failures FROM jobs")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(failures, 1);
    }

    #[tokio::test]
    async fn never_overlaps_and_stopping_waits_for_a_running_job() {
        let (_dir, db) = database().await;
        let gate = Arc::new(Semaphore::new(0));
        let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
        let mut jobs = Jobs::new(db.clone(), JobList::default());
        let job_gate = gate.clone();
        // Due again at once, all the time.
        jobs.start("test", Duration::ZERO, move || {
            started.send(()).unwrap();
            let gate = job_gate.clone();
            async move {
                gate.acquire().await?.forget();
                Ok(())
            }
        });
        starts.recv().await.unwrap();
        gate.add_permits(1);
        starts.recv().await.unwrap();

        let stopping = tokio::spawn(jobs.stop(HOUR));
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(starts.is_empty(), "started while the last run was going");
        assert!(!stopping.is_finished(), "left a running job behind");
        gate.add_permits(1);
        stopping.await.unwrap();
        assert!(starts.recv().await.is_none(), "started after the stop");
    }

    #[tokio::test]
    async fn admins_see_the_jobs_and_start_one_but_never_two_at_once() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let gate = Arc::new(Semaphore::new(1));
        let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
        let mut jobs = Jobs::new(server.app.db.clone(), server.app.jobs.clone());
        let job_gate = gate.clone();
        jobs.start("scan & sort", HOUR, move || {
            started.send(()).unwrap();
            let gate = job_gate.clone();
            async move {
                gate.acquire().await?.forget();
                bail!("no luck")
            }
        });
        let list = async || {
            let answer = server.ask(&admin, "GET /v1/jobs", Value::Null).await;
            answer.body[0].clone()
        };
        let start = async || {
            let what = "POST /v1/jobs/scan%20%26%20sort/start";
            server.ask(&admin, what, Value::Null).await.status
        };
        let ended = async || {
            // Until its loop has saved how it went. A test that hangs here has failed.
            loop {
                let job = list().await;
                if job["is_running"] == false && !job["last_run_at"].is_null() {
                    return job;
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        };
        // Due at once, because it never ran.
        starts.recv().await.unwrap();
        let job = ended().await;
        assert_eq!(
            (&job["name"], &job["last_error"]),
            (&"scan & sort".into(), &"no luck".into())
        );
        // The first retry comes a minute after a failure.
        let wait = job["next_run_at"].as_i64().unwrap() - job["last_run_at"].as_i64().unwrap();
        assert_eq!(wait, MINUTE);

        assert_eq!(start().await, 204);
        assert_eq!(list().await["is_running"], true);
        assert_eq!(start().await, 409);
        starts.recv().await.unwrap();
        assert_eq!(start().await, 409);
        gate.add_permits(1);
        ended().await;
        assert!(starts.is_empty(), "a refused start ran after all");
        assert_eq!(start().await, 204);
        starts.recv().await.unwrap();
        let answer = server
            .ask(&admin, "POST /v1/jobs/none/start", Value::Null)
            .await;
        assert_eq!(answer.status, 404);
    }

    #[tokio::test]
    async fn stopping_gives_up_on_a_stuck_job() {
        let (_dir, db) = database().await;
        let mut jobs = Jobs::new(db, JobList::default());
        jobs.start("test", HOUR, std::future::pending::<Result<()>>);
        jobs.stop(Duration::from_millis(1)).await;
    }
}
