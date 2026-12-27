//! HTTPS at home: its certificate, the address behind the server's name, and `rustfin https`. The records
//! themselves are in `dns.rs`.

use std::{
    fmt,
    fs::{self, DirBuilder},
    io::{self, ErrorKind, IsTerminal, Write},
    net::{IpAddr, Ipv4Addr},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, http::StatusCode};
use axum_server::tls_rustls::RustlsConfig;
use clap::ValueEnum;
use instant_acme::{
    Account, AuthorizationStatus, CertificateIdentifier, ChallengeType, Identifier, LetsEncrypt,
    NewAccount, NewOrder, Order, OrderStatus, RetryPolicy,
};
use rustls::{
    client::verify_server_name,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
    server::ParsedCertificate,
};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use socket2::Socket;
use sqlx::SqlitePool;
use tokio::{sync::watch, time::timeout};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::Change,
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    backup::{note, remove_file},
    clock::{self, DAY, HOUR, SECOND},
    db,
    dns::{self, Dns, Record},
    edit_settings::Running,
    http, jobs,
    logging::{Secret, redact},
    logs,
    outside::{self, Leads, second_name},
    record::replace_file,
    self_check::Warning,
    sessions::{Admin, ConfirmedAdmin, OrKey},
    settings::{self, DnsHost, Settings, is_server_name},
    setup::{in_container, own_address},
};

/// The jobs.
pub const RENEW: &str = "renew the certificate";
pub const KEEP_NAME: &str = "keep the server's name right";

const TOKEN: &str = "dns-token";
const ACCOUNT: &str = "acme-account.json";
/// The chain and its key in one file, so that a crash can't leave two that don't belong together.
const CERTIFICATE: &str = "certificate.pem";

const LONGEST_TOKEN: usize = 512;
/// The whole way to a certificate. A request to Let's Encrypt has no limit of its own.
const LONGEST_ORDER: Duration = Duration::from_secs(10 * 60);
const ONE_LOOK: Duration = Duration::from_secs(60);
/// Under the 30 seconds a request to our own server may take.
const LONGEST_TRY: Duration = Duration::from_secs(25);
/// Fixed, and not a setting. By number, because this machine's own DNS can remember an old answer.
const PUBLIC_DNS: &str = "https://1.1.1.1/dns-query";
const LONGEST_WAIT_FOR_DNS: Duration = Duration::from_secs(2 * 60);
const BETWEEN_LOOKS: Duration = Duration::from_secs(5);
const LARGEST_DNS_ANSWER: usize = 64 * 1024;
const ASK_LETS_ENCRYPT_EVERY: i64 = 6 * HOUR;
const ASK_DNS_HOST_EVERY: i64 = HOUR;
/// How long after a change of the record other DNS servers can still have the old one.
const NAME_SPREADS_IN: i64 = HOUR;
const NO_SUCH_ACCOUNT: &str = "urn:ietf:params:acme:error:accountDoesNotExist";

/// What keeps HTTPS from working.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
#[schema(as = HttpsProblem)]
pub enum Problem {
    /// The server can't listen on `https.port`.
    PortNotFree,
    /// There is a name, but no token for the DNS host in `https.dns_host` and no certificate from the owner.
    NoDnsToken,
    /// The DNS host doesn't take the token.
    DnsTokenRefused,
    /// The DNS host has no such domain for this token.
    DomainNotFound,
    /// There is a DNS record at the server's name that isn't exactly one the server made.
    NameTaken,
    /// The DNS host refused something else.
    DnsHostRefused,
    /// The DNS host doesn't answer.
    DnsHostSilent,
    /// The server can't tell this machine's address at home.
    HomeAddressUnknown,
    /// Let's Encrypt gave no certificate.
    CertificateRefused,
    /// Let's Encrypt doesn't answer.
    LetsEncryptSilent,
    /// The files in `https.certificate` and `https.key` can't be used.
    CertificateFiles,
    /// The server can't read or write its folder `secrets`.
    SecretsFolder,
}

impl Problem {
    /// The problem of a job's last run. What the job saved begins with the problem's message.
    async fn of_last_run(db: &SqlitePool, job: &str) -> sqlx::Result<Option<Self>> {
        let error = jobs::last_error(db, job).await?.unwrap_or_default();
        let mut all = Self::value_variants().iter().copied();
        Ok(all.find(|problem| error.starts_with(problem.message())))
    }

    /// What is wrong and what to do. It goes in the log too, so without names and addresses.
    pub fn message(self) -> &'static str {
        match self {
            Self::PortNotFree => {
                "The server can't listen on the port in https.port, so HTTPS is off. Stop the program that uses this port, or set https.port to another one, then restart the server."
            }
            Self::NoDnsToken => {
                "HTTPS has a name, but no token for the DNS host in https.dns_host, so the server can't get a certificate. Run `rustfin https`, or set https.certificate and https.key to files of your own. If you wrote the file `dns-token` yourself, its second line has to name that DNS host."
            }
            Self::DnsTokenRefused => {
                "The DNS host refuses the token. Make a new one there that may read and change the DNS records of your domain, then run `rustfin https`."
            }
            Self::DomainNotFound => {
                "The DNS host has no domain for https.name that this token may change. Check the name and https.dns_host, and that the token is for this domain."
            }
            Self::NameTaken => {
                "A name of the server has a DNS record that this server didn't make, or that someone changed since. So the server changes nothing there, and gets no certificate if it has none. With outside access it can also be the second name, the one with -home. Remove that record or choose another name. For the name in https.name you can also run `rustfin https` to let the server take the record over."
            }
            Self::DnsHostRefused => {
                "The DNS host refused a change to your domain's records. The jobs of HTTPS have the numbers of its answer, which its documentation explains."
            }
            Self::DnsHostSilent => {
                "The DNS host doesn't answer, so the server can't look after the records of its name. It tries again by itself. Check the server's internet connection if this stays."
            }
            Self::HomeAddressUnknown => {
                "The server can't tell which IPv4 address this machine has at home, as in most containers. Set https.home_address to it, then restart the server."
            }
            Self::CertificateRefused => {
                "Let's Encrypt gave no certificate. The job \"renew the certificate\" says why, and tries again by itself."
            }
            Self::LetsEncryptSilent => {
                "Let's Encrypt doesn't answer, so the server can't get a certificate. It tries again by itself. Check the server's internet connection if this stays."
            }
            Self::CertificateFiles => {
                "The files in https.certificate and https.key can't be used, so the server goes on with the last good ones if it has any. The job \"renew the certificate\" says what is wrong. New files count within the hour."
            }
            Self::SecretsFolder => {
                "The server can't read or write the folder `secrets` in its config folder, so it can't look after HTTPS. The folder and all files in it have to belong to the server's user, and the disk must not be full. The jobs of HTTPS say what went wrong, and try again by themselves."
            }
        }
    }
}

/// Why a job of ours failed.
#[derive(Debug)]
pub struct Trouble {
    /// None: a fault of the server itself that nobody has to act on.
    pub problem: Option<Problem>,
    /// More about it, on one line. Only for the log and the list of jobs.
    said: String,
}

impl Trouble {
    pub fn new(problem: Problem, said: &str) -> Self {
        Self {
            problem: Some(problem),
            said: in_one_line(said),
        }
    }

    fn secrets(error: anyhow::Error) -> Self {
        Self::new(Problem::SecretsFolder, &format!("{error:#}"))
    }

    fn acme(error: instant_acme::Error) -> Self {
        let problem = match &error {
            instant_acme::Error::Api(_) => Problem::CertificateRefused,
            _ => Problem::LetsEncryptSilent,
        };
        Self::new(problem, &error.to_string())
    }
}

impl From<Problem> for Trouble {
    fn from(problem: Problem) -> Self {
        Self::new(problem, "")
    }
}

/// A fault of the server itself.
impl From<anyhow::Error> for Trouble {
    fn from(error: anyhow::Error) -> Self {
        Self {
            problem: None,
            said: in_one_line(&format!("{error:#}")),
        }
    }
}

impl From<sqlx::Error> for Trouble {
    fn from(error: sqlx::Error) -> Self {
        anyhow::Error::from(error).into()
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.problem {
            None => to.write_str(&self.said),
            Some(problem) if self.said.is_empty() => to.write_str(problem.message()),
            Some(problem) => write!(to, "{} It said: {}", problem.message(), self.said),
        }
    }
}

impl std::error::Error for Trouble {}

fn in_one_line(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    logs::cut(&redact(&words.join(" ")))
}

/// Where a certificate comes from.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum CertificateFrom {
    LetsEncrypt,
    /// The files in `https.certificate` and `https.key`.
    OwnFiles,
}

