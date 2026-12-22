//! How long to wait before the next try, after wrong passwords, which are counted here per account and
//! network, after wrong setup codes and links, and after wrong PINs, which the database counts.

use std::{
    collections::HashMap,
    hash::Hash,
    net::IpAddr,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use ipnet::Ipv6Net;

use crate::clock::{DAY, HOUR, MINUTE, SECOND};

const FREE: u32 = 5;
const FIRST_WAIT: i64 = 5 * SECOND;
const LONGEST_WAIT: i64 = 15 * MINUTE;
/// So many wrong tries in an hour on one account, from anywhere, look like an attack.
const ATTACK: usize = 50;
/// In each of the two lists.
const MOST_ENTRIES: usize = 10_000;
/// Wrong setup codes or links in a minute, from one network and from all together.
pub const WRONG_HERE: usize = 10;
const WRONG_EVERYWHERE: usize = 60;

/// Whose password is tried.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Whose {
    /// With the password's stamp. A new password brings a new one, so its count starts at zero,
    /// also when a command on the server's machine set it.
    Account { id: String, stamp: Option<String> },
    /// A name nobody has, hashed because it can be anything.
    Nobody([u8; 32]),
}

#[derive(Default)]
pub struct Tries(Mutex<Lists>);

#[derive(Default)]
struct Lists {
    here: HashMap<(Whose, String), Here>,
    everywhere: HashMap<Whose, Everywhere>,
}

/// One account from one network.
struct Here {
    wrong: u32,
    last: i64,
}

/// One account from all networks together.
#[derive(Default)]
struct Everywhere {
    /// The newest wrong tries of the last hour, no more than it takes to see an attack.
    times: Vec<i64>,
    /// The last try from a network where the account isn't signed in.
    last_stranger: i64,
}

/// A try that was let through. It counts as wrong until `right` or `not_judged` takes it back, so
/// that many tries sent at the same moment don't all pass.
pub struct Try {
    whose: Whose,
    network: String,
    at: i64,
}

/// What counts as one network: an IPv4 address, or the /64 that one IPv6 customer gets.
pub fn network(address: IpAddr) -> String {
    match address {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => Ipv6Net::new_assert(ip, 64).trunc().to_string(),
    }
}

impl Tries {
    /// Lets a try through, or says how long to wait. `signed_in`: the account has a device signed
    /// in on this network.
    pub fn start(
        &self,
        whose: Whose,
        network: &str,
        signed_in: bool,
        now: i64,
    ) -> Result<Try, Duration> {
        let mut lists = self.lists();
        lists.forget(now);
        let key = (whose, network.to_owned());

        let mut wait = lists.here.get(&key).map_or(0, |here| here.wait(now));
        let everywhere = lists.everywhere.get(&key.0);
        if let Some(everywhere) = everywhere
            && !signed_in
            && everywhere.times.len() >= ATTACK
        {
            wait = wait.max(everywhere.last_stranger + MINUTE - now);
        }
        if wait > 0 {
            return Err(Duration::from_millis(wait as u64));
        }

        make_room(&mut lists.here, &key, |here| (here.wrong, here.last));
        make_room(&mut lists.everywhere, &key.0, |all| {
            (all.times.len() as u32, all.last_stranger)
        });
        let here = lists.here.entry(key.clone()).or_insert(Here {
            wrong: 0,
            last: now,
        });
        here.wrong = here.wrong.saturating_add(1);
        here.last = now;
        let (whose, network) = key;
        let everywhere = lists.everywhere.entry(whose.clone()).or_default();
        if everywhere.times.len() >= ATTACK {
            everywhere.times.remove(0);
        }
        everywhere.times.push(now);
        if !signed_in {
            everywhere.last_stranger = now;
        }
        Ok(Try {
            whose,
            network,
            at: now,
        })
    }

    /// The password was right: this network starts at zero again.
    pub fn right(&self, one: Try) {
        let mut lists = self.lists();
        lists.take_back(&one);
        lists.here.remove(&(one.whose, one.network));
    }

    /// Nobody looked at the password, because the server was too busy.
    pub fn not_judged(&self, one: Try) {
        let mut lists = self.lists();
        lists.take_back(&one);
        if let Some(here) = lists.here.get_mut(&(one.whose, one.network)) {
            here.wrong = here.wrong.saturating_sub(1);
        }
    }

    fn lists(&self) -> MutexGuard<'_, Lists> {
        self.0.lock().expect("no panic while locked")
    }
}

