//! The DNS records of the server's name, at the DNS host. It changes only what this server made, and the
//! table `dns_records` knows what that is.

#[cfg(test)]
use std::sync::{Arc, Mutex};
use std::{collections::BTreeSet, time::Duration};

use anyhow::Result;
use dns_update::{DnsRecord, DnsRecordType, DnsUpdater, Error};
use secrecy::ExposeSecret;
use serde::de::IgnoredAny;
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
/// A DNS host can take a moment to list what it just made.
const LOOKS_AFTER_A_YES: u32 = 3;
const BETWEEN_LOOKS: Duration = Duration::from_secs(1);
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

/// A record this server may change. It has to be exactly this one: with any other content it is someone else's.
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

/// Only those at this DNS host: what we made at another one says nothing about who made what is here.
async fn ours(db: &SqlitePool, host: DnsHost) -> sqlx::Result<Vec<Ours>> {
    sqlx::query_as(
        "SELECT name, kind, content, changed_at IS NOT NULL AS is_sure, is_taken_over
         FROM dns_records WHERE host = ? ORDER BY 1, 2, 3",
    )
    .bind(host.to_string())
    .fetch_all(db)
    .await
}

/// Whether the DNS host has exactly the `wanted` records from us, as far as we know.
pub async fn is_settled(db: &SqlitePool, host: DnsHost, wanted: &[Record]) -> sqlx::Result<bool> {
    let mut ours = ours(db, host).await?;
    ours.retain(|ours| ours.record.kind != "TXT" && !ours.has_to_wait(wanted));
    let is_right = |ours: &Ours| ours.is_sure && wanted.contains(&ours.record);
    Ok(ours.len() == wanted.len() && ours.iter().all(is_right))
}

/// When this record was last changed. None: we didn't make it.
pub async fn changed_at(
    db: &SqlitePool,
    host: DnsHost,
    record: &Record,
) -> sqlx::Result<Option<i64>> {
    let at = sqlx::query_scalar(
        "SELECT changed_at FROM dns_records WHERE host = ? AND name = ? AND kind = ? AND content = ?",
    );
    let at = at
        .bind(host.to_string())
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content);
    Ok(at.fetch_optional(db).await?.flatten())
}

/// The owner lets the server replace these, once it runs with their name.
pub async fn take_over(db: &SqlitePool, host: DnsHost, records: &[Record]) -> sqlx::Result<()> {
    for record in records {
        write_down(db, host, record, true).await?;
    }
    Ok(())
}

async fn write_down(
    db: &SqlitePool,
    host: DnsHost,
    record: &Record,
    is_taken_over: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO dns_records (host, name, kind, content, is_taken_over) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(host.to_string())
    .bind(&record.name)
    .bind(&record.kind)
    .bind(&record.content)
    .bind(is_taken_over)
    .execute(db)
    .await?;
    Ok(())
}

type Row = (String, String, String, String, Option<i64>, bool);

/// The whole table, for `put_back`.
pub async fn all(db: &mut SqliteConnection) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as("SELECT host, name, kind, content, changed_at, is_taken_over FROM dns_records")
        .fetch_all(db)
        .await
}

