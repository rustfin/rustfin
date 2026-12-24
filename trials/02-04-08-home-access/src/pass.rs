// Video passes: short-lived URL tokens a TV uses to fetch one stream, with an idle timeout and a hard cap.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Never issued, or already removed.
    Unknown,
    /// Issued for a different stream (trial 4 check T4-f).
    WrongStream,
    /// No request for longer than the idle timeout.
    Idle,
    /// Older than the hard cap. Activity never extends a pass past this.
    Capped,
}

struct Pass {
    stream: String,
    created: Instant,
    last: Instant,
}

/// What `/status` shows for one live pass. Only the first 4 characters of the pass, so the
/// status page and the logs never hold a working pass.
#[derive(Debug, Serialize)]
pub struct Live {
    pub prefix: String,
    pub stream: String,
    pub idle_left_secs: u64,
    pub cap_left_secs: u64,
}

/// All passes in memory. Every method takes `now`, so tests drive the clock instead of sleeping.
pub struct Passes {
    idle: Duration,
    cap: Duration,
    map: HashMap<String, Pass>,
}

/// The part of a pass that is safe to log.
pub fn prefix(pass: &str) -> &str {
    pass.get(..4).unwrap_or(pass)
}

pub fn new_token() -> String {
    rand::random::<[u8; 24]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Passes {
    pub fn new(idle: Duration, cap: Duration) -> Self {
        Self {
            idle,
            cap,
            map: HashMap::new(),
        }
    }

    pub fn idle(&self) -> Duration {
        self.idle
    }

    pub fn issue(&mut self, stream: &str, now: Instant) -> String {
        let token = new_token();
        self.map.insert(
            token.clone(),
            Pass {
                stream: stream.to_string(),
                created: now,
                last: now,
            },
        );
        token
    }

    /// Checks a pass for a stream. A good use counts as activity and extends the idle timeout,
    /// never past the hard cap. A dead pass is removed so it can never come back.
    pub fn touch(&mut self, token: &str, stream: &str, now: Instant) -> Result<(), Denied> {
        let p = self.map.get_mut(token).ok_or(Denied::Unknown)?;
        let verdict = if now.saturating_duration_since(p.created) > self.cap {
            Err(Denied::Capped)
        } else if now.saturating_duration_since(p.last) > self.idle {
            Err(Denied::Idle)
        } else if p.stream != stream {
            // A wrong-stream request does not kill the pass: it may be a mistyped URL.
            return Err(Denied::WrongStream);
        } else {
            p.last = now;
            Ok(())
        };
        if verdict.is_err() {
            self.map.remove(token);
        }
        verdict
    }

    /// The stream a pass was issued for, if the pass exists (alive or not yet reaped).
    pub fn stream_of(&self, token: &str) -> Option<&str> {
        self.map.get(token).map(|p| p.stream.as_str())
    }

    /// Removes every dead pass and returns them, so the caller can stop their FFmpeg.
    pub fn reap(&mut self, now: Instant) -> Vec<String> {
        let (idle, cap) = (self.idle, self.cap);
        let dead: Vec<String> = self
            .map
            .iter()
            .filter(|(_, p)| {
                now.saturating_duration_since(p.created) > cap
                    || now.saturating_duration_since(p.last) > idle
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in &dead {
            self.map.remove(k);
        }
        dead
    }

    pub fn live(&self, now: Instant) -> Vec<Live> {
        self.map
            .iter()
            .map(|(k, p)| Live {
                prefix: prefix(k).to_string(),
                stream: p.stream.clone(),
                idle_left_secs: self
                    .idle
                    .saturating_sub(now.saturating_duration_since(p.last))
                    .as_secs(),
                cap_left_secs: self
                    .cap
                    .saturating_sub(now.saturating_duration_since(p.created))
                    .as_secs(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn passes() -> (Passes, Instant) {
        (Passes::new(120 * S, 600 * S), Instant::now())
    }

    #[test]
    fn fresh_pass_works_and_unknown_does_not() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        assert_eq!(tok.len(), 48);
        assert_eq!(p.touch(&tok, "test", t0), Ok(()));
        assert_eq!(p.touch("nope", "test", t0), Err(Denied::Unknown));
    }

    #[test]
    fn expires_after_idle_timeout() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        assert_eq!(p.touch(&tok, "test", t0 + 121 * S), Err(Denied::Idle));
        // Gone for good, even if asked again at an earlier-looking time.
        assert_eq!(p.touch(&tok, "test", t0), Err(Denied::Unknown));
    }

    #[test]
    fn each_use_extends_the_idle_timeout() {
        let (mut p, t0) = (Passes::new(120 * S, 3600 * S), Instant::now());
        let tok = p.issue("test", t0);
        // Uses every 100 s keep it alive well past one idle period.
        for i in 1..=5 {
            assert_eq!(p.touch(&tok, "test", t0 + i * 100 * S), Ok(()), "use {i}");
        }
        assert!(p.reap(t0 + 500 * S + 119 * S).is_empty());
        assert_eq!(p.reap(t0 + 500 * S + 121 * S), vec![tok]);
    }

    #[test]
    fn hard_cap_wins_over_activity() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        let mut t = t0;
        while t < t0 + 600 * S {
            t += 60 * S;
            if t <= t0 + 600 * S {
                assert_eq!(p.touch(&tok, "test", t), Ok(()));
            }
        }
        assert_eq!(p.touch(&tok, "test", t0 + 601 * S), Err(Denied::Capped));
    }

    #[test]
    fn reap_removes_capped_passes_even_when_busy() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        for i in 1..=5 {
            assert_eq!(p.touch(&tok, "test", t0 + i * 100 * S), Ok(()));
        }
        assert_eq!(p.touch(&tok, "test", t0 + 590 * S), Ok(()));
        assert_eq!(p.reap(t0 + 601 * S), vec![tok]);
        assert!(p.live(t0 + 601 * S).is_empty());
    }

    #[test]
    fn wrong_stream_is_refused_but_pass_survives() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        assert_eq!(p.touch(&tok, "other", t0), Err(Denied::WrongStream));
        assert_eq!(p.touch(&tok, "test", t0 + S), Ok(()));
    }

    #[test]
    fn status_shows_only_a_prefix_and_time_left() {
        let (mut p, t0) = passes();
        let tok = p.issue("test", t0);
        let live = p.live(t0 + 20 * S);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].prefix, &tok[..4]);
        assert_eq!(live[0].idle_left_secs, 100);
        assert_eq!(live[0].cap_left_secs, 580);
    }

    #[test]
    fn tokens_are_unique() {
        let set: std::collections::HashSet<String> = (0..1000).map(|_| new_token()).collect();
        assert_eq!(set.len(), 1000);
    }
}