impl Lists {
    fn forget(&mut self, now: i64) {
        self.here.retain(|_, here| {
            // The clock can be set back, and nobody should wait for it to catch up.
            here.last = here.last.min(now);
            here.last > now - DAY
        });
        self.everywhere.retain(|_, all| {
            all.last_stranger = all.last_stranger.min(now);
            all.times.retain(|time| (now - HOUR..=now).contains(time));
            !all.times.is_empty()
        });
    }

    fn take_back(&mut self, one: &Try) {
        if let Some(all) = self.everywhere.get_mut(&one.whose)
            && let Some(place) = all.times.iter().rposition(|time| *time == one.at)
        {
            all.times.remove(place);
        }
    }
}

impl Here {
    fn wait(&self, now: i64) -> i64 {
        wait(self.wrong, self.last, now)
    }
}

/// How long to wait after so many wrong tries in a row, the last one at `last`. Zero or less: no more.
pub fn wait(wrong: u32, last: i64, now: i64) -> i64 {
    let Some(over) = wrong.checked_sub(FREE) else {
        return 0;
    };
    let wait = FIRST_WAIT.saturating_mul(2_i64.saturating_pow(over));
    last + wait.min(LONGEST_WAIT) - now
}

/// The network and time of each wrong setup code, or each wrong link, of the last minute.
#[derive(Default)]
pub struct WrongSecrets(Mutex<Vec<(String, i64)>>);

impl WrongSecrets {
    /// Whether a sent secret counts as right, or how long to wait. A refused try isn't counted, so
    /// nobody waits longer than a minute.
    pub fn judge(&self, is_right: bool, network: &str, now: i64) -> Result<bool, Duration> {
        let mut wrong = self.0.lock().expect("no panic while locked");
        // Also drops times in the future: the clock can be set back.
        wrong.retain(|(_, at)| (now - MINUTE + 1..=now).contains(at));
        let mut here = wrong.iter().filter(|(from, _)| from == network);
        // The list never holds more, so the oldest one is the next to go.
        let full = if here.clone().count() >= WRONG_HERE {
            here.next()
        } else if wrong.len() >= WRONG_EVERYWHERE {
            wrong.first()
        } else {
            None
        };
        if let Some((_, at)) = full {
            return Err(Duration::from_millis((at + MINUTE - now) as u64));
        }
        if !is_right {
            wrong.push((network.to_owned(), now));
        }
        Ok(is_right)
    }
}

