//! Scheduled jobs: each runs again a fixed time after its last finished run, also across restarts.

use std::{
    future::Future,
    time::{Duration, SystemTime},
};

use anyhow::Result;
use sqlx::{FromRow, SqlitePool};
use tokio::{sync::watch, task::JoinSet, time};

use crate::logging::redact;

const FIRST_RETRY: Duration = Duration::from_secs(60);
// Sleeping in short steps notices a changed clock and a machine that was suspended.
const LONGEST_SLEEP: Duration = Duration::from_secs(60 * 60);

pub struct Jobs {
    db: SqlitePool,
    stop: watch::Sender<()>,
    loops: JoinSet<()>,
}

impl Jobs {
    pub fn new(db: SqlitePool) -> Self {
        Self {
            db,
            stop: watch::Sender::new(()),
            loops: JoinSet::new(),
        }
    }

    /// Runs `job` when it is due, from now on. One loop per job, so it never overlaps itself.
    pub fn start<F, Fut>(&mut self, name: &'static str, every: Duration, job: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let db = self.db.clone();
        let mut stop = self.stop.subscribe();
        self.loops.spawn(async move {
            loop {
                let wait = run_if_due(&db, name, every, now, &job)
                    .await
                    .unwrap_or_else(|error| {
                        tracing::error!(job = name, %error, "can't read or save when a job ran");
                        FIRST_RETRY
                    });
                tokio::select! {
                    biased;
                    _ = stop.changed() => return,
                    () = time::sleep(wait.min(LONGEST_SLEEP)) => {}
                }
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

#[derive(FromRow)]
struct LastRun {
    finished_at: Option<i64>,
    failed_at: Option<i64>,
    failures: u32,
}

impl LastRun {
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

/// Runs the job if it is due and saves how it went. Returns how long to wait before asking again.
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
    let last: Option<LastRun> =
        sqlx::query_as("SELECT finished_at, failed_at, failures FROM jobs WHERE name = ?")
            .bind(name)
            .fetch_optional(db)
            .await?;
    let wait = last.map_or(Duration::ZERO, |last| last.wait(every, now()));
    if !wait.is_zero() {
        return Ok(wait);
    }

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
    Ok(Duration::ZERO)
}

/// Milliseconds since 1970.
fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |time| time.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    };

    use anyhow::bail;
    use tokio::sync::Semaphore;

    use super::*;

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

    #[test]
    fn a_long_row_of_failures_waits_no_longer_than_the_job_interval() {
        let last = LastRun {
            finished_at: None,
            failed_at: Some(0),
            failures: u32::MAX,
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
        let mut jobs = Jobs::new(db.clone());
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
    async fn stopping_gives_up_on_a_stuck_job() {
        let (_dir, db) = database().await;
        let mut jobs = Jobs::new(db);
        jobs.start("test", HOUR, std::future::pending::<Result<()>>);
        jobs.stop(Duration::from_millis(1)).await;
    }
}
