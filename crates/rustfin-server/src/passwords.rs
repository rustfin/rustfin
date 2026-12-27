//! Passwords and PINs: hashing and checking them, and which rule each one meets.

use std::{sync::Arc, time::Duration};

use argon2::{Argon2, Params, PasswordHasher, PasswordVerifier, password_hash::phc::PasswordHash};
use data_encoding::HEXUPPER;
use secrecy::ExposeSecret;
use sha2::Sha512;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use unicode_normalization::UnicodeNormalization;
use zxcvbn::{Score, zxcvbn};

use crate::{
    accounts::Role,
    api::{ErrorCode, Failure},
    logging::Secret,
};

/// Each takes 19 MiB while it runs.
const HASHES_AT_ONCE: usize = 2;
const LONGEST_QUEUE: Duration = Duration::from_secs(5);
const LONGEST: usize = 256;
/// Jellyfin uses 210,000. More than this in a file someone made could keep the server busy for hours.
const MOST_ROUNDS: u32 = 1_000_000;

#[derive(Clone)]
pub struct Passwords(Arc<Semaphore>);

/// A new password, ready to be saved.
pub struct NewPassword {
    pub hash: String,
    /// Changes with the password, so anything that remembers a stamp knows when it is out of date.
    pub stamp: String,
    pub meets: Option<Role>,
}

pub const ADMIN_PIN_DIGITS: usize = 6;

/// A new PIN, ready to be saved.
pub struct NewPin {
    pub hash: String,
    /// Changes with the PIN.
    pub stamp: String,
    pub digits: usize,
}

/// What is known about a password once it was typed right.
pub struct Right {
    pub meets: Option<Role>,
    /// Takes the place of a hash that came from Jellyfin.
    pub better_hash: Option<String>,
}

impl Passwords {
    pub fn new() -> Self {
        Self(Arc::new(Semaphore::new(HASHES_AT_ONCE)))
    }

    /// Checks a password against the `stored` hash. Without one it takes as long and is always wrong.
    pub async fn check(
        &self,
        typed: &Secret,
        stored: Option<String>,
        name: &str,
    ) -> Result<Option<Right>, Failure> {
        let (typed, name) = (typed.clone(), name.to_owned());
        self.take_turn(move || check(text(&typed), stored.as_deref(), &name))
            .await
    }

    /// Hashes a new password, if it is good enough for `role`.
    pub async fn make(
        &self,
        typed: &Secret,
        name: &str,
        role: Role,
    ) -> Result<NewPassword, Failure> {
        let (typed, name) = (typed.clone(), name.to_owned());
        self.take_turn(move || {
            let typed = text(&typed);
            let meets = meets(typed, &name);
            if !good_enough(meets, role) {
                return Err(too_weak(typed, role));
            }
            Ok(NewPassword {
                hash: hash(typed),
                stamp: crate::db::random_id(),
                meets,
            })
        })
        .await?
    }

    /// Hashes a new PIN, if it is good enough for `role`. `check` checks it later, like a password.
    pub async fn make_pin(&self, typed: &Secret, role: Role) -> Result<NewPin, Failure> {
        let typed = typed.clone();
        self.take_turn(move || {
            let typed = text(&typed);
            if let Some(problem) = pin_problem(typed, role) {
                return Err(Failure::from(ErrorCode::UnprocessableEntity).message(problem));
            }
            Ok(NewPin {
                hash: hash(typed),
                stamp: crate::db::random_id(),
                digits: typed.len(),
            })
        })
        .await?
    }

    /// From now on it is too busy for everyone.
    #[cfg(test)]
    pub fn be_too_busy(&self) {
        self.0.close();
    }

    /// Runs `work` off the threads that answer requests, and never more than a few at once.
    async fn take_turn<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Failure> {
        let turn = tokio::time::timeout(LONGEST_QUEUE, self.0.clone().acquire_owned()).await;
        let Ok(Ok(turn)) = turn else {
            return Err(Failure::from(ErrorCode::ServiceUnavailable)
                .message("Too many people are signing in. Try again in a moment.")
                .retry_after(LONGEST_QUEUE));
        };
        let work = tokio::task::spawn_blocking(move || {
            // Moved in: when the visitor leaves, the work still goes on and still takes its turn.
            let _turn = turn;
            work()
        });
        work.await
            .map_err(|_| Failure::from(ErrorCode::InternalServerError))
    }
}

