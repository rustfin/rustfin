//! The DNS records of the server's name, at the DNS host. It changes only what this server made, and the
//! table `dns_records` knows what that is.

#[cfg(test)]
use std::sync::{Arc, Mutex};
use std::{collections::BTreeSet, time::Duration};

use anyhow::Result;
use dns_update::{DnsRecord, DnsRecordType, DnsUpdater, Error};
use secrecy::ExposeSecret;
use sqlx::{FromRow, SqliteConnection, SqlitePool};

use crate::{
    db,
    https::{Problem, Trouble},
    logging::Secret,
    settings::DnsHost,
};

/// Short, because the address at home can change.
const LIVES_FOR: u32 = 300;
const ONE_REQUEST: Duration = Duration::from_secs(10);
/// What a device at home could be led by. Another record of these kinds at the name means it is taken.
const LEADING: [&str; 3] = ["A", "AAAA", "CNAME"];

/// One DNS record, as in the table.
#[derive(Clone, Debug, FromRow, PartialEq)]
pub struct Record {
    pub name: String,
    pub kind: String,
    pub content: String,
}

impl Record {
    pub fn new(name: &str, kind: &str, content: impl ToString) -> Self {
        Self {
            name: name.to_owned(),
            kind: kind.to_owned(),
            content: content.to_string(),
        }
    }

    /// None: we never make such a record.
    fn for_host(&self) -> Option<(DnsRecordType, DnsRecord)> {
        let content = &self.content;
        let record = match &*self.kind {
            "A" => DnsRecord::A(content.parse().ok()?),
            "AAAA" => DnsRecord::AAAA(content.parse().ok()?),
            "CNAME" => DnsRecord::CNAME(content.clone()),
            "TXT" => DnsRecord::TXT(content.clone()),
            _ => return None,
        };
        Some((record.as_type(), record))
    }
}

/// The domain above the server's name. Cloudflare also takes one that is itself inside a domain.
pub fn domain(name: &str) -> &str {
    name.split_once('.').map_or(name, |(_, domain)| domain)
}

/// A record this server may change.
#[derive(FromRow)]
struct Ours {
    #[sqlx(flatten)]
    record: Record,
    /// It got to the DNS host. Otherwise something may have cut the server off before.
    is_sure: bool,
    is_taken_over: bool,
}

impl Ours {
    /// Handed over for a name that the server doesn't have yet. The command that does it works while the
    /// server runs, which would otherwise take the record away and put nothing in its place.
    fn has_to_wait(&self, wanted: &[Record]) -> bool {
        self.is_taken_over && wanted.iter().all(|record| record.name != self.record.name)
    }
}

async fn ours(db: &SqlitePool) -> sqlx::Result<Vec<Ours>> {
    sqlx::query_as(
        "SELECT name, kind, content, changed_at IS NOT NULL AS is_sure, is_taken_over
         FROM dns_records ORDER BY 1, 2, 3",
    )
    .fetch_all(db)
    .await
}

/// Whether the DNS host has exactly the `wanted` records from us, as far as we know.
pub async fn is_settled(db: &SqlitePool, wanted: &[Record]) -> sqlx::Result<bool> {
    let mut ours = ours(db).await?;
    ours.retain(|ours| ours.record.kind != "TXT" && !ours.has_to_wait(wanted));
    let is_right = |ours: &Ours| ours.is_sure && wanted.contains(&ours.record);
    Ok(ours.len() == wanted.len() && ours.iter().all(is_right))
}

/// When this record was last changed. None: we didn't make it.
pub async fn changed_at(db: &SqlitePool, record: &Record) -> sqlx::Result<Option<i64>> {
    let at = sqlx::query_scalar(
        "SELECT changed_at FROM dns_records WHERE name = ? AND kind = ? AND content = ?",
    );
    let at = at
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content);
    Ok(at.fetch_optional(db).await?.flatten())
}

/// Before the DNS host hears of it: after a crash we still know that it can be ours.
async fn write_down(db: &SqlitePool, record: &Record) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO dns_records (name, kind, content) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(&record.name)
    .bind(&record.kind)
    .bind(&record.content)
    .execute(db)
    .await?;
    Ok(())
}

