//! Settings: a TOML file, overridden by `RUSTFIN_` environment variables.

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    net::{IpAddr, Ipv6Addr},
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

const NETWORKS: &str =
    "This takes a list of addresses or ranges, such as 192.0.2.7 or 192.168.1.0/24.";

/// Every setting, and what it takes, for people who change it through `/v1`. None: only on the
/// server's machine, because a wrong value could run any program or leave no way back in.
/// The parser refuses an unknown setting too, but can't say which file it is in.
pub const KEYS: [(&str, Option<&str>); 14] = [
    ("ffmpeg_path", None),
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
    ("log.format", Some("This takes text or json.")),
    (
        "log.level",
        Some("This takes error, warn, info, debug or trace."),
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
    pub folders: Folders,
    #[serde(default)]
    pub log: Log,
    #[serde(default)]
    pub updates: Updates,
    ffmpeg_path: Option<PathBuf>,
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
        for (key, path) in settings.folders.all() {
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