/// After a restore: the DNS host still has what this machine made, so it has to know that these are its own.
pub async fn put_back(db: &mut SqliteConnection, rows: &[Row]) -> sqlx::Result<()> {
    for (host, name, kind, content, changed_at, is_taken_over) in rows {
        sqlx::query("INSERT OR IGNORE INTO dns_records VALUES (?, ?, ?, ?, ?, ?)")
            .bind(host)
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
    host: DnsHost,
    client: Client,
    db: SqlitePool,
}

enum Client {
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
                host,
                client: Client::Real(made.into()),
                db,
            }),
            Err(error) => Err(trouble(error)),
        }
    }

    async fn list(&self, name: &str, kind: &str) -> Result<Vec<Record>, Trouble> {
        let of_kind = match kind {
            "A" => DnsRecordType::A,
            "AAAA" => DnsRecordType::AAAA,
            "TXT" => DnsRecordType::TXT,
            _ => DnsRecordType::CNAME,
        };
        let listed = match &self.client {
            Client::Real(host) => host.list_rrset(name, of_kind, domain(name)).await,
            #[cfg(test)]
            Client::StandIn(host) => host.list(name, of_kind),
        };
        let listed = listed.map_err(trouble)?;
        let read = |record| match record {
            DnsRecord::A(address) => Some(Record::new(name, kind, address)),
            DnsRecord::AAAA(address) => Some(Record::new(name, kind, address)),
            DnsRecord::CNAME(to) => Some(Record::new(name, kind, to)),
            // Some DNS hosts show the quotes around it.
            DnsRecord::TXT(text) => Some(Record::new(name, kind, text.trim_matches('"'))),
            _ => None,
        };
        Ok(listed.into_iter().filter_map(read).collect())
    }

    /// Puts a record beside whatever else is there. Never with the library's `set_rrset`: that takes away all
    /// others, also one that someone made since we looked.
    pub async fn add(&self, record: &Record) -> Result<(), Trouble> {
        // Before the DNS host hears of it: after a crash or silence it can be there, and the next look tells.
        write_down(&self.db, self.host, record, false).await?;
        let Some((kind, content)) = record.for_host() else {
            return Ok(());
        };
        let (name, content) = (&*record.name, vec![content]);
        let done = match &self.client {
            Client::Real(host) => {
                host.add_to_rrset(name, kind, LIVES_FOR, content, domain(name))
                    .await
            }
            #[cfg(test)]
            Client::StandIn(host) => host.add(name, content),
        };
        let refused = match done {
            Err(error) if !is_refusal(&error) => return Err(trouble(error)),
            // A text stays on the list: nobody else makes one with our value.
            Err(error) if record.kind == "TXT" => return Err(trouble(error)),
            // The library asks again after an HTTP 503, and is refused if the first time had worked after all.
            Err(error) => Some(trouble(error)),
            Ok(()) => None,
        };
        let is_there = match self.becomes(record, true, refused.is_none()).await {
            Ok(is_there) => is_there,
            // Without an answer it stays unsure, and the next look tells.
            Err(silent) => return Err(refused.unwrap_or(silent)),
        };
        if is_there {
            return Ok(());
        }
        if record.kind != "TXT" {
            // Or it would count as ours when the owner makes it by hand.
            self.forget(record).await?;
        }
        Err(refused.unwrap_or_else(|| {
            Trouble::new(Problem::DnsHostRefused, "yes, but the record is not there")
        }))
    }

    /// Whether the record is there after a change, or gone. Only a look tells: the library takes every status
    /// 200 for a yes, also with `"success": false`. After a yes it looks more than once, because a list can lag.
    async fn becomes(
        &self,
        record: &Record,
        there: bool,
        after_a_yes: bool,
    ) -> Result<bool, Trouble> {
        let mut looks = if after_a_yes { LOOKS_AFTER_A_YES } else { 1 };
        loop {
            let found = self.list(&record.name, &record.kind).await;
            let found = found.map(|found| found.contains(record));
            looks -= 1;
            if looks == 0 || found.as_ref().is_ok_and(|found| *found == there) {
                return found;
            }
            tokio::time::sleep(BETWEEN_LOOKS).await;
        }
    }

    async fn forget(&self, record: &Record) -> sqlx::Result<()> {
        sqlx::query(
            "DELETE FROM dns_records WHERE host = ? AND name = ? AND kind = ? AND content = ?",
        )
        .bind(self.host.to_string())
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Takes away exactly this record, if it is still there.
    async fn remove(&self, record: &Record) -> Result<(), Trouble> {
        if let Some((kind, content)) = record.for_host() {
            let (name, content) = (&*record.name, vec![content]);
            let done = match &self.client {
                Client::Real(host) => {
                    host.remove_from_rrset(name, kind, content, domain(name))
                        .await
                }
                #[cfg(test)]
                Client::StandIn(host) => host.remove(name, &content),
            };
            match done.map_err(trouble) {
                // Asking for ever would not help: the domain has moved, or the token is for another one.
                Err(trouble) if trouble.problem == Some(Problem::DomainNotFound) => tracing::warn!(
                    name = record.name,
                    kind = record.kind,
                    "a DNS record that this server made is for a domain that the token can't reach any more: if it is still there, remove it at the DNS host"
                ),
                done => {
                    done?;
                    if self.becomes(record, false, true).await? {
                        let said = "yes, but the record is still there";
                        return Err(Trouble::new(Problem::DnsHostRefused, said));
                    }
                }
            }
        }
        Ok(self.forget(record).await?)
    }

    /// Every record that leads a device from this name somewhere, and which of them are in the way: someone
    /// else made them, and they are not what we want there anyway.
    async fn look(
        &self,
        name: &str,
        wanted: &[Record],
    ) -> Result<(Vec<Record>, Vec<Record>), Trouble> {
        let mut found = Vec::new();
        for kind in LEADING {
            found.extend(self.list(name, kind).await?);
        }
        let ours = ours(&self.db, self.host).await?;
        let mut others = found.clone();
        others.retain(|record| {
            !wanted.contains(record) && ours.iter().all(|ours| ours.record != *record)
        });
        Ok((found, others))
    }

    /// Fails if the name is taken.
    pub async fn check_free(&self, name: &str, wanted: &[Record]) -> Result<(), Trouble> {
        let (_, others) = self.look(name, wanted).await?;
        if others.is_empty() {
            return Ok(());
        }
        Err(Problem::NameTaken.into())
    }

    /// Makes the `wanted` records that are missing, and then takes away those that we made and nobody wants
    /// any more: when something goes wrong before, the old ones still work. What the owner handed over for a
    /// name that isn't here waits.
    pub async fn keep(&self, wanted: &[Record], now: i64) -> Result<(), Trouble> {
        let names: BTreeSet<_> = wanted.iter().map(|record| &record.name).collect();
        for name in names {
            let (found, others) = self.look(name, wanted).await?;
            // What isn't there is ours no more: when it turns up again, someone else made it. Only here, because
            // others look while this job is adding one.
            for Ours { record, .. } in ours(&self.db, self.host).await? {
                if record.name == *name && record.kind != "TXT" && !found.contains(&record) {
                    self.forget(&record).await?;
                }
            }
            // Nothing is changed at a name that is taken.
            if !others.is_empty() {
                return Err(Problem::NameTaken.into());
            }
            for record in wanted.iter().filter(|record| record.name == *name) {
                let was_there = found.contains(record);
                if !was_there {
                    // DNS allows no other record beside a CNAME, so one of ours has to go first.
                    for alias in found.iter().filter(|record| record.kind == "CNAME") {
                        self.remove(alias).await?;
                    }
                    self.add(record).await?;
                }
                self.is_there(record, was_there, now).await?;
            }
        }
        for ours in ours(&self.db, self.host).await? {
            let record = &ours.record;
            if record.kind != "TXT" && !wanted.contains(record) && !ours.has_to_wait(wanted) {
                self.remove(record).await?;
            }
        }
        Ok(())
    }

    /// Changes nothing if someone else made it: it isn't in the table, and stays theirs.
    async fn is_there(&self, record: &Record, was_there: bool, now: i64) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE dns_records SET changed_at = iif(?1, coalesce(changed_at, ?2), ?2), is_taken_over = 0
             WHERE host = ?3 AND name = ?4 AND kind = ?5 AND content = ?6",
        )
        .bind(was_there)
        .bind(now)
        .bind(self.host.to_string())
        .bind(&record.name)
        .bind(&record.kind)
        .bind(&record.content)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Removes every text this server added, also one that a crash left behind.
    pub async fn remove_texts(&self) -> Result<(), Trouble> {
        for Ours { record, .. } in ours(&self.db, self.host).await? {
            if record.kind == "TXT" {
                self.remove(&record).await?;
            }
        }
        Ok(())
    }

    /// Whether the token may see and change the domain: adds a text and removes it again. Returns the records
    /// at the name that are in the way.
    pub async fn try_out(&self, name: &str, wanted: &[Record]) -> Result<Vec<Record>, Trouble> {
        let (_, others) = self.look(name, wanted).await?;
        let text = Record::new(&challenge_name(name), "TXT", db::random_id());
        let added = self.add(&text).await;
        let removed = self.remove(&text).await;
        added.and(removed)?;
        Ok(others)
    }
}