/// The certificate in use. Times are milliseconds since 1970.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = HttpsCertificate)]
struct Certificate {
    from: CertificateFrom,
    starts_at: i64,
    ends_at: i64,
    /// The first of the chain.
    #[serde(skip)]
    itself: CertificateDer<'static>,
}

impl Certificate {
    fn read(from: CertificateFrom, chain: &[u8]) -> Result<Self> {
        let itself = CertificateDer::from_pem_slice(chain)
            .ok()
            .context("there is no certificate in it")?;
        let (_, parsed) =
            x509_parser::parse_x509_certificate(&itself).context("the certificate is damaged")?;
        let time = parsed.validity();
        Ok(Self {
            from,
            starts_at: time.not_before.timestamp() * SECOND,
            ends_at: time.not_after.timestamp() * SECOND,
            itself,
        })
    }

    fn is_for(&self, name: &str) -> bool {
        let parsed = ParsedCertificate::try_from(&self.itself);
        let name = ServerName::try_from(name);
        matches!((parsed, name), (Ok(parsed), Ok(name)) if verify_server_name(&parsed, &name).is_ok())
    }

    /// Two thirds of its life are over.
    fn is_old(&self, now: i64) -> bool {
        now - self.starts_at >= (self.ends_at - self.starts_at) / 3 * 2
    }

    /// Much later than it should have been renewed.
    fn ends_soon(&self, now: i64) -> bool {
        self.ends_at - now < ((self.ends_at - self.starts_at) / 5).min(14 * DAY)
    }
}

#[derive(Default)]
struct Now {
    certificate: Option<Certificate>,
    /// What is wrong with each part.
    port: Option<Problem>,
    renewing: Option<Problem>,
    name: Option<Problem>,
    /// This machine's own DNS doesn't lead the name here.
    is_hidden: bool,
    /// When the DNS host last had these records.
    asked_dns_host: Option<(i64, Vec<Record>)>,
    asked_lets_encrypt_at: Option<i64>,
    /// Let's Encrypt wants this certificate to be renewed now.
    is_wanted_back: bool,
    /// A certificate and its key that are not on the disk yet.
    unsaved: Option<Secret>,
}

pub struct Https {
    settings: settings::Https,
    secrets: PathBuf,
    tls: watch::Sender<Option<RustlsConfig>>,
    now: Mutex<Now>,
}

/// Where keys, tokens and certificates are. Never in a backup.
pub fn secrets(config: &Path) -> PathBuf {
    config.join("secrets")
}

/// Whether there is a token for a domain's DNS. Also if the server can't tell: then its jobs say why.
pub fn has_token(config: &Path) -> bool {
    has_token_in(&secrets(config))
}

fn has_token_in(secrets: &Path) -> bool {
    secrets.join(TOKEN).try_exists().unwrap_or(true)
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        text => text.map(Some),
    }
}