/// Whether a password that `meets` a rule is good enough for `role`.
pub fn good_enough(meets: Option<Role>, role: Role) -> bool {
    meets == Some(Role::Admin) || meets == Some(role)
}

#[expect(clippy::disallowed_methods, reason = "to hash and judge it")]
fn text(password: &Secret) -> &str {
    password.expose_secret()
}

fn too_long(password: &str) -> bool {
    password.chars().nth(LONGEST).is_some()
}

/// So that one password typed on two keyboards is the same bytes.
fn normal(password: &str) -> String {
    password.nfc().collect()
}

fn hash(password: &str) -> String {
    let argon2 = Argon2::default();
    #[cfg(test)]
    tests::count(argon2.params());
    let hash = argon2.hash_password(normal(password).as_bytes());
    hash.expect("the system has random numbers for the salt")
        .to_string()
}

fn check(typed: &str, stored: Option<&str>, name: &str) -> Option<Right> {
    if too_long(typed) {
        return None;
    }
    let Some(stored) = stored else {
        hash(typed);
        return None;
    };
    // As typed, because Jellyfin didn't normalize.
    let from_jellyfin = jellyfin_matches(typed.as_bytes(), stored);
    let right = from_jellyfin.unwrap_or_else(|| {
        if !is_like_ours(stored) {
            tracing::error!("a saved password isn't hashed like ours, so it needs a new one");
            return false;
        }
        #[cfg(test)]
        tests::count(&Params::try_from(&PasswordHash::new(stored).unwrap()).unwrap());
        match Argon2::default().verify_password(normal(typed).as_bytes(), stored) {
            Err(error) if error != argon2::password_hash::Error::PasswordInvalid => {
                tracing::error!(%error, "a saved password can't be read, so it needs a new one");
                false
            }
            result => result.is_ok(),
        }
    });
    right.then(|| Right {
        meets: meets(typed, name),
        better_hash: from_jellyfin.map(|_| hash(typed)),
    })
}

/// Whether checking it takes about as much as one of ours. One from a made-up backup can ask for all the
/// memory, or for years.
fn is_like_ours(stored: &str) -> bool {
    let hash = PasswordHash::new(stored).ok();
    let cost = hash.and_then(|hash| Params::try_from(&hash).ok());
    cost.is_some_and(|cost| {
        cost.m_cost() <= 4 * Params::DEFAULT_M_COST
            && cost.t_cost() <= 4 * Params::DEFAULT_T_COST
            && cost.p_cost() <= 4 * Params::DEFAULT_P_COST
    })
}

/// Whether we would check a password against this hash.
pub fn can_check(stored: &str) -> bool {
    from_jellyfin(stored).is_some() || is_like_ours(stored)
}

/// Reads `$PBKDF2-SHA512$iterations=210000$<salt>$<hash>`, both in hex. None when it is something else.
fn from_jellyfin(stored: &str) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    let stored = stored.strip_prefix("$PBKDF2-SHA512$iterations=")?;
    let (rounds, rest) = stored.split_once('$')?;
    let (salt, expected) = rest.split_once('$')?;
    let rounds = rounds
        .parse()
        .ok()
        .filter(|n| (1..=MOST_ROUNDS).contains(n))?;
    let salt = HEXUPPER.decode(salt.as_bytes()).ok()?;
    let expected = HEXUPPER.decode(expected.as_bytes()).ok()?;
    Some((rounds, salt, expected))
}

fn jellyfin_matches(typed: &[u8], stored: &str) -> Option<bool> {
    let (rounds, salt, expected) = from_jellyfin(stored)?;
    let found: [u8; 64] = pbkdf2::pbkdf2_hmac_array::<Sha512, 64>(typed, &salt, rounds);
    Some(found.ct_eq(&expected[..]).into())
}

