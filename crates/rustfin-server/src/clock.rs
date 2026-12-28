//! The time, from one place that tests can move.

use std::time::SystemTime;
#[cfg(test)]
use std::{
    sync::{
        Arc,
        OnceLock,
        atomic::{AtomicI64, Ordering::SeqCst},
    },
    time::Duration,
};

pub const SECOND: i64 = 1000;
pub const MINUTE: i64 = 60 * SECOND;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// Milliseconds since 1970.
pub fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |time| time.as_millis() as i64)
}

/// `2026-01-31 23:59:59`, in UTC. For the console and the names of files.
pub fn show(milliseconds: i64) -> String {
    let time = time::OffsetDateTime::from_unix_timestamp(milliseconds.div_euclid(SECOND));
    time.map_or_else(
        |_| "an unknown time".to_owned(),
        |t| {
            let (year, month, day) = t.to_calendar_date();
            let (hour, minute, second) = t.to_hms();
            let month = u8::from(month);
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
        },
    )
}

/// The same, but a test can move it.
#[derive(Clone, Default)]
pub struct Clock {
    #[cfg(test)]
    moved: Arc<AtomicI64>,
    #[cfg(test)]
    stopped_at: Arc<OnceLock<i64>>,
}

impl Clock {
    #[cfg(not(test))]
    pub fn now(&self) -> i64 {
        now()
    }

    #[cfg(test)]
    pub fn now(&self) -> i64 {
        self.stopped_at.get().copied().unwrap_or_else(now) + self.moved.load(SeqCst)
    }

    #[cfg(test)]
    pub fn move_on(&self, by: Duration) {
        self.moved.fetch_add(by.as_millis() as i64, SeqCst);
    }

    /// From now on it only moves with `move_on`, however long the test takes.
    #[cfg(test)]
    pub fn stop(&self) {
        let _ = self.stopped_at.set(now());
    }
}