pub fn save(secrets: &Path, name: &str, text: &str) -> Result<()> {
    let write = || {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(secrets)?;
        replace_file(&secrets.join(name), text)
    };
    write().with_context(|| format!("can't write to {}", secrets.display()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "it has to be saved for the DNS host"
)]
fn save_token(secrets: &Path, host: DnsHost, token: &Secret) -> Result<()> {
    // With who it is for: see `Https::token`.
    save(
        secrets,
        TOKEN,
        &format!("{}\n{host}\n", token.expose_secret()),
    )
}

/// A token as people paste it. None: it can't be one.
#[expect(clippy::disallowed_methods, reason = "only looks at its form")]
fn clean_token(typed: &Secret) -> Option<Secret> {
    let token = typed.expose_secret().trim();
    let is_token = (1..=LONGEST_TOKEN).contains(&token.len())
        && token.bytes().all(|byte| byte.is_ascii_graphic());
    is_token.then(|| token.into())
}

/// A container on a network of its own has only made-up network cards, and an address there that nobody at
/// home can reach.
fn has_real_network_card() -> bool {
    fs::read_dir("/sys/class/net").is_ok_and(|cards| {
        let mut cards = cards.flatten();
        cards.any(|card| card.path().join("device").exists())
    })
}

/// Whether the addresses this machine has are the ones others know it by.
pub fn knows_own_addresses() -> bool {
    !in_container() || has_real_network_card()
}

/// This machine's address at home, if the server can know it.
pub fn home_address(settings: &settings::Https) -> Option<Ipv4Addr> {
    let own = || knows_own_addresses().then(own_address)?;
    settings.home_address.or_else(own)
}

impl Https {
    pub fn new(settings: &Settings) -> Self {
        Self {
            settings: settings.https.clone(),
            secrets: secrets(&settings.folders.config),
            tls: watch::Sender::new(None),
            now: Mutex::default(),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().expect("no panic while locked")
    }

    pub fn names(&self) -> Vec<String> {
        outside::names(&self.settings)
    }

    pub fn is_on(&self) -> bool {
        self.settings.name.is_some() || self.settings.certificate.is_some()
    }

    /// Whether there is a name to look after, or records of an earlier one.
    pub fn has_name_or_token(&self) -> bool {
        self.settings.name.is_some() || has_token_in(&self.secrets)
    }

    pub fn has_certificate(&self) -> bool {
        self.now().certificate.is_some()
    }

    /// Whether browsers can use it: the port is ours, and the certificate counts now.
    pub fn serves(&self, now: i64) -> bool {
        let state = self.now();
        let certificate = state.certificate.as_ref();
        state.port.is_none() && certificate.is_some_and(|c| (c.starts_at..c.ends_at).contains(&now))
    }

    /// Whether the DNS host has the records that fit, as this run of the server has seen. None: not known yet.
    /// Without a token they are the owner's.
    pub fn has_records(&self, leads: Leads) -> Option<bool> {
        if matches!(self.token(), Ok(None)) {
            return Some(true);
        }
        let state = self.now();
        if state.name.is_some() {
            return Some(false);
        }
        let (_, had) = state.asked_dns_host.as_ref()?;
        (*had == self.records(leads)).then_some(true)
    }

    /// The records there should be. None at all when the server can't tell.
    pub fn records(&self, leads: Leads) -> Vec<Record> {
        self.wanted(leads).unwrap_or_default()
    }

    /// Read each time, so a new one counts at once. None also if the file doesn't say that it is for our DNS
    /// host: it must not go to another company.
    fn token(&self) -> Result<Option<Secret>, Trouble> {
        let text = read(&self.secrets.join(TOKEN)).context("can't read the token for DNS");
        let Some(text) = text.map_err(Trouble::secrets)? else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.lines().map(str::trim);
        let token = lines.next().unwrap_or_default();
        let is_for_host = lines.next() == Some(&*self.settings.dns_host.to_string());
        Ok(is_for_host.then(|| token.into()))
    }

    /// What the jobs go by: the settings, and which token there is, of which it only has when it was saved.
    fn goes_by(&self) -> String {
        let has_token = self.token().ok().map(|token| token.is_some());
        let saved_at = fs::metadata(self.secrets.join(TOKEN)).and_then(|file| file.modified());
        json!([self.settings, has_token, saved_at.ok()]).to_string()
    }

    /// The port, without taking connections yet: until there is a certificate, it refuses them at once. None:
    /// HTTPS is off, or can't have the port. The server goes on without it.
    pub fn bind(&self, address: IpAddr) -> Option<Socket> {
        if !self.is_on() {
            return None;
        }
        let socket = http::bind(address, self.settings.port);
        socket.map_err(|error| self.cant_listen(&error)).ok()
    }

    pub fn cant_listen(&self, error: &io::Error) {
        tracing::error!(%error, port = self.settings.port, "can't listen for HTTPS");
        self.now().port = Some(Problem::PortNotFree);
    }

    /// Waits for the first certificate. A later one takes its place by itself.
    pub async fn certificate(&self) -> RustlsConfig {
        let mut tls = self.tls.subscribe();
        let first = tls.wait_for(Option::is_some).await;
        let first = first.ok().and_then(|tls| tls.clone());
        first.expect("the sender lives as long as self, and it waited for one")
    }

    /// Uses this certificate from now on, if it fits its key and isn't over. Open connections go on.
    async fn take(
        &self,
        from: CertificateFrom,
        chain: Vec<u8>,
        key: Vec<u8>,
        now: i64,
    ) -> Result<()> {
        let certificate = Certificate::read(from, &chain)?;
        ensure!(
            certificate.ends_at > now,
            "the certificate ended on {} UTC",
            clock::show(certificate.ends_at)
        );
        let tls = self.tls.borrow().clone();
        match tls {
            Some(tls) => tls.reload_from_pem(chain, key).await?,
            None => {
                let first = RustlsConfig::from_pem(chain, key).await?;
                self.tls.send_replace(Some(first));
            }
        }
        let mut state = self.now();
        let before = state.certificate.replace(certificate);
        let ends_at = state.certificate.as_ref().map(|new| new.ends_at);
        if before.map(|old| old.ends_at) != ends_at {
            tracing::info!(
                "HTTPS has a certificate until {} UTC",
                clock::show(ends_at.unwrap_or_default())
            );
        }
        Ok(())
    }

    async fn take_own_files(
        &self,
        certificate: &Path,
        key: &Path,
        now: i64,
    ) -> Result<(), Trouble> {
        let from = CertificateFrom::OwnFiles;
        let read =
            |path: &Path| fs::read(path).with_context(|| format!("can't read {}", path.display()));
        let take = async {
            let (chain, key) = (read(certificate)?, read(key)?);
            // Browsers would refuse these, and the ones in use can still be good.
            let new = Certificate::read(from, &chain)?;
            ensure!(
                new.starts_at <= now,
                "the certificate only counts from {} UTC",
                clock::show(new.starts_at)
            );
            let name = self.settings.name.as_deref();
            ensure!(
                name.is_none_or(|name| new.is_for(name)),
                "the certificate is not for the name in https.name"
            );
            self.take(from, chain, key, now).await
        };
        let taken = take.await;
        taken.map_err(|error| Trouble::new(Problem::CertificateFiles, &format!("{error:#}")))
    }

    fn own_files(&self) -> Option<(&Path, &Path)> {
        let Self { settings, .. } = self;
        Some((settings.certificate.as_deref()?, settings.key.as_deref()?))
    }

    /// At a start: uses the certificate there is, so nobody waits for the job. And until the jobs run again,
    /// which can take an hour, what went wrong the last time still counts. Unless the settings or the token
    /// changed since: then the jobs run right away.
    pub async fn take_what_is_there(&self, db: &SqlitePool, now: i64) -> sqlx::Result<()> {
        for job in [RENEW, KEEP_NAME] {
            jobs::want_if_changed(db, job, &self.goes_by()).await?;
        }
        let renewing = if let Some((certificate, key)) = self.own_files() {
            // All that the job would do.
            let taken = self.take_own_files(certificate, key, now).await;
            taken.err().and_then(|trouble| trouble.problem)
        } else if let Some(name) = &self.settings.name {
            match self.take_saved(name, now).await {
                Ok(()) => Problem::of_last_run(db, RENEW).await?,
                Err(trouble) => trouble.problem,
            }
        } else {
            None
        };
        let name = if self.has_name_or_token() {
            Problem::of_last_run(db, KEEP_NAME).await?
        } else {
            None
        };
        let mut state = self.now();
        state.renewing = renewing;
        state.name = name;
        Ok(())
    }

    /// The one from Let's Encrypt, if it can still be used. Fails only when nobody can tell: the server must
    /// not ask for another one at every start then, because Let's Encrypt gives only a few a week.
    async fn take_saved(&self, name: &str, now: i64) -> Result<(), Trouble> {
        let saved = read(&self.secrets.join(CERTIFICATE)).context("can't read the certificate");
        if let Some(pem) = saved.map_err(Trouble::secrets)?
            && Certificate::read(CertificateFrom::LetsEncrypt, &pem).is_ok_and(|c| c.is_for(name))
        {
            let taken = self.take(CertificateFrom::LetsEncrypt, pem.clone(), pem, now);
            if let Err(error) = taken.await {
                tracing::info!(
                    error = format!("{error:#}"),
                    "the saved certificate can't be used, so the server gets another one"
                );
            }
        }
        Ok(())
    }

    /// Puts a new certificate on the disk, if there is one that isn't there yet.
    #[expect(clippy::disallowed_methods, reason = "it has to be saved")]
    fn save_new(&self) -> Result<(), Trouble> {
        let Some(pem) = self.now().unsaved.clone() else {
            return Ok(());
        };
        save(&self.secrets, CERTIFICATE, pem.expose_secret()).map_err(Trouble::secrets)?;
        self.now().unsaved = None;
        Ok(())
    }

    async fn renew(&self, app: &App) -> Result<(), Trouble> {
        jobs::goes_by(&app.db, RENEW, &self.goes_by()).await?;
        let now = app.clock.now();
        if let Some((certificate, key)) = self.own_files() {
            return self.take_own_files(certificate, key, now).await;
        }
        let Some(name) = &self.settings.name else {
            return Ok(());
        };
        self.save_new()?;
        if !self.has_certificate() {
            self.take_saved(name, now).await?;
        }
        let Some(token) = self.token()? else {
            return Err(Problem::NoDnsToken.into());
        };
        let dns = Dns::new(self.settings.dns_host, token, app.db.clone())?;
        // Of a run that was cut off.
        dns.remove_texts().await?;
        if !self.is_due(now).await {
            return Ok(());
        }
        if !self.has_certificate() {
            // It would be for a name that doesn't lead here, and Let's Encrypt gives only a few a week. Without
            // our address every record of someone else's counts.
            dns.check_free(name, &self.records(app.outside.leads()))
                .await?;
        }
        let made = timeout(LONGEST_ORDER, self.order(&dns, name)).await;
        let removed = dns.remove_texts().await;
        let pem = made.unwrap_or_else(|_| Err(Problem::LetsEncryptSilent.into()))?;
        let bytes = pem.clone().into_bytes();
        self.take(CertificateFrom::LetsEncrypt, bytes.clone(), bytes, now)
            .await?;
        let mut state = self.now();
        state.asked_lets_encrypt_at = None;
        state.is_wanted_back = false;
        state.unsaved = Some(pem.into());
        drop(state);
        // The certificate counts all the same, and the next run tries again.
        if let Err(trouble) = removed {
            tracing::warn!(%trouble, "can't remove the DNS record that proved the domain");
        }
        // Last: on a full disk this one works until the next start, and every run tries to save it again.
        self.save_new()
    }

    async fn is_due(&self, now: i64) -> bool {
        let Some(certificate) = self.now().certificate.clone() else {
            return true;
        };
        if certificate.is_old(now) || self.now().is_wanted_back {
            return true;
        }
        let asked_at = self.now().asked_lets_encrypt_at;
        if asked_at.is_some_and(|at| (0..ASK_LETS_ENCRYPT_EVERY).contains(&(now - at))) {
            return false;
        }
        self.now().asked_lets_encrypt_at = Some(now);
        let window = timeout(ONE_LOOK, self.renewal_window(&certificate)).await;
        let window = match window.unwrap_or_else(|_| Err(Problem::LetsEncryptSilent.into())) {
            Ok(window) => window,
            Err(trouble) => {
                tracing::warn!(
                    %trouble,
                    "can't ask Let's Encrypt when to renew the certificate: it is renewed after two thirds of its life"
                );
                return false;
            }
        };
        let is_due = is_time(window, now, u64::from_ne_bytes(db::random()));
        self.now().is_wanted_back = is_due;
        is_due
    }

    /// When Let's Encrypt wants this certificate to be renewed.
    async fn renewal_window(&self, certificate: &Certificate) -> Result<(i64, i64), Trouble> {
        let id =
            CertificateIdentifier::try_from(&certificate.itself).map_err(anyhow::Error::msg)?;
        let account = self.account().await?;
        let (info, _) = account.renewal_info(&id).await.map_err(Trouble::acme)?;
        let window = info.suggested_window;
        let time = |at: time::OffsetDateTime| at.unix_timestamp() * SECOND;
        Ok((time(window.start), time(window.end)))
    }

    /// Ours at Let's Encrypt. Made once, without a way to reach the owner.
    async fn account(&self) -> Result<Account, Trouble> {
        let saved = read(&self.secrets.join(ACCOUNT)).context("can't read the account");
        let saved = saved.map_err(Trouble::secrets)?;
        let builder = Account::builder().map_err(Trouble::acme)?;
        if let Some(saved) = saved.and_then(|text| serde_json::from_slice(&text).ok()) {
            let account = builder.from_credentials(saved).await;
            return account.map_err(Trouble::acme);
        }
        let new = NewAccount {
            contact: &[],
            terms_of_service_agreed: true,
            only_return_existing: false,
        };
        // Fixed, and not a setting: whoever can change settings could otherwise choose who gets asked.
        let at = LetsEncrypt::Production.url().to_owned();
        // Or every run would make another account that it can't save.
        save(&self.secrets, ACCOUNT, "").map_err(Trouble::secrets)?;
        let made = builder.create(&new, at, None).await;
        let (account, credentials) = made.map_err(Trouble::acme)?;
        let text = serde_json::to_string(&credentials).context("can't save the account")?;
        save(&self.secrets, ACCOUNT, &text).map_err(Trouble::secrets)?;
        Ok(account)
    }

    /// Gets a certificate for every name beside the server's. Whoever calls it removes the DNS records.
    async fn order(&self, dns: &Dns, name: &str) -> Result<String, Trouble> {
        let account = self.account().await?;
        let all = [Identifier::Dns(format!("*.{}", dns::domain(name)))];
        let order = account.new_order(&NewOrder::new(&all)).await;
        if let Err(instant_acme::Error::Api(problem)) = &order
            && problem.r#type.as_deref() == Some(NO_SUCH_ACCOUNT)
        {
            // The next try makes another one.
            let forgotten =
                remove_file(&self.secrets.join(ACCOUNT)).context("can't forget the account");
            forgotten.map_err(Trouble::secrets)?;
        }
        let mut order = order.map_err(Trouble::acme)?;
        let mut proofs = order.authorizations();
        while let Some(proof) = proofs.next().await {
            let mut proof = proof.map_err(Trouble::acme)?;
            if proof.status == AuthorizationStatus::Valid {
                continue;
            }
            let challenge = proof.challenge(ChallengeType::Dns01);
            let mut challenge = challenge
                .ok_or_else(|| Trouble::new(Problem::CertificateRefused, "no DNS challenge"))?;
            let value = challenge.key_authorization().dns_value();
            let text = Record::new(&dns::challenge_name(name), "TXT", value);
            dns.add(&text).await?;
            wait_for_public_dns(&text).await;
            challenge.set_ready().await.map_err(Trouble::acme)?;
        }
        let patience = RetryPolicy::new().timeout(Duration::from_secs(2 * 60));
        let status = order.poll_ready(&patience).await.map_err(Trouble::acme)?;
        if status != OrderStatus::Ready {
            let why = why_refused(&mut order).await;
            return Err(Trouble::new(Problem::CertificateRefused, &why));
        }
        // A new key each time.
        let key = order.finalize().await.map_err(Trouble::acme)?;
        let chain = order.poll_certificate(&patience).await;
        Ok(chain.map_err(Trouble::acme)? + "\n" + &key)
    }

    /// The records that should be there.
    fn wanted(&self, leads: Leads) -> Result<Vec<Record>, Trouble> {
        let Some(name) = &self.settings.name else {
            return Ok(Vec::new());
        };
        Ok(records_for(name, home_address(&self.settings), leads)?)
    }

    /// Returns whether this machine's own DNS hides the name.
    async fn keep_name(&self, app: &App) -> Result<bool, Trouble> {
        jobs::goes_by(&app.db, KEEP_NAME, &self.goes_by()).await?;
        let now = app.clock.now();
        let wanted = if let Some(token) = self.token()? {
            self.keep_records(app, token, now).await?
        } else if self.own_files().is_some() {
            // The owner looks after the DNS. Without the address there is nothing to compare it with.
            self.records(app.outside.leads())
        } else {
            return Ok(false);
        };
        for record in &wanted {
            // None: it isn't ours, so nobody knows since when it is there.
            let changed_at = dns::changed_at(&app.db, self.settings.dns_host, record).await?;
            if changed_at.is_none_or(|at| now - at >= NAME_SPREADS_IN)
                && !leads_to(&record.name, &wanted).await
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns the records that are there now.
    async fn keep_records(
        &self,
        app: &App,
        token: Secret,
        now: i64,
    ) -> Result<Vec<Record>, Trouble> {
        let dns = Dns::new(self.settings.dns_host, token, app.db.clone())?;
        // Otherwise the other job does that, and may need one right now.
        if self.own_files().is_some() || self.settings.name.is_none() {
            dns.remove_texts().await?;
        }
        let wanted = self.wanted(app.outside.leads())?;
        let asked = self.now().asked_dns_host.clone();
        let asked_at = asked.filter(|(_, had)| *had == wanted).map(|(at, _)| at);
        if asked_at.is_some_and(|at| (0..ASK_DNS_HOST_EVERY).contains(&(now - at))) {
            return Ok(wanted);
        }
        let is_settled =
            asked_at.is_some() || dns::is_settled(&app.db, self.settings.dns_host, &wanted).await?;
        match dns.keep(&wanted, now).await {
            // As far as we know the records are right, so it only shows in the list of jobs.
            Err(trouble) if is_settled && trouble.problem == Some(Problem::DnsHostSilent) => {
                return Err(Trouble {
                    problem: None,
                    said: format!("As far as the server knows, the records are right. {trouble}"),
                });
            }
            kept => kept?,
        }
        self.now().asked_dns_host = Some((now, wanted.clone()));
        Ok(wanted)
    }

    pub fn warnings(&self, now: i64) -> Vec<Warning> {
        let state = self.now();
        let mut found = Vec::new();
        // While a good one is in use, trouble with the next one is no warning until that ends soon. Unless only
        // the owner can end it.
        let is_serving = state.certificate.as_ref().is_some_and(|c| c.ends_at > now);
        let is_pressing = |problem: &Problem| {
            !is_serving || matches!(problem, Problem::CertificateFiles | Problem::SecretsFolder)
        };
        let renewing = state.renewing.filter(is_pressing);
        for problem in [state.port, renewing, state.name].into_iter().flatten() {
            // Both jobs run into the same trouble with the DNS host.
            let warning = Warning::HttpsNotWorking { problem };
            if !found.contains(&warning) {
                found.push(warning);
            }
        }
        if let Some(certificate) = state.certificate.as_ref().filter(|c| c.ends_soon(now)) {
            found.push(Warning::CertificateEndsSoon {
                ends_at: certificate.ends_at,
            });
        }
        if state.is_hidden {
            found.push(Warning::NameNotFoundAtHome);
        }
        found
    }
}

/// Whether a random moment in the window comes before we ask again.
fn is_time((start, end): (i64, i64), now: i64, random: u64) -> bool {
    let length = u64::try_from(end - start).unwrap_or_default();
    let moment = start + (random % (length + 1)) as i64;
    moment < now + ASK_LETS_ENCRYPT_EVERY
}

/// What Let's Encrypt found wrong with the proof.
async fn why_refused(order: &mut Order) -> String {
    let mut proofs = order.authorizations();
    while let Some(Ok(mut proof)) = proofs.next().await {
        if let Ok(proof) = proof.refresh().await
            && let Some(error) = proof.challenges.iter().find_map(|c| c.error.as_ref())
        {
            return error.to_string();
        }
    }
    "the order is not valid".to_owned()
}

/// Until public DNS shows the record. Let's Encrypt asks the domain's own servers, so after a while the
/// server goes on all the same: this one can also remember that there was nothing.
async fn wait_for_public_dns(record: &Record) {
    let look = async {
        loop {
            // First, because an answer that comes too early is remembered.
            tokio::time::sleep(BETWEEN_LOOKS).await;
            if public_dns_shows(record).await.unwrap_or_default() {
                return;
            }
        }
    };
    if timeout(LONGEST_WAIT_FOR_DNS, look).await.is_err() {
        tracing::info!("public DNS doesn't show the proof for the domain yet: going on without");
    }
}

async fn public_dns_shows(record: &Record) -> Result<bool> {
    // Made each time: this fails on a machine without a list of certificates.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut address = url::Url::parse(PUBLIC_DNS)?;
    address
        .query_pairs_mut()
        .append_pair("name", &record.name)
        .append_pair("type", &record.kind);
    let request = client.get(address).header("accept", "application/dns-json");
    let mut answer = request.send().await?;
    let mut text = Vec::new();
    while let Some(piece) = answer.chunk().await? {
        text.extend_from_slice(&piece);
        ensure!(text.len() <= LARGEST_DNS_ANSWER, "the answer is too long");
    }
    let answer: Value = serde_json::from_slice(&text)?;
    let found = answer["Answer"].as_array().into_iter().flatten();
    let mut found = found.filter_map(|one| one["data"].as_str());
    Ok(found.any(|data| data.trim_matches('"') == record.content))
}

/// Whether this machine's own DNS, which is mostly the router, gives one of the `wanted` addresses. Any of
/// them: some routers lead the name to the server at home while it leads elsewhere from outside.
async fn leads_to(name: &str, wanted: &[Record]) -> bool {
    let found = timeout(ONE_LOOK, tokio::net::lookup_host((name, 443))).await;
    let Ok(Ok(mut found)) = found else {
        return false;
    };
    found.any(|address| {
        let address = address.ip().to_string();
        wanted.iter().any(|record| record.content == address)
    })
}

/// The job that gets and renews the certificate.
pub async fn renew(app: App) -> Result<()> {
    let done = app.https.renew(&app).await;
    app.https.now().renewing = done.as_ref().err().and_then(|trouble| trouble.problem);
    Ok(done?)
}

/// The job that looks after the DNS records of the server's name.
pub async fn keep_name(app: App) -> Result<()> {
    let done = app.https.keep_name(&app).await;
    let mut state = app.https.now();
    state.name = done.as_ref().err().and_then(|trouble| trouble.problem);
    if let Ok(is_hidden) = done {
        state.is_hidden = is_hidden;
    }
    drop(state);
    done?;
    Ok(())
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(show))
        .routes(routes!(set_token, remove_token))
}

/// HTTPS at home, as it is now.
#[derive(Serialize, ToSchema)]
#[schema(as = Https)]
struct Shown {
    /// There is a name or a certificate of the owner's in the settings the server runs with.
    is_on: bool,
    /// Where to open the server over HTTPS, such as `https://tv.example.com:8421`. None: it has no name.
    address: Option<String>,
    /// The address at home that the server's name should lead to. None: it has no name, or the server can't
    /// tell.
    home_address: Option<String>,
    /// The certificate in use. None: nobody can connect over HTTPS yet.
    certificate: Option<Certificate>,
    /// There is a token for the DNS host in `https.dns_host`, or the server can't read whether there is. It is
    /// never shown.
    has_dns_token: bool,
    /// What is wrong now.
    problems: Vec<ShownProblem>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = ShownHttpsProblem)]
struct ShownProblem {
    problem: Problem,
    /// What is wrong and what to do, in English.
    message: &'static str,
}

/// HTTPS at home: the server's name, its certificate, and what is wrong. For admins, and their API keys.
///
/// The settings `https.*` say what should be, see `listSettings`. The jobs `renew the certificate` and
/// `keep the server's name right` do the work, and `listJobs` has more about what went wrong when one failed.
#[utoipa::path(
    get,
    path = "/https",
    operation_id = "getHttps",
    responses((status = 200, description = "As it is now", body = Shown), GuardErrors, CommonErrors)
)]
async fn show(_by: OrKey<Admin>, State(app): State<App>) -> Json<Shown> {
    let https = &app.https;
    let settings = &https.settings;
    let name = settings.name.as_deref();
    let state = https.now();
    let mut problems: Vec<_> = [state.port, state.renewing, state.name]
        .into_iter()
        .flatten()
        .collect();
    problems.dedup();
    let shown = |problem: Problem| ShownProblem {
        problem,
        message: problem.message(),
    };
    Json(Shown {
        is_on: https.is_on(),
        address: name.map(|name| address(name, settings.port)),
        home_address: name
            .and_then(|_| home_address(settings))
            .map(|address| address.to_string()),
        certificate: state.certificate.clone(),
        has_dns_token: https.token().map_or(true, |token| token.is_some()),
        problems: problems.into_iter().map(shown).collect(),
    })
}