const fn shortest(role: Role) -> usize {
    match role {
        Role::Admin => 15,
        Role::Regular => 8,
    }
}

/// The strictest rule this password meets.
fn meets(password: &str, name: &str) -> Option<Role> {
    if too_long(password) {
        return None;
    }
    let password = normal(password);
    let length = password.chars().count();
    let score = zxcvbn(&password, &[name, "rustfin", "jellyfin"]).score();
    [(Role::Admin, Score::Three), (Role::Regular, Score::Two)]
        .into_iter()
        .find(|&(role, least)| length >= shortest(role) && score >= least)
        .map(|(role, _)| role)
}

fn pin_problem(pin: &str, role: Role) -> Option<&'static str> {
    let digits = pin.as_bytes();
    if !(4..=8).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return Some("A PIN has 4 to 8 digits, and nothing else.");
    }
    if role == Role::Admin && digits.len() < ADMIN_PIN_DIGITS {
        return Some("An admin's PIN needs at least 6 digits.");
    }
    // 1111 and 1212: every digit is the same as the one two places before.
    let repeats = digits.windows(3).all(|three| three[0] == three[2]);
    // 1234 and 4321, also past the zero.
    let runs = |step: u8| {
        let mut pairs = digits.windows(2);
        pairs.all(|two| (two[0] - b'0' + step) % 10 == two[1] - b'0')
    };
    (repeats || runs(1) || runs(9))
        .then_some("This PIN is too easy to guess. Don't repeat or count.")
}

