//! Settings: a TOML file, overridden by `RUSTFIN_` environment variables.

use std::{
    collections::HashMap,
    fmt,
    fs::{self, DirBuilder, OpenOptions},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use axum::http::HeaderValue;
use config::{Config, Environment, File, FileFormat, Value, ValueKind};
use ipnet::IpNet;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use url::Url;
use utoipa::ToSchema;

use crate::outside::second_name;

const NETWORKS: &str =
    "This takes a list of addresses or ranges, such as 192.0.2.7 or 192.168.1.0/24.";

/// Every setting, and what it takes, for people who change it through `/v1`. None: only on the
/// server's machine, because a wrong value could run any program or leave no way back in.
/// The parser refuses an unknown setting too, but can't say which file it is in.
pub const KEYS: [(&str, Option<&str>); 24] = [
    ("ffmpeg_path", None),
    (
        "films.country",
        Some("This takes the two letters of a country, such as US or DE."),
    ),
    ("folders.backups", None),
    ("folders.cache", None),
    ("folders.config", None),
    ("folders.transcode", None),
    ("http.address", None),
    (
        "http.allowed_websites",
        Some("This takes a list of exact addresses, such as https://app.example.com."),
    ),
    ("http.home_networks", Some(NETWORKS)),
    ("http.port", None),
    (
        "http.public_address",
        Some("This takes one exact address, such as https://tv.example.com."),
    ),
    ("http.trusted_proxies", Some(NETWORKS)),
    ("https.certificate", None),
    (
        "https.dns_host",
        Some("This takes cloudflare, bunny, desec, digitalocean, gandi or hetzner."),
    ),
    (
        "https.home_address",
        Some("This takes this machine's IPv4 address at home, such as 192.168.1.10."),
    ),
    ("https.key", None),
    (
        "https.name",
        Some(
            "This takes a name below your own domain, in lower case, such as tv.example.com. Unless https.outside_access is off, there has to be one, and with -home added to its first part it must still be a valid name.",
        ),
    ),
    (
        "https.outside_access",
        Some(
            "This takes off, on or by_hand. For on and by_hand, https.name has to be set, and with -home added to its first part it must still be a valid name.",
        ),
    ),
    ("https.port", None),
    ("log.format", Some("This takes text or json.")),
    (
        "log.level",
        Some("This takes error, warn, info, debug or trace."),
    ),
    (
        "playback.conversions",
        Some("This takes a whole number from 1 to 100."),
    ),
    (
        "playback.threads",
        Some("This takes a whole number from 1 to 64."),
    ),
    ("updates.check", Some("This takes true or false.")),
];

/// The settings that go in a backup and come back with it. All others belong to the machine: a restore
/// must not move the port, open the server to other networks, or name a program to run.
pub const MOVING: [&str; 4] = [
    "http.allowed_websites",
    "log.format",
    "log.level",
    "updates.check",
];

type Env = HashMap<String, String>;
/// Where each setting comes from.
pub type Origins = HashMap<String, Origin>;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SettingOrigin)]
pub enum Origin {
    Default,
    File,
    /// An environment variable. It wins over the file.
    Variable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(skip)]
    pub source: Source,
    #[serde(default)]
    pub http: Http,
    #[serde(default)]
    pub https: Https,
    pub folders: Folders,
    #[serde(default)]
    pub log: Log,
    #[serde(default)]
    pub playback: Playback,
    #[serde(default)]
    pub updates: Updates,
    #[serde(default)]
    pub films: Films,
    pub ffmpeg_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Http {
    /// `::` means every address, IPv4 too.
    pub address: IpAddr,
    pub port: u16,
    #[serde(deserialize_with = "public_address")]
    pub public_address: Option<String>,
    #[serde(deserialize_with = "networks")]
    pub trusted_proxies: Vec<IpNet>,
    #[serde(deserialize_with = "networks")]
    pub home_networks: Vec<IpNet>,
    #[serde(deserialize_with = "websites", serialize_with = "website_texts")]
    pub allowed_websites: Vec<HeaderValue>,
}