/// The owner lets the server replace these, once it runs with their name.
pub async fn take_over(db: &SqlitePool, records: &[Record]) -> sqlx::Result<()> {
    for record in records {
        sqlx::query(
            "INSERT INTO dns_records (name, kind, content, is_taken_over) VALUES (?, ?, ?, 1)
             ON CONFLICT DO NOTHING",
        )
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Leaves only the records that someone else made.
pub async fn keep_others(db: &SqlitePool, records: &mut Vec<Record>) -> sqlx::Result<()> {
    let ours = ours(db).await?;
    records.retain(|record| ours.iter().all(|ours| ours.record != *record));
    Ok(())
}

async fn forget(db: &SqlitePool, record: &Record) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM dns_records WHERE name = ? AND kind = ? AND content = ?")
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content)
        .execute(db)
        .await?;
    Ok(())
}

type Row = (String, String, String, Option<i64>, bool);

/// The whole table, for `put_back`.
pub async fn all(db: &mut SqliteConnection) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as("SELECT name, kind, content, changed_at, is_taken_over FROM dns_records")
        .fetch_all(db)
        .await
}

/// After a restore: the DNS host still has what this machine made, so it has to know that these are its own.
pub async fn put_back(db: &mut SqliteConnection, rows: &[Row]) -> sqlx::Result<()> {
    for (name, kind, content, changed_at, is_taken_over) in rows {
        sqlx::query("INSERT OR IGNORE INTO dns_records VALUES (?, ?, ?, ?, ?)")
            .bind(name)
            .bind(kind)
            .bind(content)
            .bind(changed_at)
            .bind(is_taken_over)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

pub struct Dns {
    host: Host,
    token: Secret,
    db: SqlitePool,
}

enum Host {
    Real(Box<DnsUpdater>),
    // The library's own stand-in can't list records.
    #[cfg(test)]
    StandIn(tests::StandIn),
}

impl Dns {
    #[expect(
        clippy::disallowed_methods,
        reason = "the DNS host has to get the token"
    )]
    pub fn new(host: DnsHost, token: Secret, db: SqlitePool) -> Result<Self, Trouble> {
        let secret = token.expose_secret();
        let limit = Some(ONE_REQUEST);
        let made = match host {
            DnsHost::Cloudflare => DnsUpdater::new_cloudflare(secret, limit),
            DnsHost::Bunny => DnsUpdater::new_bunny(secret, limit),
            DnsHost::Desec => DnsUpdater::new_desec(secret, limit),
            DnsHost::DigitalOcean => DnsUpdater::new_digitalocean(secret, limit),
            DnsHost::Gandi => DnsUpdater::new_gandiv5(secret, limit),
            DnsHost::Hetzner => DnsUpdater::new_hetzner(secret, limit),
        };
        match made {
            Ok(made) => Ok(Self {
                host: Host::Real(made.into()),
                token,
                db,
            }),
            Err(error) => Err(trouble(error, &token)),
        }
    }

    async fn list(&self, name: &str, kind: &str) -> Result<Vec<Record>, Trouble> {
        let of_kind = match kind {
            "A" => DnsRecordType::A,
            "AAAA" => DnsRecordType::AAAA,
            _ => DnsRecordType::CNAME,
        };
        let listed = match &self.host {
            Host::Real(host) => host.list_rrset(name, of_kind, domain(name)).await,
            #[cfg(test)]
            Host::StandIn(host) => host.list(name, of_kind),
        };
        let listed = listed.map_err(|error| trouble(error, &self.token))?;
        let read = |record| match record {
            DnsRecord::A(address) => Some(Record::new(name, kind, address)),
            DnsRecord::AAAA(address) => Some(Record::new(name, kind, address)),
            DnsRecord::CNAME(to) => Some(Record::new(name, kind, to)),
            _ => None,
        };
        Ok(listed.into_iter().filter_map(read).collect())
    }

    /// Takes away whatever else is at this name and kind: look first.
    async fn set(&self, record: &Record) -> Result<(), Trouble> {
        let Some((kind, content)) = record.for_host() else {
            return Ok(());
        };
        let (name, content) = (&*record.name, vec![content]);
        let done = match &self.host {
            Host::Real(host) => {
                host.set_rrset(name, kind, LIVES_FOR, content, domain(name))
                    .await
            }
            #[cfg(test)]
            Host::StandIn(host) => host.set(name, kind, content),
        };
        done.map_err(|error| trouble(error, &self.token))
    }

    async fn remove(&self, record: &Record) -> Result<(), Trouble> {
        if let Some((kind, content)) = record.for_host() {
            let (name, content) = (&*record.name, vec![content]);
            let done = match &self.host {
                Host::Real(host) => {
                    host.remove_from_rrset(name, kind, content, domain(name))
                        .await
                }
                #[cfg(test)]
                Host::StandIn(host) => host.remove(name, &content),
            };
            match done.map_err(|error| trouble(error, &self.token)) {
                // Asking for ever would not help: the domain has moved, or the token is for another one.
                Err(trouble) if trouble.problem == Some(Problem::DomainNotFound) => tracing::warn!(
                    name = record.name,
                    kind = record.kind,
                    "a DNS record that this server made is for a domain that the token can't reach any more: if it is still there, remove it at the DNS host"
                ),
                done => done?,
            }
        }
        Ok(forget(&self.db, record).await?)
    }

    /// Every record that leads a device from this name somewhere.
    pub async fn look(&self, name: &str) -> Result<Vec<Record>, Trouble> {
        let mut found = Vec::new();
        for kind in LEADING {
            found.extend(self.list(name, kind).await?);
        }
        Ok(found)
    }

    /// Makes the `wanted` records and puts them right, and takes away those that we made and nobody wants
    /// any more. At most one of each kind for a name. What the owner handed over for a name that isn't here
    /// waits.
    pub async fn keep(&self, wanted: &[Record], now: i64) -> Result<(), Trouble> {
        let is_wanted = |ours: &Record| {
            let mut wanted = wanted.iter();
            wanted.any(|record| (&record.name, &record.kind) == (&ours.name, &ours.kind))
        };
        for ours in ours(&self.db).await? {
            let record = &ours.record;
            if record.kind != "TXT" && !is_wanted(record) && !ours.has_to_wait(wanted) {
                self.remove(record).await?;
            }
        }
        let names: BTreeSet<_> = wanted.iter().map(|record| &record.name).collect();
        for name in names {
            let found = self.look(name).await?;
            let ours = ours(&self.db).await?;
            // First all kinds: nothing is changed at a name that is taken.
            let mut right = Vec::new();
            for kind in LEADING {
                let wanted = wanted.iter().find(|r| r.name == *name && r.kind == kind);
                let found: Vec<_> = found.iter().filter(|r| r.kind == kind).collect();
                let ours = ours
                    .iter()
                    .filter(|ours| ours.record.name == *name && ours.record.kind == kind);
                let ours: Vec<_> = ours.collect();
                let is_ours = |record: &Record| ours.iter().any(|ours| ours.record == *record);
                if !found.iter().all(|record| is_ours(record)) {
                    // Somebody made the one we would make. It stays theirs.
                    if found.len() == 1 && wanted == Some(found[0]) {
                        continue;
                    }
                    // Someone gave ours another content.
                    let is_edited = found.len() == 1 && ours.iter().any(|ours| ours.is_sure);
                    if !is_edited {
                        return Err(Problem::NameTaken.into());
                    }
                }
                right.extend(wanted.map(|wanted| (wanted, found == [wanted])));
            }
            for (wanted, is_right) in right {
                if !is_right {
                    write_down(&self.db, wanted).await?;
                    self.set(wanted).await?;
                }
                self.is_there(wanted, is_right, now).await?;
            }
        }
        Ok(())
    }

    /// Now this record, and nothing else, is ours at its name and kind.
    async fn is_there(&self, record: &Record, was_there: bool, now: i64) -> sqlx::Result<()> {
        let mut change = db::change(&self.db).await?;
        sqlx::query("DELETE FROM dns_records WHERE name = ? AND kind = ? AND content <> ?")
            .bind(&record.name)
            .bind(&record.kind)
            .bind(&record.content)
            .execute(&mut *change)
            .await?;
        sqlx::query(
            "UPDATE dns_records SET changed_at = iif(?1, coalesce(changed_at, ?2), ?2), is_taken_over = 0
             WHERE name = ?3 AND kind = ?4",
        )
        .bind(was_there)
        .bind(now)
        .bind(&record.name)
        .bind(&record.kind)
        .execute(&mut *change)
        .await?;
        change.commit().await
    }

    /// Puts a value beside whatever other texts there are.
    pub async fn add_text(&self, text: &Record) -> Result<(), Trouble> {
        write_down(&self.db, text).await?;
        let Some((kind, content)) = text.for_host() else {
            return Ok(());
        };
        let (name, content) = (&*text.name, vec![content]);
        let done = match &self.host {
            Host::Real(host) => {
                host.add_to_rrset(name, kind, LIVES_FOR, content, domain(name))
                    .await
            }
            #[cfg(test)]
            Host::StandIn(host) => host.add(name, content),
        };
        done.map_err(|error| trouble(error, &self.token))
    }

    /// Removes every text this server added, also one that a crash left behind.
    pub async fn remove_texts(&self) -> Result<(), Trouble> {
        for Ours { record, .. } in ours(&self.db).await? {
            if record.kind == "TXT" {
                self.remove(&record).await?;
            }
        }
        Ok(())
    }

    /// Whether the token may see and change the domain: adds a text and removes it again.
    pub async fn try_out(&self, name: &str) -> Result<Vec<Record>, Trouble> {
        let found = self.look(name).await?;
        let text = Record::new(&challenge_name(name), "TXT", db::random_id());
        let added = self.add_text(&text).await;
        let removed = self.remove(&text).await;
        added.and(removed)?;
        Ok(found)
    }
}