fn too_weak(password: &str, role: Role) -> Failure {
    let message = if too_long(password) {
        "This password is too long. Use at most 256 characters."
    } else if normal(password).chars().count() >= shortest(role) {
        "This password is too easy to guess. Try a few words that have nothing to do with each other."
    } else if role == Role::Admin {
        "This password is too short. An admin's needs at least 15 characters."
    } else {
        "This password is too short. Use at least 8 characters."
    };
    Failure::from(ErrorCode::PasswordTooWeak).message(message)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// How many KiB this thread has filled for hashes. That is what they cost, on every machine.
        static FILLED: Cell<u64> = const { Cell::new(0) };
    }

    pub fn count(cost: &Params) {
        let more = u64::from(cost.m_cost()) * u64::from(cost.t_cost());
        FILLED.set(FILLED.get() + more);
    }

    // Made with Python's hashlib and checked with OpenSSL, for the password "Zoë's old password"
    // with an "ë" of one character. The form is the one in docs/trials/06-jellyfin-backups.md.
    const JELLYFIN: &str = "$PBKDF2-SHA512$iterations=210000$000102030405060708090A0B0C0D0E0F$89DAD552B0560A9ED2FD99F841531C418B8E9B82ACCE6AE85EEA3F7179716FA6460AE8860DBEE19F56775E6E01BB260AC18C6E1132BD3D9A7EDA03A91C798E6F";

    #[test]
    fn a_password_from_jellyfin_is_checked_as_typed_and_gets_our_own_hash() {
        let right = check("Zo\u{eb}'s old password", Some(JELLYFIN), "zoe").unwrap();
        let ours = right.better_hash.unwrap();
        assert!(
            ours.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{ours}"
        );
        // The same letters as other keyboards send them: two characters for the "ë".
        let split = "Zoe\u{308}'s old password";
        assert!(check(split, Some(JELLYFIN), "zoe").is_none());
        let right = check(split, Some(&ours), "zoe").unwrap();
        assert!(right.better_hash.is_none());
        assert!(check("Zoe's old password", Some(&ours), "zoe").is_none());
        for damaged in [
            "",
            "$PBKDF2-SHA512$iterations=0$00$00",
            // Right for an empty password, but with one round more than we do.
            "$PBKDF2-SHA512$iterations=1000001$000102030405060708090A0B0C0D0E0F$21693555215E87B449200FB8FAD944F8747140D5AB224230144AD4D013FEDCD339BF0A469979F53B1265E00DD05E25DB116E534AD1CD5063EB5291C1E320D958",
            "$PBKDF2-SHA512$iterations=1$00$",
            "$PBKDF2-SHA512$iterations=1$zz$00",
        ] {
            assert!(check("", Some(damaged), "zoe").is_none(), "{damaged}");
        }
    }

    #[test]
    fn a_password_is_judged_by_length_and_by_how_easy_it_is_to_guess() {
        let admin = Some(Role::Admin);
        let regular = Some(Role::Regular);
        for (password, expected) in [
            ("purple tractor eats soup", admin),
            ("vK8#qLz2!mRw9", regular), // 13 characters
            ("soupy tractor", regular),
            ("vK8#qLz", None), // 7
            ("password1234567", None),
            ("iloveyouiloveyou", None),
            ("rustfinrustfinrustfin", None),
            ("robinrobinrobin", None),
            ("", None),
        ] {
            assert_eq!(meets(password, "robin"), expected, "{password}");
        }
        let long = "purple tractor eats soup ".repeat(11);
        assert_eq!(meets(&long[..LONGEST], "robin"), admin);
        assert_eq!(meets(&long[..=LONGEST], "robin"), None);
        assert!(check(&long[..=LONGEST], Some(&hash(&long[..=LONGEST])), "robin").is_none());
        assert!(good_enough(admin, Role::Regular) && !good_enough(regular, Role::Admin));
    }

    #[test]
    fn a_name_nobody_has_takes_as_long_as_a_wrong_password() {
        let stored = hash("purple tractor eats soup");
        // Not by the clock: how fast the same work goes changes all the time on a busy machine.
        let cost = |stored| {
            let before = FILLED.get();
            assert!(check("wrong", stored, "").is_none());
            FILLED.get() - before
        };
        assert_eq!(cost(None), cost(Some(&stored)));
        let default = u64::from(Params::DEFAULT_M_COST * Params::DEFAULT_T_COST);
        assert_eq!(cost(None), default);
    }

    #[tokio::test]
    async fn no_more_than_two_at_once_and_nobody_waits_longer_than_5_seconds() {
        let passwords = Passwords::new();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(std::sync::Mutex::new(wait));
        let mut running = Vec::new();
        for _ in 0..HASHES_AT_ONCE {
            let (passwords, wait) = (passwords.clone(), wait.clone());
            running.push(tokio::spawn(async move {
                passwords
                    .take_turn(move || {
                        let _ = wait.lock().unwrap().recv();
                    })
                    .await
            }));
        }
        while passwords.0.available_permits() > 0 {
            tokio::task::yield_now().await;
        }
        // Someone who gives up doesn't make room: the work itself goes on.
        running.pop().unwrap().abort();
        tokio::task::yield_now().await;
        assert_eq!(passwords.0.available_permits(), 0);

        tokio::time::pause();
        let (refused, ()) = tokio::join!(passwords.take_turn(|| ()), async {
            tokio::time::advance(LONGEST_QUEUE + Duration::from_millis(1)).await;
        });
        let refused = refused.unwrap_err();
        assert!(matches!(refused.error, ErrorCode::ServiceUnavailable));
        drop(release);
        running.pop().unwrap().await.unwrap().unwrap();
        assert!(passwords.take_turn(|| ()).await.is_ok());
    }

    /// Whoever types a name on the sign-in page starts the check, so one hash must never cost much more than
    /// another. The time is the test: the first of these would take years.
    #[test]
    fn a_hash_that_asks_for_too_much_is_not_checked() {
        let ours = hash("blue kettle sails");
        assert!(check("blue kettle sails", Some(&ours), "sam").is_some());
        for (ours_has, asks) in [
            ("t=2", "t=4294967295"),
            ("m=19456", "m=4000000"),
            ("p=1", "p=1000"),
        ] {
            let costly = ours.replace(ours_has, asks);
            assert_ne!(costly, ours);
            assert!(!is_like_ours(&costly), "{asks}");
            assert!(check("blue kettle sails", Some(&costly), "sam").is_none());
        }
    }
}