impl Default for Http {
    fn default() -> Self {
        Self {
            address: Ipv6Addr::UNSPECIFIED.into(),
            port: 8420,
            public_address: None,
            trusted_proxies: Vec::new(),
            home_networks: Vec::new(),
            allowed_websites: Vec::new(),
        }
    }
}

/// HTTPS at home. It is on with a `name` or a `certificate`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Https {
    pub port: u16,
    #[serde(deserialize_with = "server_name")]
    pub name: Option<String>,
    pub dns_host: DnsHost,
    /// The owner's own files, instead of a certificate from Let's Encrypt.
    pub certificate: Option<PathBuf>,
    pub key: Option<PathBuf>,
    #[serde(deserialize_with = "home_address")]
    pub home_address: Option<Ipv4Addr>,
    pub outside_access: OutsideAccess,
}

impl Default for Https {
    fn default() -> Self {
        Self {
            port: 8421,
            name: None,
            dns_host: DnsHost::Cloudflare,
            certificate: None,
            key: None,
            home_address: None,
            outside_access: OutsideAccess::Off,
        }
    }
}

/// Whether people can reach the server from outside through its own HTTPS port.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = OutsideAccessMode)]
pub enum OutsideAccess {
    Off,
    /// The server asks the router to open the port.
    On,
    /// The owner opened the port, and the server asks the router for nothing.
    ByHand,
}

/// Where the domain's DNS is.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DnsHost {
    Cloudflare,
    // Nobody has tried these yet.
    Bunny,
    Desec,
    DigitalOcean,
    Gandi,
    Hetzner,
}