/// Where Let's Encrypt looks for the proof that the domain is ours.
pub fn challenge_name(name: &str) -> String {
    format!("_acme-challenge.{}", domain(name))
}

/// The library's errors repeat the addresses it asked and whole answers, so what we say is our own. What
/// the DNS host itself said is only kept where our words can't explain it.
#[expect(
    clippy::disallowed_methods,
    reason = "takes the token out of what the DNS host said"
)]
fn trouble(error: Error, token: &Secret) -> Trouble {
    let said = match error {
        Error::Unauthorized => return Problem::DnsTokenRefused.into(),
        Error::NotFound => return Problem::DomainNotFound.into(),
        Error::Api(said)
        | Error::Response(said)
        | Error::Client(said)
        | Error::Protocol(said)
        | Error::Parse(said)
        | Error::Serialize(said)
        | Error::Unsupported(said) => said,
        _ => String::new(),
    };
    let starts = |starts: &[&str]| starts.iter().any(|start| said.starts_with(start));
    let problem = if starts(&["No Cloudflare zone found", "DNS Record "]) {
        return Problem::DomainNotFound.into();
    } else if starts(&["Failed to send request", "Failed to read response"]) {
        return Problem::DnsHostSilent.into();
    } else if starts(&["HTTP 5", "HTTP 429"]) {
        Problem::DnsHostSilent
    } else if starts(&["HTTP 403"])
        // Cloudflare's answer to something that can't be a token.
        || (starts(&["BadRequest"]) && said.contains("Authorization header"))
    {
        Problem::DnsTokenRefused
    } else {
        Problem::DnsHostRefused
    };
    let token = token.expose_secret();
    let said = said.replace(token, "…");
    // The library cuts off a long answer, and that can be in the middle of the token. In a sentence of its own
    // a bracket comes after it.
    let mut said = said.trim_end_matches(')');
    let cut = (1..token.len()).rev().map(|length| &token[..length]);
    if let Some(rest) = cut.into_iter().find_map(|start| said.strip_suffix(start)) {
        said = rest;
    }
    Trouble::new(problem, said)
}