/// Drops the entry with the fewest wrong tries when `list` is full. Not the oldest: then a flood of
/// made-up names would clear the count on a real account.
fn make_room<K: Clone + Eq + Hash, V>(
    list: &mut HashMap<K, V>,
    key: &K,
    weight: impl Fn(&V) -> (u32, i64),
) {
    if list.len() < MOST_ENTRIES || list.contains_key(key) {
        return;
    }
    let lightest = list.iter().min_by_key(|(_, entry)| weight(entry));
    if let Some(key) = lightest.map(|(key, _)| key.clone()) {
        list.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whose(n: u32) -> Whose {
        let id = n.to_string();
        Whose::Account { id, stamp: None }
    }

    /// A wrong password from a network where the account isn't signed in. Returns how long to wait
    /// when it isn't let through, in milliseconds.
    fn wrong(tries: &Tries, account: u32, network: &str, now: i64) -> i64 {
        let result = tries.start(whose(account), network, false, now);
        result.map_or_else(|wait| wait.as_millis() as i64, |_| 0)
    }

    #[test]
    fn waits_grow_from_5_seconds_to_15_minutes_for_one_account_on_one_network() {
        let tries = Tries::default();
        let mut now = DAY;
        for _ in 0..FREE {
            assert_eq!(wrong(&tries, 1, "a", now), 0);
        }
        for wait in [5, 10, 20, 40, 80, 160, 320, 640, 900, 900] {
            assert_eq!(wrong(&tries, 1, "a", now), wait * SECOND);
            now += wait * SECOND - 1;
            assert_eq!(wrong(&tries, 1, "a", now), 1);
            now += 1;
            assert_eq!(wrong(&tries, 1, "a", now), 0);
        }
        // Someone else, and the same account from elsewhere, are not held up.
        assert_eq!(wrong(&tries, 2, "a", now), 0);
        assert_eq!(wrong(&tries, 1, "b", now), 0);
        // A clock that is set back doesn't make the wait longer.
        assert_eq!(wrong(&tries, 1, "a", now - HOUR), LONGEST_WAIT);
        now += DAY;
        assert_eq!(wrong(&tries, 1, "a", now), 0);
        assert_eq!(wrong(&tries, 1, "a", now), 0);
    }

    #[test]
    fn the_right_password_or_a_new_one_starts_again_at_zero() {
        let tries = Tries::default();
        for _ in 1..FREE {
            assert_eq!(wrong(&tries, 1, "a", DAY), 0);
        }
        // One nobody looked at doesn't count.
        for _ in 0..FREE {
            let busy = tries.start(whose(1), "a", false, DAY).ok().unwrap();
            tries.not_judged(busy);
        }
        let right = tries.start(whose(1), "a", false, DAY).ok().unwrap();
        // Sent while the right one is still being checked.
        assert_eq!(wrong(&tries, 1, "a", DAY), 5 * SECOND);
        tries.right(right);
        for _ in 0..FREE {
            assert_eq!(wrong(&tries, 1, "a", DAY), 0);
        }
        assert_eq!(wrong(&tries, 1, "a", DAY), 5 * SECOND);
        let new = Whose::Account {
            id: "1".into(),
            stamp: Some("new".into()),
        };
        assert!(tries.start(new, "a", false, DAY).is_ok());
    }

    #[test]
    fn an_attack_from_many_networks_leaves_strangers_one_try_a_minute() {
        let tries = Tries::default();
        for n in 0..ATTACK {
            assert_eq!(wrong(&tries, 1, &n.to_string(), DAY), 0);
        }
        assert_eq!(wrong(&tries, 1, "new", DAY), MINUTE);
        assert_eq!(wrong(&tries, 1, "new", DAY + MINUTE), 0);
        assert_eq!(wrong(&tries, 1, "newer", DAY + MINUTE), MINUTE);
        // Not where the account is signed in, and not for others.
        let at_home = tries.start(whose(1), "home", true, DAY + MINUTE);
        assert!(at_home.is_ok());
        assert_eq!(wrong(&tries, 2, "new", DAY + MINUTE), 0);
        assert_eq!(wrong(&tries, 1, "newest", DAY + 2 * HOUR), 0);
        assert_eq!(wrong(&tries, 1, "newest", DAY + 2 * HOUR), 0);
    }

    #[test]
    fn a_flood_of_names_takes_no_more_memory_and_clears_no_count() {
        let tries = Tries::default();
        for _ in 0..FREE {
            wrong(&tries, 1, "a", DAY);
        }
        // Filled by hand: going through `start` 20,000 times takes a while.
        let mut lists = tries.lists();
        for n in 0..MOST_ENTRIES as u32 + 100 {
            let key = (whose(n + 10), "a".to_owned());
            make_room(&mut lists.here, &key, |here| (here.wrong, here.last));
            let entry = Here {
                wrong: 1,
                last: DAY + 1,
            };
            lists.here.insert(key, entry);
        }
        assert_eq!(lists.here.len(), MOST_ENTRIES);
        drop(lists);
        assert_eq!(wrong(&tries, 1, "a", DAY), 5 * SECOND);
        for _ in 0..10 {
            wrong(&tries, 9, "a", DAY);
        }
        assert_eq!(tries.lists().here.len(), MOST_ENTRIES);
    }

    #[test]
    fn wrong_secrets_never_hold_anyone_up_for_more_than_a_minute() {
        let wrong = WrongSecrets::default();
        let start = 100 * MINUTE;
        let wait = |ms: i64| Err(Duration::from_millis(ms as u64));
        for _ in 0..WRONG_HERE {
            assert_eq!(wrong.judge(false, "a", start), Ok(false));
        }
        // The right code waits too, or the limit would be none.
        assert_eq!(wrong.judge(true, "a", start + 1), wait(MINUTE - 1));
        assert_eq!(wrong.judge(true, "b", start), Ok(true));
        // Tries that were refused don't make the wait longer.
        assert_eq!(wrong.judge(false, "a", start + MINUTE - 1), wait(1));
        assert_eq!(wrong.judge(true, "a", start + MINUTE), Ok(true));

        let start = start + 10 * MINUTE;
        for n in 0..WRONG_EVERYWHERE {
            assert_eq!(wrong.judge(false, &n.to_string(), start), Ok(false));
        }
        assert_eq!(wrong.judge(true, "new", start), wait(MINUTE));
        assert_eq!(wrong.judge(true, "new", start + MINUTE), Ok(true));
        // A clock that is set back.
        assert_eq!(wrong.judge(true, "new", start - MINUTE), Ok(true));
    }

    #[test]
    fn an_ipv6_customer_is_one_network() {
        let of = |ip: &str| network(ip.parse().unwrap());
        assert_eq!(of("2001:db8:1:2::5"), of("2001:db8:1:2:ffff::1"));
        assert_ne!(of("2001:db8:1:2::5"), of("2001:db8:1:3::5"));
        assert_ne!(of("192.0.2.1"), of("192.0.2.2"));
    }
}