/// Where Let's Encrypt looks for the proof that the domain is ours.
pub fn challenge_name(name: &str) -> String {
    format!("_acme-challenge.{}", domain(name))
}

/// Whether the DNS host clearly did not do it. After silence, a time limit, a fault of its own or an answer
/// that can't be read, it may have.
fn is_refusal(error: &Error) -> bool {
    let unclear = [
        "Failed to send request",
        "Failed to read response",
        "Failed to deserialize",
        "HTTP 408",
        "HTTP 5",
    ];
    match error {
        Error::Api(said) | Error::Serialize(said) => {
            !unclear.iter().any(|start| said.starts_with(start))
        }
        _ => true,
    }
}

/// The library's errors repeat the addresses it asked and whole answers, so what we say is our own.
fn trouble(error: Error) -> Trouble {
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
    } else if starts(&["HTTP 5", "HTTP 408", "HTTP 429"]) {
        Problem::DnsHostSilent
    } else if starts(&["HTTP 403"])
        // Cloudflare's answer to something that can't be a token.
        || (starts(&["BadRequest"]) && said.contains("Authorization header"))
    {
        Problem::DnsTokenRefused
    } else {
        Problem::DnsHostRefused
    };
    Trouble::new(problem, &numbers(&said))
}

/// The status and the code of an answer. Never its words: they can repeat the token, whole, cut off or
/// written in another way.
fn numbers(said: &str) -> String {
    let (status, answer) = if let Some(answer) = said.strip_prefix("BadRequest") {
        (Some("400"), answer)
    } else if let Some(rest) = said.strip_prefix("HTTP ") {
        (rest.get(..3), rest.get(4..).unwrap_or_default())
    } else {
        (None, said)
    };
    // The library cuts off long answers.
    let is_json = match serde_json::from_str::<IgnoredAny>(answer) {
        Ok(_) => true,
        Err(error) => error.is_eof(),
    };
    // As JSON has it, or as the library prints it. In JSON a token has a backslash before each quote, and it
    // never has spaces, so neither can be a part of one. In any other text the first could.
    let after = if is_json {
        answer.split_once("\"code\":")
    } else {
        answer.split_once("{ code: ")
    };
    let code = after.and_then(|(_, rest)| {
        // Without a sign after it, the number can be cut off.
        let (code, _) = rest
            .trim_start()
            .split_once(|sign: char| !sign.is_ascii_digit())?;
        code.parse::<u32>().ok()
    });
    match (status, code) {
        (Some(status), Some(code)) => format!("HTTP {status}, code {code}"),
        (Some(status), None) => format!("HTTP {status}"),
        (None, Some(code)) => format!("code {code}"),
        (None, None) => "nothing that the server can read".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use super::*;

    const NAME: &str = "tv.example.com";
    const HOST: DnsHost = DnsHost::Cloudflare;
    const CHALLENGE: &str = "_acme-challenge.example.com";

    type Refusal = fn() -> Error;

    /// A DNS host in memory.
    #[derive(Clone, Default)]
    pub struct StandIn {
        records: Arc<Mutex<Vec<(String, DnsRecord)>>>,
        /// The answer to everything but a look.
        refuses: Arc<Mutex<Option<Refusal>>>,
        /// Does what it refuses, and doesn't do what it says it did.
        lies: Arc<Mutex<bool>>,
        /// What someone else adds right before our next change.
        meanwhile: Arc<Mutex<Vec<Record>>>,
    }

    impl StandIn {
        fn change(
            &self,
            change: impl FnOnce(&mut Vec<(String, DnsRecord)>),
        ) -> dns_update::Result<()> {
            let refusal = *self.refuses.lock().unwrap();
            let answer = refusal.map_or(Ok(()), |error| Err(error()));
            if answer.is_err() != *self.lies.lock().unwrap() {
                return answer;
            }
            let mut records = self.records.lock().unwrap();
            for record in self.meanwhile.lock().unwrap().drain(..) {
                records.push((record.name.clone(), record.for_host().unwrap().1));
            }
            change(&mut records);
            answer
        }

        pub fn list(&self, name: &str, kind: DnsRecordType) -> dns_update::Result<Vec<DnsRecord>> {
            let records = self.records.lock().unwrap();
            let found = records
                .iter()
                .filter(|(at, record)| at == name && record.as_type() == kind);
            Ok(found.map(|(_, record)| record.clone()).collect())
        }

        pub fn add(&self, name: &str, new: Vec<DnsRecord>) -> dns_update::Result<()> {
            if !self.list(name, DnsRecordType::CNAME)?.is_empty() {
                return Err(Error::Api("HTTP 400: there is a CNAME record".into()));
            }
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
            host: HOST,
            client: Client::StandIn(host.clone()),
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
        assert!(!is_settled(&dns.db, HOST, &first).await.unwrap());
        dns.keep(&first, 1).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
        assert!(is_settled(&dns.db, HOST, &first).await.unwrap());
        assert_eq!(changed_at(&dns.db, HOST, &first[0]).await.unwrap(), Some(1));
        dns.keep(&first, 2).await.unwrap();
        assert_eq!(changed_at(&dns.db, HOST, &first[0]).await.unwrap(), Some(1));

        // This machine has another address now.
        let second = [a("192.168.1.11")];
        assert!(!is_settled(&dns.db, HOST, &second).await.unwrap());
        dns.keep(&second, 3).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));
        assert_eq!(
            changed_at(&dns.db, HOST, &second[0]).await.unwrap(),
            Some(3)
        );

        // Someone took it away.
        host.put(&[]);
        dns.keep(&second, 4).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));
        let changed = changed_at(&dns.db, HOST, &second[0]).await.unwrap();
        assert_eq!(changed, Some(4));

        // The server has another name now, and then none.
        let other = [Record::new("films.example.com", "A", "192.168.1.11")];
        dns.keep(&other, 5).await.unwrap();
        let expected = ("films.example.com".to_owned(), "192.168.1.11".to_owned());
        assert_eq!(host.has(), [expected]);
        dns.keep(&[], 6).await.unwrap();
        assert_eq!(host.has(), []);
        assert!(is_settled(&dns.db, HOST, &[]).await.unwrap());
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
            for others in [
                vec![(NAME, "CNAME", "nas.example.com")],
                vec![(NAME, "AAAA", "2001:db8::5")],
                vec![(NAME, "A", "203.0.113.5"), (NAME, "A", "203.0.113.6")],
                vec![(NAME, "A", "192.168.1.10"), (NAME, "A", "203.0.113.5")],
                // Also when it was ours before and someone edited it.
                vec![(NAME, "A", "203.0.113.5")],
            ] {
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
        assert_eq!(
            changed_at(&dns.db, HOST, &a("192.168.1.10")).await.unwrap(),
            None
        );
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
        let wanted = [a("192.168.1.10")];
        let others = dns.try_out(NAME, &wanted).await.unwrap();
        assert_eq!(others.len(), 3);
        take_over(&dns.db, HOST, &others).await.unwrap();
        assert_eq!(dns.try_out(NAME, &wanted).await.unwrap(), []);
        dns.keep(&wanted, 1).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));

        // Nothing can be made beside this one.
        host.put(&[(NAME, "CNAME", "nas.example.com")]);
        let others = dns.try_out(NAME, &wanted).await.unwrap();
        take_over(&dns.db, HOST, &others).await.unwrap();
        dns.keep(&wanted, 2).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
        assert!(is_settled(&dns.db, HOST, &wanted).await.unwrap());

        // The same record as ours isn't in the way.
        let wanted = [a("192.168.1.11")];
        host.put(&[(NAME, "A", "192.168.1.11"), (NAME, "A", "203.0.113.5")]);
        let others = dns.try_out(NAME, &wanted).await.unwrap();
        assert_eq!(others, [a("203.0.113.5")]);
    }

    #[tokio::test]
    async fn a_record_that_turns_up_in_between_stays() {
        let (_folder, host, dns) = dns().await;
        let theirs = a("203.0.113.5");
        for (time, address) in ["192.168.1.10", "192.168.1.11"].into_iter().enumerate() {
            // The first time nothing of ours is there, and the second time an old address.
            host.records
                .lock()
                .unwrap()
                .retain(|(_, record)| *record != theirs.for_host().unwrap().1);
            host.meanwhile.lock().unwrap().push(theirs.clone());
            dns.keep(&[a(address)], time as i64).await.unwrap();
            let expected = [at_name("203.0.113.5"), at_name(address)].concat();
            assert_eq!(host.has(), expected);
            let done = kind(dns.keep(&[a(address)], 5).await);
            assert_eq!(done, Some(Problem::NameTaken));
        }
    }

    #[tokio::test]
    async fn what_we_made_at_another_dns_host_says_nothing_about_this_one() {
        let (_folder, host, mut dns) = dns().await;
        let (old, new) = (a("192.168.1.10"), a("192.168.1.11"));
        dns.keep(slice::from_ref(&old), 1).await.unwrap();
        dns.add(&Record::new(CHALLENGE, "TXT", "left"))
            .await
            .unwrap();
        // The new host has the same records, made by the owner.
        dns.host = DnsHost::Bunny;
        let before = host.has();
        let wanted = slice::from_ref(&new);
        assert_eq!(kind(dns.keep(wanted, 2).await), Some(Problem::NameTaken));
        dns.keep(&[], 3).await.unwrap();
        dns.remove_texts().await.unwrap();
        assert_eq!(host.has(), before);
        assert!(is_settled(&dns.db, DnsHost::Bunny, &[]).await.unwrap());
        let changed = changed_at(&dns.db, DnsHost::Bunny, &old).await.unwrap();
        assert_eq!(changed, None);

        dns.host = HOST;
        dns.keep(wanted, 4).await.unwrap();
        dns.remove_texts().await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));
    }

    #[tokio::test]
    async fn the_old_name_works_until_the_new_one_does() {
        let (_folder, host, dns) = dns().await;
        dns.keep(&[a("192.168.1.10")], 1).await.unwrap();
        let films = "films.example.com";
        let new = [Record::new(films, "A", "192.168.1.10")];
        host.put(&[(NAME, "A", "192.168.1.10"), (films, "A", "203.0.113.5")]);
        let before = host.has();
        assert_eq!(kind(dns.keep(&new, 2).await), Some(Problem::NameTaken));
        assert_eq!(host.has(), before);
        host.put(&[(NAME, "A", "192.168.1.10")]);
        dns.keep(&new, 3).await.unwrap();
        assert_eq!(host.has(), [(films.to_owned(), "192.168.1.10".to_owned())]);
    }

    #[tokio::test]
    async fn two_servers_with_one_name_leave_each_other_alone() {
        let (_folder, host, first) = dns().await;
        let (_other_folder, _, mut second) = self::dns().await;
        second.client = Client::StandIn(host.clone());
        let (ours, theirs) = ([a("192.168.1.10")], [a("192.168.1.11")]);
        first.keep(&ours, 1).await.unwrap();
        assert_eq!(
            kind(second.keep(&theirs, 2).await),
            Some(Problem::NameTaken)
        );
        first.keep(&ours, 3).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
        // The owner lets the second one take over, and then the first one warns.
        take_over(&second.db, HOST, &ours).await.unwrap();
        second.keep(&theirs, 4).await.unwrap();
        assert_eq!(kind(first.keep(&ours, 5).await), Some(Problem::NameTaken));
        second.keep(&theirs, 6).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.11"));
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
        take_over(&dns.db, HOST, &theirs).await.unwrap();
        // The server still runs with the old name, or with none.
        for wanted in [slice::from_ref(&now), &[]] {
            dns.keep(wanted, 2).await.unwrap();
            assert!(is_settled(&dns.db, HOST, wanted).await.unwrap());
            let left = host.has();
            assert_eq!(left.iter().filter(|(name, _)| name == next).count(), 2);
        }
        let wanted = [Record::new(next, "A", "192.168.1.10")];
        assert!(!is_settled(&dns.db, HOST, &wanted).await.unwrap());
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
        assert!(!is_settled(&dns.db, HOST, &wanted).await.unwrap());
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
        dns.add(&Record::new(CHALLENGE, "TXT", "ours"))
            .await
            .unwrap();
        assert_eq!(host.has().len(), 2);
        // The job that keeps the name right leaves them alone.
        dns.keep(&[], 1).await.unwrap();
        assert_eq!(host.has().len(), 2);
        dns.remove_texts().await.unwrap();
        assert_eq!(host.has(), [(CHALLENGE.to_owned(), "theirs".to_owned())]);

        assert_eq!(dns.try_out(NAME, &[]).await.unwrap(), []);
        assert_eq!(host.has().len(), 1);
        *host.refuses.lock().unwrap() = Some(|| Error::Api("HTTP 403: no".into()));
        let done = kind(dns.try_out(NAME, &[]).await.map(drop));
        assert_eq!(done, Some(Problem::DnsTokenRefused));
    }

    #[tokio::test]
    async fn a_record_that_was_refused_or_went_away_is_not_ours() {
        let (_folder, host, dns) = dns().await;
        let wanted = [a("192.168.1.10")];
        let theirs = [(NAME, "A", "192.168.1.10")];
        let count = async || {
            let count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM dns_records");
            count.fetch_one(&dns.db).await.unwrap()
        };
        let refusals: [Refusal; 4] = [
            || Error::Api("HTTP 403: no".into()),
            || Error::Api("HTTP 429: slowly".into()),
            || Error::Unauthorized,
            || Error::NotFound,
        ];
        for refusal in refusals {
            for made_before in [false, true] {
                host.put(&[]);
                if made_before {
                    dns.keep(&wanted, 1).await.unwrap();
                    host.put(&[]);
                }
                *host.refuses.lock().unwrap() = Some(refusal);
                assert!(dns.keep(&wanted, 2).await.is_err());
                *host.refuses.lock().unwrap() = None;
                assert_eq!(count().await, 0);
                // The owner makes it by hand, and later takes the name out.
                host.put(&theirs);
                dns.keep(&wanted, 3).await.unwrap();
                dns.keep(&[], 4).await.unwrap();
                assert_eq!(host.has(), at_name("192.168.1.10"));
            }
        }

        // It may have been done, so it stays on the list until a look finds that it wasn't.
        let unclear: [Refusal; 4] = [
            || Error::Api("Failed to read response from https://dns.example/".into()),
            || Error::Api("HTTP 408".into()),
            || Error::Api("HTTP 504: too late".into()),
            || Error::Serialize("Failed to deserialize response: what?".into()),
        ];
        for silence in unclear {
            host.put(&[]);
            *host.refuses.lock().unwrap() = Some(silence);
            assert!(dns.keep(&wanted, 5).await.is_err());
            assert_eq!(count().await, 1);
            *host.refuses.lock().unwrap() = Some(refusals[0]);
            assert!(dns.keep(&wanted, 6).await.is_err());
            assert_eq!(count().await, 0);
            *host.refuses.lock().unwrap() = None;
        }

        // Someone else has the name now, and then puts back what we once made.
        dns.keep(&wanted, 7).await.unwrap();
        host.put(&[(NAME, "A", "203.0.113.5")]);
        assert_eq!(kind(dns.keep(&wanted, 8).await), Some(Problem::NameTaken));
        host.put(&theirs);
        dns.keep(&[], 9).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));
    }

    #[tokio::test]
    async fn what_the_dns_host_has_counts_and_not_what_it_said() {
        let (_folder, host, dns) = dns().await;
        let wanted = [a("192.168.1.10")];
        *host.lies.lock().unwrap() = true;
        // Made at first with an HTTP 503, and then the same one again was refused.
        *host.refuses.lock().unwrap() = Some(|| Error::Api("BadRequest identical".into()));
        dns.keep(&wanted, 1).await.unwrap();
        assert!(is_settled(&dns.db, HOST, &wanted).await.unwrap());
        assert_eq!(host.has(), at_name("192.168.1.10"));

        // It said yes and did nothing, so what the owner then makes by hand is theirs.
        host.put(&[]);
        *host.refuses.lock().unwrap() = None;
        let done = kind(dns.keep(&wanted, 2).await);
        assert_eq!(done, Some(Problem::DnsHostRefused));
        *host.lies.lock().unwrap() = false;
        host.put(&[(NAME, "A", "192.168.1.10")]);
        dns.keep(&wanted, 3).await.unwrap();
        dns.keep(&[], 4).await.unwrap();
        assert_eq!(host.has(), at_name("192.168.1.10"));

        // Nor is a token good that can only read.
        assert!(dns.try_out(NAME, &wanted).await.is_ok());
        *host.lies.lock().unwrap() = true;
        let tried = dns.try_out(NAME, &wanted).await.map(drop);
        assert_eq!(kind(tried), Some(Problem::DnsHostRefused));
    }

    #[tokio::test]
    async fn a_record_that_was_not_removed_is_still_ours() {
        let (_folder, host, dns) = dns().await;
        dns.keep(&[a("192.168.1.10")], 1).await.unwrap();
        *host.lies.lock().unwrap() = true;
        let done = kind(dns.keep(&[], 2).await);
        assert_eq!(done, Some(Problem::DnsHostRefused));
        *host.lies.lock().unwrap() = false;
        dns.keep(&[], 3).await.unwrap();
        assert_eq!(host.has(), []);
    }

    #[tokio::test]
    async fn a_text_stays_on_the_list_until_it_is_removed() {
        let (_folder, host, dns) = dns().await;
        *host.refuses.lock().unwrap() = Some(|| Error::Api("HTTP 400: no".into()));
        let text = Record::new(CHALLENGE, "TXT", "ours");
        assert!(dns.add(&text).await.is_err());
        *host.refuses.lock().unwrap() = None;
        host.put(&[(CHALLENGE, "TXT", "ours")]);
        dns.remove_texts().await.unwrap();
        assert_eq!(host.has(), []);
    }

    #[test]
    fn errors_get_our_own_words_and_only_numbers_of_the_answer() {
        for (said, problem, numbers) in [
            (
                "No Cloudflare zone found for MARKED.example.com",
                Problem::DomainNotFound,
                "",
            ),
            (
                "Failed to send request to https://api.example/?name=MARKED",
                Problem::DnsHostSilent,
                "",
            ),
            ("HTTP 503: MARKED", Problem::DnsHostSilent, "HTTP 503"),
            (
                "HTTP 403: {\"errors\":[{\"code\":9109,\"message\":\"MARK\\\"ED\\\\\"}]}",
                Problem::DnsTokenRefused,
                "HTTP 403, code 9109",
            ),
            (
                "BadRequest Invalid format for Authorization header MARKED",
                Problem::DnsTokenRefused,
                "HTTP 400",
            ),
            (
                "HTTP 409: MARKED\nis there",
                Problem::DnsHostRefused,
                "HTTP 409",
            ),
            (
                "BadRequest {\"message\":\"Bearer MARK",
                Problem::DnsHostRefused,
                "HTTP 400",
            ),
            (
                "BadRequest {\"code\": 1004, \"message\": \"MARK",
                Problem::DnsHostRefused,
                "HTTP 400, code 1004",
            ),
            // Only a part of the number.
            (
                "BadRequest {\"message\": \"MARKED\", \"code\": 81",
                Problem::DnsHostRefused,
                "HTTP 400",
            ),
            // A token that looks like a code.
            (
                "HTTP 409: {\"message\":\"\\\"code\\\":12345,\"}",
                Problem::DnsHostRefused,
                "HTTP 409",
            ),
            // The same in an answer that isn't JSON.
            (
                "BadRequest token \"code\":12345,MARKED is bad",
                Problem::DnsHostRefused,
                "HTTP 400",
            ),
            (
                "HTTP 409: {\"code\":12345} is bad",
                Problem::DnsHostRefused,
                "HTTP 409",
            ),
            (
                "HTTP 409: <p>{\"code\":12345}</p>",
                Problem::DnsHostRefused,
                "HTTP 409",
            ),
            (
                "Failed to list zones: [ApiError { code: 6003, message: \"MARK\\\"ED\" }]",
                Problem::DnsHostRefused,
                "code 6003",
            ),
            (
                "Failed to deserialize response: what? (body: MARKED)",
                Problem::DnsHostRefused,
                "nothing that the server can read",
            ),
        ] {
            let trouble = trouble(Error::Api(said.into()));
            assert_eq!(trouble.problem, Some(problem), "{said}");
            let mut expected = problem.message().to_owned();
            if !numbers.is_empty() {
                expected += &format!(" It said: {numbers}");
            }
            assert_eq!(trouble.to_string(), expected);
        }
        for (error, problem) in [
            (Error::Unauthorized, Problem::DnsTokenRefused),
            (Error::NotFound, Problem::DomainNotFound),
        ] {
            assert_eq!(trouble(error).problem, Some(problem));
        }
    }
}