#[cfg(test)]
mod tests {
    use std::slice;

    use super::*;

    const NAME: &str = "tv.example.com";
    const CHALLENGE: &str = "_acme-challenge.example.com";

    type Refusal = fn() -> Error;

    /// A DNS host in memory.
    #[derive(Clone, Default)]
    pub struct StandIn {
        records: Arc<Mutex<Vec<(String, DnsRecord)>>>,
        /// The answer to everything but a look.
        refuses: Arc<Mutex<Option<Refusal>>>,
    }

    impl StandIn {
        fn change(
            &self,
            change: impl FnOnce(&mut Vec<(String, DnsRecord)>),
        ) -> dns_update::Result<()> {
            if let Some(error) = *self.refuses.lock().unwrap() {
                return Err(error());
            }
            change(&mut self.records.lock().unwrap());
            Ok(())
        }

        pub fn list(&self, name: &str, kind: DnsRecordType) -> dns_update::Result<Vec<DnsRecord>> {
            let records = self.records.lock().unwrap();
            let found = records
                .iter()
                .filter(|(at, record)| at == name && record.as_type() == kind);
            Ok(found.map(|(_, record)| record.clone()).collect())
        }

        pub fn set(
            &self,
            name: &str,
            kind: DnsRecordType,
            new: Vec<DnsRecord>,
        ) -> dns_update::Result<()> {
            self.change(|records| {
                records.retain(|(at, record)| at != name || record.as_type() != kind);
                records.extend(new.into_iter().map(|record| (name.to_owned(), record)));
            })
        }