fn records_for(name: &str, home: Option<Ipv4Addr>, leads: Leads) -> Result<Vec<Record>, Problem> {
    let home = |name| {
        let home = home.ok_or(Problem::HomeAddressUnknown)?;
        Ok(Record::new(name, "A", home))
    };
    Ok(match leads {
        Leads::Home => vec![home(name)?],
        // Not every router lets devices at home use the first one, so the second leads them here.
        Leads::Ipv4(public) => vec![Record::new(name, "A", public), home(&second_name(name))?],
        // Without IPv4 at home the name still leads here.
        Leads::Ipv6(own) => home(name)
            .into_iter()
            .chain([Record::new(name, "AAAA", own)])
            .collect(),
    })
}

/// Whether the owner's own certificate, if there is one, is also for this name. Ours is for every name beside the
/// server's.
pub fn own_certificate_is_for(settings: &settings::Https, name: &str) -> bool {
    settings.certificate.as_ref().is_none_or(|path| {
        let chain = fs::read(path).unwrap_or_default();
        let certificate = Certificate::read(CertificateFrom::OwnFiles, &chain);
        certificate.is_ok_and(|certificate| certificate.is_for(name))
    })
}

/// Leaves out the port that browsers use by themselves.
pub fn address(name: &str, port: u16) -> String {
    match port {
        443 => format!("https://{name}"),
        port => format!("https://{name}:{port}"),
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewDnsToken {
    /// From the DNS host. It has to be allowed to read and change the DNS records of the domain, and should
    /// be allowed nothing else.
    #[schema(value_type = String, format = Password, min_length = 1, max_length = 512)]
    token: Secret,
}

/// Save the token for the domain's DNS. For admins, after their own password.
///
/// If the server runs with a name, it first tries the token there: it adds a text record and removes it.
/// Then it gets a certificate, if it needs one, and looks after the name's address. The token counts only for
/// the DNS host the server runs with, and is in no answer, no log and no backup.
#[utoipa::path(
    put,
    path = "/https/dns-token",
    operation_id = "setDnsToken",
    request_body = NewDnsToken,
    responses(
        (status = 204, description = "Saved"),
        (status = 409, description = "The DNS host refuses the token, doesn't have the domain, refuses the try, or doesn't answer. The old token stays", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn set_token(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(sent): Input<NewDnsToken>,
) -> Result<StatusCode, Failure> {
    let https = &app.https;
    let token = clean_token(&sent.token).ok_or_else(|| {
        Failure::from(ErrorCode::UnprocessableEntity).message(
            "This is no token: it has up to 512 letters, digits and signs, without spaces.",
        )
    })?;
    if let Some(name) = &https.settings.name {
        let tried = async {
            let dns = Dns::new(https.settings.dns_host, token.clone(), app.db.clone())?;
            dns.try_out(name, &[]).await
        };
        let tried = timeout(LONGEST_TRY, tried).await;
        let tried = tried.unwrap_or_else(|_| Err(Problem::DnsHostSilent.into()));
        tried.map_err(|trouble| {
            tracing::warn!(%trouble, "the new token for DNS was not saved");
            match trouble.problem {
                Some(problem) => Failure::from(ErrorCode::Conflict).message(problem.message()),
                None => ErrorCode::InternalServerError.into(),
            }
        })?;
    }
    // One change at a time, as with the settings file.
    let mut change = Change::start(&app, &by).await?;
    // One that runs already has the old token, and fails after this. The next run takes the new one.
    for job in [RENEW, KEEP_NAME] {
        jobs::want(&mut **change, job).await?;
    }
    save_token(&https.secrets, https.settings.dns_host, &token).map_err(cant_change)?;
    change.save(What::DnsTokenSet, ("", "")).await?;
    for job in [RENEW, KEEP_NAME] {
        app.jobs.start_wanted(job);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the token for the domain's DNS from this server. For admins, after their own password.
///
/// The DNS records stay as they are, and the certificate works until it ends. Take the token back at the DNS
/// host too.
#[utoipa::path(
    delete,
    path = "/https/dns-token",
    operation_id = "removeDnsToken",
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "There is none", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_token(by: ConfirmedAdmin, State(app): State<App>) -> Result<StatusCode, Failure> {
    let change = Change::start(&app, &by).await?;
    let file = app.https.secrets.join(TOKEN);
    if !has_token_in(&app.https.secrets) {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no token."));
    }
    remove_file(&file).map_err(|error| cant_change(error.into()))?;
    change.save(What::DnsTokenRemoved, ("", "")).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn cant_change(error: anyhow::Error) -> Failure {
    tracing::error!(
        error = format!("{error:#}"),
        "can't change the token for DNS"
    );
    ErrorCode::InternalServerError.into()
}

/// `rustfin https`. Also while the server runs.
#[tokio::main(flavor = "current_thread")]
pub async fn set_up(settings: Settings) -> Result<()> {
    let config = &settings.folders.config;
    let running = Running::new(&settings);
    ensure!(
        !running.is_from_variable("https.name")?,
        "a variable sets https.name, and it wins over what this command would save. Change the name there, or take the variable away"
    );
    // Before the questions, so nobody answers them for nothing.
    db::open_existing(config).await?.close().await;
    let has_own_files = settings.https.certificate.is_some();
    if has_own_files {
        println!(
            "This gives your server a name of its own. You need a domain, and a token from its DNS host that may read and change the domain's DNS records.
The server goes on using your own files in https.certificate and https.key, and they have to be for the new name. For a certificate from Let's Encrypt, take both settings out. With that you accept its terms: https://letsencrypt.org/repository/"
        );
    } else {
        println!(
            "This gets your server a name of its own and a certificate from Let's Encrypt. You need a domain, and a token from its DNS host that may read and change the domain's DNS records.
If you go on, you accept the terms of Let's Encrypt: https://letsencrypt.org/repository/"
        );
    }
    let name = ask("The server's name below your domain, such as tv.example.com: ")?;
    ensure!(
        is_server_name(&name),
        "that is not a name below a domain, in lower case, such as tv.example.com"
    );
    let token = clean_token(&ask_hidden("The token (it doesn't show): ")?);
    let token = token.context("that is no token: it has no spaces in it")?;

    let db = db::open_existing(config).await?;
    let (wanted, others) = try_out(&settings.https, &name, &token, &db).await?;
    db.close().await;
    drop(db);
    if !others.is_empty() {
        println!("{name} has DNS records already that this server didn't make:");
        for Record { kind, content, .. } in &others {
            println!("  {kind} {content}");
        }
        let answer = ask(
            "Type yes to let the server replace them once it runs with this name. Anything else stops here: ",
        )?;
        if answer != "yes" {
            println!("Nothing was changed.");
            return Ok(());
        }
    }

    let db = db::open_existing(config).await?;
    // The name first and the records last: without the name nobody wants them, and the server must not take
    // away what is there when a step before that failed.
    running
        .change_by_command(&db, "https.name", &json!(name))
        .await?;
    save_token(&secrets(config), settings.https.dns_host, &token)?;
    note(&db, What::DnsTokenSet, "").await?;
    dns::take_over(&db, settings.https.dns_host, &others).await?;
    // It just worked with the DNS host, so the server needn't wait because of what failed before.
    for job in [RENEW, KEEP_NAME] {
        jobs::want(&*db, job).await?;
    }
    db.close().await;
    let next = if has_own_files {
        "Restart the server. It goes on using the files in https.certificate and https.key, which have to be for this name."
    } else {
        "Restart the server: it then gets its certificate, which takes a few minutes."
    };
    println!(
        "Saved. {next} After that, open {}",
        address(&name, settings.https.port)
    );
    if wanted.is_none() {
        println!("{}", Problem::HomeAddressUnknown.message());
    }
    Ok(())
}

/// Tries the name and the token at the DNS host. Returns the address the name will lead to, and what others
/// put at the name that is in the way.
async fn try_out(
    settings: &settings::Https,
    name: &str,
    token: &Secret,
    db: &SqlitePool,
) -> Result<(Option<Record>, Vec<Record>)> {
    let dns = Dns::new(settings.dns_host, token.clone(), db.clone())?;
    let wanted = home_address(settings).map(|home| Record::new(name, "A", home));
    let others = dns.try_out(name, wanted.as_slice()).await?;
    Ok((wanted, others))
}

/// One line from the console, or from whatever takes its place.
fn ask(question: &str) -> Result<String> {
    print!("{question}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .context("can't read the answer")?;
    Ok(line.trim().to_owned())
}

/// Never an argument: the shell's history and the list of processes show those.
fn ask_hidden(question: &str) -> Result<Secret> {
    let line = if io::stdin().is_terminal() {
        rpassword::prompt_password(question).context("can't read the token")?
    } else {
        ask(question)?
    };
    Ok(line.into())
}

#[cfg(test)]
pub mod tests {
    use std::{os::unix::fs::PermissionsExt, slice};

    use rcgen::{CertificateParams, KeyPair};

    use super::*;
    use crate::testing::TestServer;

    /// A certificate that ends in so many days, and its key.
    pub fn made(name: &str, days: i64) -> (String, String) {
        made_from(name, -60 * DAY, days * DAY)
    }

    /// From and until so many milliseconds from now.
    fn made_from(name: &str, first: i64, last: i64) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut wanted = CertificateParams::new([name.to_owned()]).unwrap();
        let now = time::OffsetDateTime::from_unix_timestamp(clock::now() / SECOND).unwrap();
        wanted.not_before = now + time::Duration::milliseconds(first);
        wanted.not_after = now + time::Duration::milliseconds(last);
        let certificate = wanted.self_signed(&key).unwrap();
        (certificate.pem(), key.serialize_pem())
    }

    impl Https {
        pub async fn use_for_test(&self, (chain, key): &(String, String)) {
            let (chain, key) = (chain.clone().into_bytes(), key.clone().into_bytes());
            let from = CertificateFrom::LetsEncrypt;
            self.take(from, chain, key, clock::now()).await.unwrap();
        }
    }

    fn named(name: &str) -> settings::Https {
        settings::Https {
            name: Some(name.to_owned()),
            home_address: Some(Ipv4Addr::new(192, 168, 77, 2)),
            ..Default::default()
        }
    }

    async fn shown(server: &TestServer, admin: &str) -> Value {
        let answer = server.ask(admin, "GET /v1/https", Value::Null).await;
        assert_eq!(answer.status, 200);
        answer.body
    }

    #[tokio::test]
    async fn new_files_of_the_owner_count_and_bad_ones_leave_the_last_good_ones() {
        let folder = tempfile::tempdir().unwrap();
        let (chain, key) = (folder.path().join("c.pem"), folder.path().join("k.pem"));
        let put = |chain_text: &str, key_text: &str| {
            fs::write(&chain, chain_text).unwrap();
            fs::write(&key, key_text).unwrap();
        };
        let https = settings::Https {
            certificate: Some(chain.clone()),
            key: Some(key.clone()),
            ..Default::default()
        };
        let server = TestServer::with_https(&https).await;
        let admin = server.admin().await;
        let ends = async || {
            let answer = shown(&server, &admin).await;
            let left = answer["certificate"]["ends_at"].as_i64()? - clock::now();
            Some((left + HOUR) / DAY)
        };
        let not_working = json!({"kind": "https_not_working", "problem": "certificate_files"});

        // None at all yet.
        let (https, db) = (&server.app.https, &server.app.db);
        https.take_what_is_there(db, clock::now()).await.unwrap();
        assert_eq!(ends().await, None);
        assert_eq!(
            server.other_warnings(&admin).await,
            slice::from_ref(&not_working)
        );

        let (first, second, over) = (made("a", 30), made("a", 60), made("a", -1));
        put(&first.0, &first.1);
        renew(server.app.clone()).await.unwrap();
        assert_eq!(ends().await, Some(30));
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);

        for (chain, key) in [
            (&*second.0, &*first.1),
            (&over.0, &over.1),
            (&second.0, "nothing"),
            ("nothing", &second.1),
        ] {
            put(chain, key);
            assert!(renew(server.app.clone()).await.is_err());
            assert_eq!(ends().await, Some(30));
            assert_eq!(
                server.other_warnings(&admin).await,
                slice::from_ref(&not_working)
            );
        }
        put(&second.0, &second.1);
        renew(server.app.clone()).await.unwrap();
        assert_eq!(ends().await, Some(60));
        let shown = shown(&server, &admin).await;
        assert_eq!(shown["certificate"]["from"], "own_files");
        assert_eq!(
            (&shown["is_on"], &shown["problems"]),
            (&json!(true), &json!([]))
        );
    }

    #[tokio::test]
    async fn files_that_browsers_would_refuse_leave_the_good_ones_in_use() {
        let folder = tempfile::tempdir().unwrap();
        let (chain, key) = (folder.path().join("c.pem"), folder.path().join("k.pem"));
        let https = settings::Https {
            certificate: Some(chain.clone()),
            key: Some(key.clone()),
            ..named("tv.example.com")
        };
        let server = TestServer::with_https(&https).await;
        let admin = server.admin().await;
        for (pair, is_good) in [
            (made("tv.example.com", 30), true),
            (made_from("tv.example.com", 5 * DAY, 90 * DAY), false),
            // Soon is not yet: browsers refuse it until then.
            (made_from("tv.example.com", HOUR / 2, 90 * DAY), false),
            (made("nas.example.net", 60), false),
            (made("*.example.com", 40), true),
        ] {
            fs::write(&chain, &pair.0).unwrap();
            fs::write(&key, &pair.1).unwrap();
            let before = shown(&server, &admin).await["certificate"].clone();
            assert_eq!(renew(server.app.clone()).await.is_ok(), is_good);
            let after = shown(&server, &admin).await["certificate"].clone();
            assert_eq!(before != after, is_good);
            assert_eq!(server.other_warnings(&admin).await.is_empty(), is_good);
        }
    }

    #[tokio::test]
    async fn a_token_is_only_for_the_dns_host_its_file_names() {
        let mut settings = named("tv.example.com");
        for text in [
            "token\ncloudflare\n",
            "token\nbunny",
            "token\n",
            "token\n\n",
        ] {
            for (host, line) in [
                (DnsHost::Bunny, "\nbunny"),
                (DnsHost::Cloudflare, "\ncloudflare"),
            ] {
                let is_for = text.contains(line);
                settings.dns_host = host;
                let server = TestServer::with_https(&settings).await;
                let https = &server.app.https;
                save(&https.secrets, TOKEN, text).unwrap();
                assert_eq!(https.token().unwrap().is_some(), is_for, "{host} {text}");
            }
        }
        assert_eq!(DnsHost::DigitalOcean.to_string(), "digitalocean");
    }

    #[tokio::test]
    async fn secrets_that_cannot_be_used_are_a_warning_and_a_certificate_is_saved_later() {
        // Nothing is closed to a user who may do anything.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let server = TestServer::with_https(&named("tv.example.com")).await;
        let admin = server.admin().await;
        let https = &server.app.https;
        save_token(&https.secrets, DnsHost::Cloudflare, &"token".into()).unwrap();
        let rights = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let unusable = json!({"kind": "https_not_working", "problem": "secrets_folder"});
        let warned = async || server.other_warnings(&admin).await == slice::from_ref(&unusable);

        // The token, then the whole folder. Neither job gets as far as the DNS host.
        let token = https.secrets.join(TOKEN);
        for path in [&token, &https.secrets] {
            rights(path, 0);
            for job in [
                renew(server.app.clone()).await,
                keep_name(server.app.clone()).await,
            ] {
                assert!(job.is_err());
            }
            assert!(warned().await);
            assert_eq!(shown(&server, &admin).await["has_dns_token"], true);
            rights(path, 0o700);
        }
        remove_file(&token).unwrap();
        keep_name(server.app.clone()).await.unwrap();

        // At a start.
        save(&https.secrets, CERTIFICATE, "").unwrap();
        rights(&https.secrets.join(CERTIFICATE), 0);
        let db = &server.app.db;
        https.take_what_is_there(db, clock::now()).await.unwrap();
        assert!(warned().await);

        // A certificate that came while the folder was closed.
        let made = made("*.example.com", 30);
        https.use_for_test(&made).await;
        https.now().unsaved = Some(format!("{}\n{}", made.0, made.1).into());
        rights(&https.secrets, 0o500);
        for _ in 0..2 {
            assert!(renew(server.app.clone()).await.is_err());
            assert!(warned().await);
        }
        rights(&https.secrets, 0o700);
        // It has no token.
        assert!(renew(server.app.clone()).await.is_err());
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        let saved = fs::read_to_string(https.secrets.join(CERTIFICATE)).unwrap();
        assert!(saved.starts_with(&made.0));
        assert!(https.now().unsaved.is_none());
    }

    #[tokio::test]
    async fn the_saved_certificate_is_used_only_for_its_name() {
        let good = made("*.example.com", 30);
        let over = made("*.example.com", -1);
        for (name, pair, is_used) in [
            ("tv.example.com", &good, true),
            ("tv.example.net", &good, false),
            ("a.tv.example.com", &good, false),
            ("tv.example.com", &over, false),
        ] {
            let server = TestServer::with_https(&named(name)).await;
            let https = &server.app.https;
            save(
                &https.secrets,
                CERTIFICATE,
                &format!("{}\n{}", pair.0, pair.1),
            )
            .unwrap();
            let db = &server.app.db;
            https.take_what_is_there(db, clock::now()).await.unwrap();
            assert_eq!(https.has_certificate(), is_used, "{name}");
        }
    }

    #[tokio::test]
    async fn the_records_follow_what_the_name_leads_to() {
        let server = TestServer::with_https(&named("tv.example.com")).await;
        let (name, second) = ("tv.example.com", "tv-home.example.com");
        for (leads, expected) in [
            (Leads::Home, vec![(name, "A", "192.168.77.2")]),
            (
                Leads::Ipv4(Ipv4Addr::new(203, 0, 113, 5)),
                vec![(name, "A", "203.0.113.5"), (second, "A", "192.168.77.2")],
            ),
            (
                Leads::Ipv6("2001:db8::5".parse().unwrap()),
                vec![(name, "A", "192.168.77.2"), (name, "AAAA", "2001:db8::5")],
            ),
        ] {
            let expected = expected.into_iter();
            let expected: Vec<_> = expected.map(|(n, k, c)| Record::new(n, k, c)).collect();
            assert_eq!(server.app.https.wanted(leads).unwrap(), expected);
        }
        // Without IPv4 at home.
        let own = "2001:db8::5".parse().unwrap();
        let records = records_for(name, None, Leads::Ipv6(own));
        assert_eq!(records.unwrap(), [Record::new(name, "AAAA", own)]);
        let records = records_for(name, None, Leads::Home);
        assert_eq!(records, Err(Problem::HomeAddressUnknown));
    }

    #[test]
    fn a_certificate_is_renewed_in_time() {
        let certificate = |days: i64| Certificate {
            from: CertificateFrom::LetsEncrypt,
            starts_at: 0,
            ends_at: days * DAY,
            itself: CertificateDer::from(Vec::new()),
        };
        // How long it lives, when it is old, and when that is worth a warning. In days.
        for (life, old, warn) in [(90, 60, 76), (45, 30, 36), (6, 4, 5)] {
            let certificate = certificate(life);
            assert!(!certificate.is_old(old * DAY - HOUR), "{life}");
            assert!(certificate.is_old(old * DAY), "{life}");
            assert!(!certificate.ends_soon(old * DAY), "{life}");
            assert!(certificate.ends_soon(warn * DAY + HOUR), "{life}");
        }

        let now = 100 * DAY;
        let ask_again = now + ASK_LETS_ENCRYPT_EVERY;
        for (window, random, expected) in [
            ((now - DAY, now - HOUR), 0, true),
            ((now - DAY, now - HOUR), u64::MAX, true),
            ((ask_again, ask_again + DAY), 0, false),
            ((now, ask_again + DAY), 0, true),
            ((now, ask_again + DAY), ASK_LETS_ENCRYPT_EVERY as u64, false),
            // Nonsense.
            ((now + DAY, now), 5, false),
        ] {
            assert_eq!(is_time(window, now, random), expected, "{window:?}");
        }
    }

    #[tokio::test]
    async fn trouble_with_the_next_certificate_is_no_warning_while_this_one_is_good() {
        let server = TestServer::with_https(&named("tv.example.com")).await;
        let admin = server.admin().await;
        // It has no token.
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        assert!(renew(server.app.clone()).await.is_err());
        let not_working = json!({"kind": "https_not_working", "problem": "no_dns_token"});
        assert_eq!(server.other_warnings(&admin).await, [not_working]);

        server
            .app
            .https
            .use_for_test(&made("*.example.com", 30))
            .await;
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        let problems = shown(&server, &admin).await["problems"].clone();
        assert_eq!(problems[0]["problem"], "no_dns_token");

        // 60 days are over already, so a fifth of its life is 18.
        server
            .app
            .https
            .use_for_test(&made("*.example.com", 13))
            .await;
        let found = server.other_warnings(&admin).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["kind"], "certificate_ends_soon");
    }

    #[tokio::test]
    async fn after_a_restart_the_last_failures_are_still_known() {
        let mut server = TestServer::with_https(&named("tv.example.com")).await;
        let admin = server.admin().await;
        let https = &server.app.https;
        let run = async |server: &TestServer, name: &'static str, error: Trouble| {
            let error = Mutex::new(Some(error));
            let app = &server.app;
            let mut jobs = jobs::Jobs::new(app.db.clone(), Default::default());
            jobs::make_due(&app.db, name).await.unwrap();
            jobs.start(name, Duration::from_secs(3600), move || {
                let error = error.lock().unwrap().take().unwrap();
                async { Err(error.into()) }
            });
            jobs.stop(Duration::from_secs(3600)).await;
        };
        // It has no token.
        let Err(no_token) = https.renew(&server.app).await else {
            panic!("it had a token")
        };
        run(&server, RENEW, no_token).await;
        https.keep_name(&server.app).await.unwrap();
        let taken = Trouble::new(Problem::NameTaken, "more");
        run(&server, KEEP_NAME, taken).await;
        let start = async |server: &mut TestServer| {
            server.start_again().await;
            let (https, db) = (&server.app.https, &server.app.db);
            https.take_what_is_there(db, clock::now()).await.unwrap();
            let shown = shown(server, &admin).await["problems"].clone();
            let shown = shown.as_array().unwrap().iter();
            shown.map(|one| one["problem"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(start(&mut server).await, ["no_dns_token", "name_taken"]);
        let warning = |problem| json!({"kind": "https_not_working", "problem": problem});
        let expected = [warning("no_dns_token"), warning("name_taken")];
        assert_eq!(server.other_warnings(&admin).await, expected);

        // Not any more once someone did something about it.
        jobs::want(&server.app.db, RENEW).await.unwrap();
        assert_eq!(start(&mut server).await, ["name_taken"]);
    }

    #[tokio::test]
    async fn a_failure_with_other_settings_or_another_token_says_nothing_after_a_restart() {
        // Nothing is closed to a user who may do anything.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        type Change = fn(&mut settings::Https, &Path);
        let rights = |token: &Path, mode| {
            fs::set_permissions(token, fs::Permissions::from_mode(mode)).unwrap();
        };
        let changes: [(&str, Change); 7] = [
            ("nothing", |_, _| ()),
            ("name", |https, _| {
                https.name = Some("tv2.example.com".into())
            }),
            ("DNS host", |https, _| https.dns_host = DnsHost::Bunny),
            ("address", |https, _| https.home_address = None),
            // Only one of the two, because with both the files themselves are looked at.
            ("files", |https, _| https.key = Some("/k.pem".into())),
            ("token", |_, token| {
                let file = fs::File::options().write(true).open(token).unwrap();
                file.set_modified(std::time::UNIX_EPOCH).unwrap();
            }),
            ("rights of the token", |_, _| ()),
        ];
        for (what, change) in changes {
            let mut server = TestServer::with_https(&named("tv.example.com")).await;
            let token = server.app.https.secrets.join(TOKEN);
            save(&server.app.https.secrets, TOKEN, "of another host\nhetzner").unwrap();
            if what.starts_with("rights") {
                rights(&token, 0);
            }
            // Real runs, which save what they went by. They have no token that counts.
            assert!(renew(server.app.clone()).await.is_err());
            let _ = keep_name(server.app.clone()).await;
            let fail = sqlx::query("UPDATE jobs SET failed_at = ?, failures = 9, error = ?");
            let fail = fail.bind(clock::now()).bind(Problem::NameTaken.message());
            fail.execute(&server.app.db).await.unwrap();

            change(server.https(), &token);
            rights(&token, 0o600);
            server.start_again().await;
            let (https, db) = (&server.app.https, &server.app.db);
            https.take_what_is_there(db, clock::now()).await.unwrap();
            let is_known = what == "nothing";
            let expected = is_known.then_some(Problem::NameTaken);
            let shown = {
                let state = https.now();
                [state.renewing, state.name]
            };
            assert_eq!(shown, [expected; 2], "{what}");
            let wanted = sqlx::query_scalar::<_, bool>("SELECT is_wanted FROM jobs");
            let wanted = wanted.fetch_all(db).await.unwrap();
            assert_eq!(wanted, [!is_known; 2], "{what}");
        }
    }

    #[tokio::test]
    async fn a_new_token_ends_the_wait_of_a_job_that_runs_with_the_old_one() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
        let mut jobs = jobs::Jobs::new(server.app.db.clone(), server.app.jobs.clone());
        for job in [RENEW, KEEP_NAME] {
            let (gate, started) = (gate.clone(), started.clone());
            jobs.start(job, Duration::from_secs(3600), move || {
                started.send(job).unwrap();
                let gate = gate.clone();
                async move {
                    gate.acquire().await?.forget();
                    anyhow::bail!("the old token")
                }
            });
        }
        let mut both = async || {
            let mut both = [starts.recv().await.unwrap(), starts.recv().await.unwrap()];
            both.sort();
            both
        };
        assert_eq!(both().await, [KEEP_NAME, RENEW]);
        let sent = json!({"token": "new"});
        let set = server.ask(&admin, "PUT /v1/https/dns-token", sent).await;
        assert_eq!(set.status, 204);
        gate.add_permits(2);
        // Without the wish the next one comes after a minute, and this waits until then.
        let again = timeout(Duration::from_secs(30), both()).await;
        assert_eq!(again.unwrap(), [KEEP_NAME, RENEW]);
        gate.add_permits(2);
        jobs.stop(Duration::from_secs(3600)).await;
    }

    #[tokio::test]
    async fn the_token_goes_in_its_file_and_nowhere_else() {
        // Without a name there is no DNS host to try it with.
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let file = server.config().join("secrets/dns-token");
        let set = async |server: &TestServer, token: &str| {
            let sent = json!({"token": token});
            server.ask(&admin, "PUT /v1/https/dns-token", sent).await
        };
        for wrong in ["", "  ", "two words", "a\u{e9}", &"x".repeat(513)] {
            assert_eq!(set(&server, wrong).await.status, 422, "{wrong}");
        }
        assert!(!file.exists());
        assert_eq!(shown(&server, &admin).await["has_dns_token"], false);
        assert_eq!(set(&server, " MARKED-token\n").await.status, 204);
        let saved = "MARKED-token\ncloudflare\n";
        assert_eq!(fs::read_to_string(&file).unwrap(), saved);
        let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(rights(&file), 0o600);
        assert_eq!(rights(file.parent().unwrap()), 0o700);
        let answer = shown(&server, &admin).await;
        assert_eq!(answer["has_dns_token"], true);
        assert!(!answer.to_string().contains("MARKED"));

        // A backup says that there was one, and a restore leaves it where it is.
        let secrets = file.parent().unwrap().to_owned();
        fs::write(secrets.join(CERTIFICATE), "MARKED-key").unwrap();
        let record = |name: &str| [Record::new(name, "A", "192.168.77.2")];
        let db = &server.app.db;
        dns::take_over(db, DnsHost::Cloudflare, &record("old.example.com"))
            .await
            .unwrap();
        let name = server.back_up().await;
        let unpacked = tempfile::tempdir().unwrap();
        let archive = fs::File::open(server.backups().join(&name)).unwrap();
        let manifest = crate::backup::unpack(archive, unpacked.path()).unwrap();
        assert!(manifest.had_dns_token);
        for unpacked in fs::read_dir(unpacked.path()).unwrap() {
            let bytes = fs::read(unpacked.unwrap().path()).unwrap();
            assert!(!bytes.windows(6).any(|part| part == b"MARKED"));
        }
        let prepare = async |server: &TestServer| {
            let choice = crate::testing::choice(&name);
            let plan = server.ask(&admin, "POST /v1/restore", choice).await;
            assert_eq!(plan.status, 200, "{}", plan.body);
            plan.body["plan"].clone()
        };
        let plan = prepare(&server).await;
        assert_eq!(plan["type_again"], json!([]));
        let forget = sqlx::query("DELETE FROM dns_records");
        forget.execute(&server.app.db).await.unwrap();
        let db = &server.app.db;
        dns::take_over(db, DnsHost::Cloudflare, &record("tv.example.com"))
            .await
            .unwrap();
        let start = json!({"id": plan["id"]});
        let started = server.ask(&admin, "POST /v1/restore/start", start).await;
        assert_eq!(started.status, 200, "{}", started.body);
        server.start_again().await;
        assert_eq!(fs::read_to_string(&file).unwrap(), saved);
        assert!(secrets.join(CERTIFICATE).exists());
        // What the DNS host has from this machine now, and not what the backup says about one.
        let ours = dns::all(&mut server.app.db.acquire().await.unwrap()).await;
        let ours: Vec<_> = ours.unwrap().into_iter().map(|row| row.1).collect();
        assert_eq!(ours, ["tv.example.com"]);

        let admin = server.admin().await;
        let remove = "DELETE /v1/https/dns-token";
        assert_eq!(server.ask(&admin, remove, Value::Null).await.status, 204);
        assert!(!file.exists());
        assert_eq!(server.ask(&admin, remove, Value::Null).await.status, 404);
        let activity = server.ask(&admin, "GET /v1/activity", Value::Null).await;
        assert_eq!(activity.body["activity"][0]["what"], "dns_token_removed");
        assert!(!activity.body.to_string().contains("MARKED"));
        // As on a new machine.
        let choice = crate::testing::choice(&name);
        let plan = server.ask(&admin, "POST /v1/restore", choice).await;
        assert_eq!(plan.body["plan"]["type_again"], json!(["dns_token"]));
    }

    #[tokio::test]
    async fn a_port_that_is_not_free_is_a_warning_and_no_more() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut https = named("tv.example.com");
        https.port = taken.local_addr().unwrap().port();
        let server = TestServer::with_https(&https).await;
        let admin = server.admin().await;
        assert!(server.app.https.bind(Ipv4Addr::LOCALHOST.into()).is_none());
        let expected = json!({"kind": "https_not_working", "problem": "port_not_free"});
        assert_eq!(server.other_warnings(&admin).await, [expected]);
    }
}
