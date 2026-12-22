//! The time, from one place that tests can move.

use std::time::SystemTime;
#[cfg(test)]
use std::{
    sync::{
        Arc,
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

/// The same, but a test can move it.
#[derive(Clone, Default)]
pub struct Clock {
    #[cfg(test)]
    moved: Arc<AtomicI64>,
}

impl Clock {
    #[cfg(not(test))]
    pub fn now(&self) -> i64 {
        now()
    }

    #[cfg(test)]
    pub fn now(&self) -> i64 {
        now() + self.moved.load(SeqCst)
    }

    #[cfg(test)]
    pub fn move_on(&self, by: Duration) {
        self.moved.fetch_add(by.as_millis() as i64, SeqCst);
    }
}