        pub fn add(&self, name: &str, new: Vec<DnsRecord>) -> dns_update::Result<()> {
            self.change(|records| {
                records.extend(new.into_iter().map(|record| (name.to_owned(), record)));
            })
        }

        pub fn remove(&self, name: &str, old: &[DnsRecord]) -> dns_update::Result<()> {
            self.change(|records| {
                records.retain(|(at, record)| at != name || !old.contains(record));
            })
        }

        /// As someone else at the DNS host.
        fn put(&self, records: &[(&str, &str, &str)]) {
            *self.records.lock().unwrap() = records
                .iter()
                .map(|(name, kind, content)| {
                    let record = Record::new(name, kind, content).for_host();
                    ((*name).to_owned(), record.unwrap().1)
                })
                .collect();
        }

        fn has(&self) -> Vec<(String, String)> {
            let records = self.records.lock().unwrap();
            let shown = records.iter().map(|(name, record)| {
                let content = match record {
                    DnsRecord::A(address) => address.to_string(),
                    DnsRecord::AAAA(address) => address.to_string(),
                    DnsRecord::CNAME(text) | DnsRecord::TXT(text) => text.clone(),
                    _ => unreachable!(),
                };
                (name.clone(), content)
            });
            shown.collect()
        }
    }

    async fn dns() -> (tempfile::TempDir, StandIn, Dns) {
        let folder = tempfile::tempdir().unwrap();
        let db = db::open(folder.path()).await.unwrap();
        let host = StandIn::default();
        let dns = Dns {
            host: Host::StandIn(host.clone()),
            token: "MARKED".into(),
            db,
        };
        (folder, host, dns)
    }

    fn a(address: &str) -> Record {
        Record::new(NAME, "A", address)
    }

    fn at_name(content: &str) -> Vec<(String, String)> {
        vec![(NAME.to_owned(), content.to_owned())]
    }

    fn kind(done: Result<(), Trouble>) -> Option<Problem> {
        done.err().and_then(|trouble| trouble.problem)
    }