/// As in the settings file.
impl fmt::Display for DnsHost {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(to)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Folders {
    pub config: PathBuf,
    pub cache: PathBuf,
    pub transcode: PathBuf,
    backups: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    pub format: LogFormat,
    pub level: LogLevel,
}

/// Converting films while they are watched.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Playback {
    /// How many at once. None: one for every 4 processor threads.
    pub conversions: Option<u32>,
    /// How many threads each one gets, for reading the film and again for the result.
    pub threads: u32,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            conversions: None,
            threads: 4,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Whether to ask GitHub once a day.
    pub check: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Films {
    /// Whose age ratings count, as two capital letters.
    #[serde(deserialize_with = "country")]
    pub country: String,
}

impl Default for Films {
    fn default() -> Self {
        Self {
            country: "US".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

/// How bad a line in the log is, the worst first. As a setting it is for Rustfin's own lines: other
/// crates stay at `warn`, because below it some write addresses and headers.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, PartialOrd, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

/// The process environment. Text that isn't UTF-8 is kept in altered form, so it fails visibly.
pub fn environment() -> Env {
    std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

impl Settings {
    /// Reads `file`, or `rustfin.toml` in the config folder when none is named and it exists.
    pub fn load(file: Option<&Path>, mut env: Env) -> Result<Self> {
        // Names the settings file itself, so it isn't a setting.
        env.remove("RUSTFIN_CONFIG");
        if let Some(path) = env.get("FFMPEG_PATH").cloned() {
            env.entry("RUSTFIN_FFMPEG_PATH".into()).or_insert(path);
        }

        // Kept while the server runs, so without what else is in there: it can be anyone's secret.
        env.retain(|name, _| {
            let name = name.to_ascii_lowercase();
            ["home", "rustfin_", "xdg_"]
                .iter()
                .any(|start| name.starts_with(start))
        });
        let folder = env.get("RUSTFIN_FOLDERS__CONFIG");
        let folder = folder.map_or_else(|| config_folder(&env), PathBuf::from);
        let source = Source {
            file: file.map_or(folder.join("rustfin.toml"), Path::to_owned),
            is_named: file.is_some(),
            env,
        };
        let settings = source.read(None)?.0;
        Ok(Self { source, ..settings })
    }
}

/// What the settings are read from, to read them again while the server runs.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub file: PathBuf,
    is_named: bool,
    env: Env,
}

impl Source {
    /// Reads the settings the way every start does. `text` takes the place of the file.
    pub fn read(&self, text: Option<&str>) -> Result<(Settings, Origins)> {
        let (settings, origins) = self.parse(text)?;
        let https = &settings.https;
        ensure!(
            https.port != 0,
            "https.port can't be 0: that is another free port at each start, and nobody could know the server's address"
        );
        ensure!(
            https.certificate.is_some() == https.key.is_some(),
            "https.certificate and https.key belong together: set both or neither"
        );
        if https.outside_access != OutsideAccess::Off {
            let name = https.name.as_deref().context(
                "https.outside_access needs https.name: set that too, or set https.outside_access to off",
            )?;
            ensure!(
                is_server_name(&second_name(name)),
                "https.name is too long for outside access, which adds -home to its first part: choose a shorter name, or set https.outside_access to off"
            );
        }
        let playback = &settings.playback;
        ensure!(
            playback
                .conversions
                .is_none_or(|most| (1..=100).contains(&most)),
            "playback.conversions must be from 1 to 100"
        );
        ensure!(
            (1..=64).contains(&playback.threads),
            "playback.threads must be from 1 to 64"
        );
        let files = [
            ("https.certificate", &https.certificate),
            ("https.key", &https.key),
        ];
        let files = files.map(|(key, path)| Some((key, path.clone()?)));
        let paths = settings.folders.all().into_iter();
        for (key, path) in paths.chain(files.into_iter().flatten()) {
            ensure!(
                path.is_absolute(),
                "{key} must be a full path starting with /, but it is {path:?}"
            );
        }
        Ok((settings, origins))
    }

    /// The settings of a server like the one `now` is for, with nothing set.
    pub fn defaults(&self, now: &Settings) -> Result<Settings> {
        let mut nothing_set = self.clone();
        let is_setting = |name: &str| name.to_ascii_lowercase().starts_with("rustfin_");
        nothing_set.env.retain(|name, _| !is_setting(name));
        let mut defaults = nothing_set.parse(Some(""))?.0;
        defaults.folders.backups = Some(now.folders.config.join("backups"));
        Ok(defaults)
    }

    fn parse(&self, text: Option<&str>) -> Result<(Settings, Origins)> {
        let cache_folder = xdg(&self.env, "XDG_CACHE_HOME", ".cache");
        let mut builder = Config::builder();
        for (key, path) in [
            ("folders.config", config_folder(&self.env)),
            ("folders.transcode", cache_folder.join("transcode")),
            ("folders.cache", cache_folder),
        ] {
            builder = builder.set_default(key, path.to_string_lossy().into_owned())?;
        }
        if let Some(text) = text {
            builder = builder.add_source(File::from_str(text, FileFormat::Toml));
        } else if self.is_named || self.file.is_absolute() {
            // A file named on purpose must be there; the default one is optional.
            builder = builder.add_source(
                File::from(&*self.file)
                    .format(FileFormat::Toml)
                    .required(self.is_named),
            );
        }
        let config = builder
            .add_source(
                Environment::with_prefix("RUSTFIN")
                    .prefix_separator("_")
                    .separator("__")
                    .source(Some(self.env.clone())),
            )
            .build()
            .context("can't read the settings")?;
        let mut origins = Origins::new();
        find_origins(&config.cache, "", &mut origins)?;
        let mut settings: Settings = config.try_deserialize().context("can't use the settings")?;
        settings.folders.backups = Some(settings.folders.backups());
        Ok((settings, origins))
    }
}

impl Folders {
    pub fn backups(&self) -> PathBuf {
        self.backups
            .clone()
            .unwrap_or_else(|| self.config.join("backups"))
    }

    pub fn logs(&self) -> PathBuf {
        self.config.join("logs")
    }

    /// All of them as they really are, with links followed: nothing in here is a film.
    pub fn own(&self) -> Vec<PathBuf> {
        let folders = self.all().into_iter();
        let real = |(_, path): (_, PathBuf)| path.canonicalize().unwrap_or(path);
        folders.map(real).collect()
    }

    fn all(&self) -> [(&'static str, PathBuf); 4] {
        [
            ("folders.config", self.config.clone()),
            ("folders.cache", self.cache.clone()),
            ("folders.transcode", self.transcode.clone()),
            ("folders.backups", self.backups()),
        ]
    }

    /// Creates missing folders, for the server's user only, and checks that each can be written to.
    pub fn create(&self) -> Result<()> {
        let logs = ("folders.config", self.logs());
        for (key, path) in self.all().into_iter().chain([logs]) {
            let create = || {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&path)?;
                // Trying is the only sure test: a read-only mount passes a check of the rights.
                let probe = path.join(".rustfin-write-test");
                OpenOptions::new().create(true).append(true).open(&probe)?;
                fs::remove_file(&probe)
            };
            create().with_context(|| format!("can't write to {} ({key})", path.display()))?;
        }
        Ok(())
    }
}

/// A list in the file, or text with commas in a variable.
fn list<'de, D: Deserializer<'de>, T>(
    deserializer: D,
    read: fn(&str) -> Result<T, String>,
) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum List {
        Items(Vec<String>),
        Text(String),
    }
    let items = match List::deserialize(deserializer)? {
        List::Items(items) => items,
        List::Text(text) => text.split(',').map(|item| item.trim().to_owned()).collect(),
    };
    let items = items.iter().filter(|item| !item.is_empty());
    let read: Result<_, _> = items.map(|item| read(item)).collect();
    read.map_err(D::Error::custom)
}

fn networks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<IpNet>, D::Error> {
    list(deserializer, |text| {
        let address = text.parse::<IpAddr>().map(|ip| ip.to_canonical().into());
        address
            .or_else(|_| text.parse())
            .map_err(|_| format!("{text:?} is not an address or a range such as 192.168.1.0/24"))
    })
}

fn websites<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<HeaderValue>, D::Error> {
    list(deserializer, |text| {
        let address = exact_address(text)?;
        HeaderValue::try_from(address).map_err(|error| error.to_string())
    })
}

fn website_texts<S: Serializer>(websites: &[HeaderValue], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(
        websites
            .iter()
            .map(|website| website.to_str().unwrap_or_default()),
    )
}

fn public_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let address = String::deserialize(deserializer)?;
    if !address.starts_with("https://") {
        let problem = format!("{address:?} must start with https://");
        return Err(D::Error::custom(problem));
    }
    exact_address(&address).map(Some).map_err(D::Error::custom)
}

fn server_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let name = String::deserialize(deserializer)?;
    if is_server_name(&name) {
        return Ok(Some(name));
    }
    let problem = format!("{name:?} is not a name below a domain, such as tv.example.com");
    Err(D::Error::custom(problem))
}

/// Whether it is a DNS name in lower case with a domain above it: the certificate is for every name in that.
pub fn is_server_name(name: &str) -> bool {
    let is_label = |label: &str| {
        let is_plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
        (1..=63).contains(&label.len())
            && label.bytes().all(is_plain)
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    // Room for what goes in front of it, such as `_acme-challenge.`.
    name.len() <= 200
        && name.split('.').count() >= 3
        && name.split('.').all(is_label)
        // An IP address has only digits after the last dot.
        && name.rsplit('.').next().is_some_and(|last| !last.bytes().all(|c| c.is_ascii_digit()))
}

fn country<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let country = String::deserialize(deserializer)?;
    if country.len() == 2 && country.bytes().all(|c| c.is_ascii_alphabetic()) {
        return Ok(country.to_ascii_uppercase());
    }
    let problem = format!("{country:?} is not the two letters of a country, such as US or DE");
    Err(D::Error::custom(problem))
}

fn home_address<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Ipv4Addr>, D::Error> {
    let address = Ipv4Addr::deserialize(deserializer)?;
    if address.is_unspecified() || address.is_loopback() {
        let problem = format!("other devices can't reach this machine at {address}");
        return Err(D::Error::custom(problem));
    }
    Ok(Some(address))
}

/// Accepts an address only in the one form browsers send it in, because it is compared letter by
/// letter: scheme, host, and the port unless it is the scheme's usual one.
fn exact_address(text: &str) -> Result<String, String> {
    let url = Url::parse(text).ok();
    let exact = url.as_ref().and_then(|url| {
        let host = url
            .host_str()
            .filter(|host| !host.is_empty() && !host.contains('*'))?;
        let port = url
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default();
        Some(format!("{}://{host}{port}", url.scheme()).to_ascii_lowercase())
    });
    match exact {
        Some(exact) if exact == text => Ok(exact),
        Some(exact) => Err(format!("{text:?} is not exact: write {exact:?}")),
        None => Err(format!(
            "{text:?} is not one website's address, such as https://app.example.com"
        )),
    }
}

/// Finds where each setting comes from, and refuses one that doesn't exist.
fn find_origins(value: &Value, key: &str, origins: &mut Origins) -> Result<()> {
    if let ValueKind::Table(table) = &value.kind {
        for (name, value) in table {
            let key = if key.is_empty() {
                name.clone()
            } else {
                format!("{key}.{name}")
            };
            find_origins(value, &key, origins)?;
        }
    } else if KEYS.iter().any(|(name, _)| *name == key) {
        let from = match value.origin() {
            None => Origin::Default,
            Some("the environment") => Origin::Variable,
            Some(_) => Origin::File,
        };
        origins.insert(key.to_owned(), from);
    } else {
        bail!(
            "unknown setting {key} in {}",
            value.origin().unwrap_or("the settings")
        );
    }
    Ok(())
}

fn config_folder(env: &Env) -> PathBuf {
    xdg(env, "XDG_CONFIG_HOME", ".config")
}

/// Rustfin's own folder in an XDG base folder. The XDG rules say to ignore a relative path.
/// Without a home folder it is a relative path too, which is refused unless a setting replaces it.
fn xdg(env: &Env, variable: &str, in_home: &str) -> PathBuf {
    let absolute = |name: &str| env.get(name).map(PathBuf::from).filter(|p| p.is_absolute());
    absolute(variable)
        .unwrap_or_else(|| absolute("HOME").unwrap_or_default().join(in_home))
        .join("rustfin")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    fn error(file: Option<&Path>, pairs: &[(&str, &str)]) -> String {
        format!("{:#}", Settings::load(file, env(pairs)).unwrap_err())
    }

    #[test]
    fn defaults_follow_the_xdg_folders() {
        let s = Settings::load(None, env(&[("HOME", "/h"), ("XDG_CACHE_HOME", "/c")])).unwrap();
        assert_eq!((s.http.port, s.log.format), (8420, LogFormat::Text));
        let paths = s.folders.all().map(|(_, path)| path);
        assert_eq!(
            paths.each_ref().map(|path| path.to_str().unwrap()),
            [
                "/h/.config/rustfin",
                "/c/rustfin",
                "/c/rustfin/transcode",
                "/h/.config/rustfin/backups"
            ]
        );
    }

    #[test]
    fn variables_override_the_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("rustfin.toml"),
            "ffmpeg_path = '/file/ffmpeg'\n[http]\nport = 1\naddress = '::1'\n[log]\nformat = 'json'\n",
        )
        .unwrap();
        let s = Settings::load(
            None,
            env(&[
                ("HOME", "/h"),
                ("RUSTFIN_CONFIG", "/ignored"),
                ("RUSTFIN_FOLDERS__CONFIG", dir.path().to_str().unwrap()),
                ("RUSTFIN_HTTP__PORT", "9000"),
                ("FFMPEG_PATH", "/env/ffmpeg"),
            ]),
        )
        .unwrap();
        assert_eq!((s.http.port, s.http.address.is_loopback()), (9000, true));
        assert_eq!(s.log.format, LogFormat::Json);
        assert_eq!(s.ffmpeg_path.unwrap(), Path::new("/env/ffmpeg"));
        assert_eq!(s.folders.backups(), dir.path().join("backups"));
    }

    #[test]
    fn lists_come_from_the_file_or_from_a_variable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mine.toml");
        let text = "[http]\nhome_networks = ['100.64.0.0/10']\ntrusted_proxies = ['192.0.2.1']\n\
            allowed_websites = ['https://app.example.com', 'http://192.0.2.7:3000', 'capacitor://localhost']\n";
        fs::write(&file, text).unwrap();
        let load = |variable: (&str, &str)| {
            Settings::load(Some(&file), env(&[("HOME", "/h"), variable]))
                .unwrap()
                .http
        };
        let proxies = "RUSTFIN_HTTP__TRUSTED_PROXIES";
        let http = load((proxies, "192.0.2.0/24, ::ffff:192.0.2.9,2001:db8::1"));
        let text = |nets: &[IpNet]| nets.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(text(&http.home_networks), ["100.64.0.0/10"]);
        let expected = ["192.0.2.0/24", "192.0.2.9/32", "2001:db8::1/128"];
        assert_eq!(text(&http.trusted_proxies), expected);
        assert_eq!(http.allowed_websites.len(), 3);
        assert_eq!(text(&load((proxies, "")).trusted_proxies), [""; 0]);
        let http = load((
            "RUSTFIN_HTTP__PUBLIC_ADDRESS",
            "https://tv.example.com:8421",
        ));
        assert_eq!(http.public_address.unwrap(), "https://tv.example.com:8421");
    }

    #[test]
    fn refuses_addresses_that_are_not_exact() {
        let refused = |name: &str, value: &str| {
            let variable = format!("RUSTFIN_HTTP__{}", name.to_uppercase());
            let said = error(None, &[("HOME", "/h"), (&variable, value)]);
            assert!(said.contains(&format!("http.{name}")), "{said}");
            said
        };
        for website in [
            "*",
            "null",
            "app.example.com",
            "localhost:3000",
            "https://",
            "https://*.example.com",
            "file:///app",
        ] {
            let said = refused("allowed_websites", website);
            assert!(said.contains("not one website's address"), "{said}");
        }
        for website in [
            "https://app.example.com/",
            "https://app.example.com/path",
            "https://app.example.com?a",
            "https://app.example.com#a",
            "https://me@app.example.com",
            "https://App.Example.com",
            "https://app.example.com:443",
        ] {
            let said = refused("allowed_websites", website);
            assert!(said.contains("write \"https://app.example.com\""), "{said}");
        }
        refused("public_address", "http://tv.example.com");
        refused("public_address", "https://tv.example.com/rustfin");
        refused("trusted_proxies", "proxy.example.com");
        refused("home_networks", "192.168.1.0/33");
    }

    #[test]
    fn https_takes_a_name_below_a_domain_and_both_files_or_none() {
        let load = |pairs: &[(&str, &str)]| {
            Settings::load(None, env(&[&[("HOME", "/h")], pairs].concat())).map(|s| s.https)
        };
        let none = load(&[]).unwrap();
        assert_eq!((none.port, none.name, none.certificate), (8421, None, None));
        for name in [
            "tv.example.com",
            "a.b.example.com",
            "tv.xn--bcher-kva.example",
        ] {
            let https = load(&[("RUSTFIN_HTTPS__NAME", name)]).unwrap();
            assert_eq!(https.name.as_deref(), Some(name));
        }
        let long = format!("tv.{}.example.com", "a".repeat(64));
        for name in [
            "",
            "example.com",
            "TV.example.com",
            "*.example.com",
            "192.168.1.10",
            "tv.example.com.",
            "tv..example.com",
            "-tv.example.com",
            "https://tv.example.com",
            "tv.example.com:8421",
            &long,
        ] {
            assert!(load(&[("RUSTFIN_HTTPS__NAME", name)]).is_err(), "{name}");
        }
        for address in ["0.0.0.0", "127.0.0.1", "::1", "home"] {
            let variable = ("RUSTFIN_HTTPS__HOME_ADDRESS", address);
            assert!(load(&[variable]).is_err(), "{address}");
        }
        for host in [
            "cloudflare",
            "bunny",
            "desec",
            "digitalocean",
            "gandi",
            "hetzner",
        ] {
            load(&[("RUSTFIN_HTTPS__DNS_HOST", host)]).unwrap();
        }

        let e = error(None, &[("HOME", "/h"), ("RUSTFIN_HTTPS__PORT", "0")]);
        assert!(e.contains("https.port can't be 0"), "{e}");

        let (certificate, key) = ("RUSTFIN_HTTPS__CERTIFICATE", "RUSTFIN_HTTPS__KEY");
        assert!(load(&[(certificate, "/c.pem"), (key, "/k.pem")]).is_ok());
        let e = error(None, &[("HOME", "/h"), (certificate, "/c.pem")]);
        assert!(e.contains("belong together"), "{e}");
        let files = [("HOME", "/h"), (certificate, "/c.pem"), (key, "k.pem")];
        let e = error(None, &files);
        assert!(e.contains("https.key must be a full path"), "{e}");
    }

    #[test]
    fn outside_access_needs_a_name_with_room_for_the_second_one() {
        let load = |mode: &str, name: Option<&str>| {
            let mode = ("RUSTFIN_HTTPS__OUTSIDE_ACCESS", mode);
            let name = name.map(|name| ("RUSTFIN_HTTPS__NAME", name));
            let set: Vec<_> = [("HOME", "/h"), mode].into_iter().chain(name).collect();
            Settings::load(None, env(&set))
                .map(|settings| settings.https.outside_access)
                .map_err(|error| format!("{error:#}"))
        };
        let name = |first: usize| format!("{}.example.com", "a".repeat(first));
        for (word, mode) in [
            ("on", OutsideAccess::On),
            ("by_hand", OutsideAccess::ByHand),
        ] {
            assert_eq!(load(word, Some(&name(58))), Ok(mode));
            let e = load(word, Some(&name(59))).unwrap_err();
            assert!(e.contains("choose a shorter name"), "{e}");
            let e = load(word, None).unwrap_err();
            assert!(e.contains("needs https.name"), "{e}");
        }
        assert_eq!(load("off", Some(&name(63))), Ok(OutsideAccess::Off));
        assert_eq!(load("off", None), Ok(OutsideAccess::Off));
        assert!(load("yes", Some(&name(2))).is_err());
    }

    #[test]
    fn a_country_has_two_letters() {
        let load = |country: &str| {
            let set = env(&[("HOME", "/h"), ("RUSTFIN_FILMS__COUNTRY", country)]);
            Settings::load(None, set).map(|settings| settings.films.country)
        };
        assert_eq!(load("de").unwrap(), "DE");
        for wrong in ["", "D", "DEU", "D1", "\u{e9}", "Germany"] {
            assert!(load(wrong).is_err(), "{wrong}");
        }
        let nothing_set = Settings::load(None, env(&[("HOME", "/h")])).unwrap();
        assert_eq!(nothing_set.films.country, "US");
    }

    #[test]
    fn mistakes_name_the_key_and_where_it_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mine.toml");
        fs::write(&file, "[http]\nprot = 1\n").unwrap();
        let home = ("HOME", "/h");

        let e = error(Some(&file), &[home]);
        assert!(e.contains("http.prot") && e.contains("mine.toml"), "{e}");
        let e = error(None, &[home, ("RUSTFIN_FODLERS", "/x")]);
        assert!(e.contains("fodlers") && e.contains("environment"), "{e}");
        let e = error(None, &[home, ("RUSTFIN_HTTP__PROT", "1")]);
        assert!(e.contains("http.prot") && e.contains("environment"), "{e}");
        let e = error(None, &[home, ("RUSTFIN_HTTP__PORT", "lots")]);
        assert!(e.contains("http.port") && e.contains("environment"), "{e}");
        let e = error(None, &[home, ("RUSTFIN_FOLDERS__CACHE", "cache")]);
        assert!(e.contains("folders.cache"), "{e}");
        let e = error(None, &[]);
        assert!(e.contains("folders.config"), "{e}");
        let e = error(Some(Path::new("/no/such.toml")), &[home]);
        assert!(e.contains("/no/such.toml"), "{e}");
    }
}