    #[tokio::test]
    async fn a_record_is_made_put_right_and_taken_away() {
        let (_folder, host, dns) = dns().await;
        let first = [a("192.168.1.10")];
        assert!(!is_settled(&dns.db, &first).await.unwrap());
        dns.keep(&first, 1).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
        assert!(is_settled(&dns.db, &first).await.unwrap());
        assert_eq!(changed_at(&dns.db, &first[0]).await.unwrap(), Some(1));
        dns.keep(&first, 2).await.unwrap();
        assert_eq!(changed_at(&dns.db, &first[0]).await.unwrap(), Some(1));

        // This machine has another address now.
        let second = [a("192.168.1.11")];
        assert!(!is_settled(&dns.db, &second).await.unwrap());
        dns.keep(&second, 3).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));
        assert_eq!(changed_at(&dns.db, &second[0]).await.unwrap(), Some(3));

        // Someone edited it, or took it away.
        for others in [&[(NAME, "A", "203.0.113.5")][..], &[]] {
            host.put(others);
            dns.keep(&second, 4).await.unwrap();
            assert_eq!(host.has(), at_name("192.168.1.11"));
            assert_eq!(changed_at(&dns.db, &second[0]).await.unwrap(), Some(4));
        }

        // The server has another name now, and then none.
        let other = [Record::new("films.example.com", "A", "192.168.1.11")];
        dns.keep(&other, 5).await.unwrap();
        let expected = ("films.example.com".to_owned(), "192.168.1.11".to_owned());
        assert_eq!(host.has(), [expected]);
        dns.keep(&[], 6).await.unwrap();
        assert_eq!(host.has(), []);
        assert!(is_settled(&dns.db, &[]).await.unwrap());
    }

    #[tokio::test]
    async fn a_name_that_is_taken_stays_as_it_is() {
        let (_folder, host, dns) = dns().await;
        let wanted = [a("192.168.1.10")];
        for made_before in [false, true] {
            if made_before {
                host.put(&[]);
                dns.keep(&wanted, 1).await.unwrap();
            }
            let mut taken = vec![
                vec![(NAME, "CNAME", "nas.example.com")],
                vec![(NAME, "AAAA", "2001:db8::5")],
                vec![(NAME, "A", "203.0.113.5"), (NAME, "A", "203.0.113.6")],
                vec![(NAME, "A", "192.168.1.10"), (NAME, "A", "203.0.113.5")],
            ];
            if !made_before {
                // Otherwise that is ours, edited.
                taken.push(vec![(NAME, "A", "203.0.113.5")]);
            }
            for others in taken {
                host.put(&others);
                let before = host.has();
                let done = kind(dns.keep(&wanted, 2).await);
                assert_eq!(done, Some(Problem::NameTaken), "{others:?}");
                assert_eq!(host.has(), before);
            }
        }
    }

    #[tokio::test]
    async fn the_same_record_from_someone_else_is_fine_but_never_ours() {
        let (_folder, host, dns) = dns().await;
        host.put(&[(NAME, "A", "192.168.1.10")]);
        dns.keep(&[a("192.168.1.10")], 1).await.unwrap();
        assert_eq!(changed_at(&dns.db, &a("192.168.1.10")).await.unwrap(), None);
        let done = kind(dns.keep(&[a("192.168.1.11")], 2).await);
        assert_eq!(done, Some(Problem::NameTaken));
        dns.keep(&[], 3).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
    }

    #[tokio::test]
    async fn the_owner_can_hand_over_what_is_there() {
        let (_folder, host, dns) = dns().await;
        host.put(&[
            (NAME, "A", "203.0.113.5"),
            (NAME, "A", "203.0.113.6"),
            (NAME, "AAAA", "2001:db8::5"),
        ]);
        let found = dns.look(NAME).await.unwrap();
        assert_eq!(found.len(), 3);
        let mut others = found.clone();
        keep_others(&dns.db, &mut others).await.unwrap();
        assert_eq!(others, found);
        take_over(&dns.db, &found).await.unwrap();
        keep_others(&dns.db, &mut others).await.unwrap();
        assert_eq!(others, []);
        dns.keep(&[a("192.168.1.10")], 1).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
    }

    #[tokio::test]
    async fn what_was_handed_over_stays_until_the_server_has_that_name() {
        let (_folder, host, dns) = dns().await;
        let (now, next) = (a("192.168.1.10"), "films.example.com");
        dns.keep(slice::from_ref(&now), 1).await.unwrap();
        let theirs = [
            Record::new(next, "A", "203.0.113.5"),
            Record::new(next, "AAAA", "2001:db8::5"),
        ];
        let put: Vec<_> = [&now, &theirs[0], &theirs[1]]
            .map(|r| (&*r.name, &*r.kind, &*r.content))
            .into();
        host.put(&put);
        take_over(&dns.db, &theirs).await.unwrap();
        // The server still runs with the old name, or with none.
        for wanted in [slice::from_ref(&now), &[]] {
            dns.keep(wanted, 2).await.unwrap();
            assert!(is_settled(&dns.db, wanted).await.unwrap());
            let left = host.has();
            assert_eq!(left.iter().filter(|(name, _)| name == next).count(), 2);
        }
        let wanted = [Record::new(next, "A", "192.168.1.10")];
        assert!(!is_settled(&dns.db, &wanted).await.unwrap());
        dns.keep(&wanted, 3).await.unwrap();
        assert_eq!(host.has(), [(next.to_owned(), "192.168.1.10".to_owned())]);
        // From then on it is like any other of ours.
        dns.keep(&[], 4).await.unwrap();
        assert_eq!(host.has(), []);
    }

    #[tokio::test]
    async fn what_was_cut_off_is_known_afterwards() {
        let (_folder, host, dns) = dns().await;
        let silent: Refusal =
            || Error::Api("Failed to send request to https://dns.example/".into());
        *host.refuses.lock().unwrap() = Some(silent);
        let wanted = [a("192.168.1.10")];
        let done = kind(dns.keep(&wanted, 1).await);
        assert_eq!(done, Some(Problem::DnsHostSilent));
        assert!(!is_settled(&dns.db, &wanted).await.unwrap());
        *host.refuses.lock().unwrap() = None;
        // It got there all the same, and this machine has another address by now.
        host.put(&[(NAME, "A", "192.168.1.10")]);
        dns.keep(&[a("192.168.1.11")], 2).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));

        // It never got there, and then someone else took the name.
        let films = "films.example.com";
        *host.refuses.lock().unwrap() = Some(silent);
        let wanted = [a("192.168.1.11"), Record::new(films, "A", "192.168.1.11")];
        assert!(dns.keep(&wanted, 3).await.is_err());
        *host.refuses.lock().unwrap() = None;
        host.put(&[(NAME, "A", "192.168.1.11"), (films, "A", "203.0.113.5")]);
        assert_eq!(kind(dns.keep(&wanted, 4).await), Some(Problem::NameTaken));
    }

    #[tokio::test]
    async fn only_our_own_texts_go() {
        let (_folder, host, dns) = dns().await;
        host.put(&[(CHALLENGE, "TXT", "theirs")]);
        assert_eq!(challenge_name(NAME), CHALLENGE);
        dns.add_text(&Record::new(CHALLENGE, "TXT", "ours"))
            .await
            .unwrap();
        assert_eq!(host.has().len(), 2);
        // The job that keeps the name right leaves them alone.
        dns.keep(&[], 1).await.unwrap();
        assert_eq!(host.has().len(), 2);
        dns.remove_texts().await.unwrap();
        assert_eq!(host.has(), [(CHALLENGE.to_owned(), "theirs".to_owned())]);

        assert_eq!(dns.try_out(NAME).await.unwrap(), []);
        assert_eq!(host.has().len(), 1);
        *host.refuses.lock().unwrap() = Some(|| Error::Api("HTTP 403: no".into()));
        let done = kind(dns.try_out(NAME).await.map(drop));
        assert_eq!(done, Some(Problem::DnsTokenRefused));
    }

    #[test]
    fn errors_get_our_own_words_and_never_the_token() {
        let token = Secret::from("MARKED");
        for (error, problem) in [
            (Error::Unauthorized, Problem::DnsTokenRefused),
            (Error::NotFound, Problem::DomainNotFound),
            (
                Error::Api("No Cloudflare zone found for MARKED.example.com".into()),
                Problem::DomainNotFound,
            ),
            (
                Error::Api("Failed to send request to https://api.example/?name=MARKED".into()),
                Problem::DnsHostSilent,
            ),
            (
                Error::Api("HTTP 503: MARKED".into()),
                Problem::DnsHostSilent,
            ),
            (
                Error::Api("HTTP 403: MARKED".into()),
                Problem::DnsTokenRefused,
            ),
            (
                Error::Api("BadRequest Invalid format for Authorization header MARKED".into()),
                Problem::DnsTokenRefused,
            ),
            (
                Error::Api("HTTP 409: MARKED\nis there".into()),
                Problem::DnsHostRefused,
            ),
        ] {
            let trouble = trouble(error, &token);
            assert_eq!(trouble.problem, Some(problem));
            let said = trouble.to_string();
            assert!(!said.contains("MARKED") && !said.contains('\n'), "{said}");
        }
        // Cut off by the library.
        for said in ["HTTP 409: Bearer MARK", "can't read it (body: Bearer MARK)"] {
            let said = trouble(Error::Api(said.into()), &token).to_string();
            assert!(said.ends_with("Bearer"), "{said}");
        }
    }
}
