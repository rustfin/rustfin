//! Settings: a TOML file, overridden by `RUSTFIN_` environment variables.

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    net::{IpAddr, Ipv6Addr},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use config::{Config, Environment, File, FileFormat, Value, ValueKind};
use serde::Deserialize;

/// Every setting. The parser refuses an unknown one too, but can't say which file it is in.
const KEYS: [&str; 9] = [
    "ffmpeg_path",
    "folders.backups",
    "folders.cache",
    "folders.config",
    "folders.transcode",
    "http.address",
    "http.port",
    "log.format",
    "log.level",
];

type Env = HashMap<String, String>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub http: Http,
    pub folders: Folders,
    #[serde(default)]
    pub log: Log,
    #[allow(dead_code, reason = "nothing converts video yet")]
    pub ffmpeg_path: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Http {
    /// `::` means every address, IPv4 too.
    pub address: IpAddr,
    pub port: u16,
}

impl Default for Http {
    fn default() -> Self {
        Self {
            address: Ipv6Addr::UNSPECIFIED.into(),
            port: 8420,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folders {
    pub config: PathBuf,
    pub cache: PathBuf,
    pub transcode: PathBuf,
    backups: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    pub format: LogFormat,
    pub level: LogLevel,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

/// Rustfin's own level. Other crates stay at `warn`: below it, some write addresses and headers.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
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

        let config_folder = xdg(&env, "XDG_CONFIG_HOME", ".config");
        let cache_folder = xdg(&env, "XDG_CACHE_HOME", ".cache");
        let default_file = env
            .get("RUSTFIN_FOLDERS__CONFIG")
            .map_or(config_folder.clone(), PathBuf::from)
            .join("rustfin.toml");

        let mut builder = Config::builder();
        for (key, path) in [
            ("folders.config", config_folder),
            ("folders.transcode", cache_folder.join("transcode")),
            ("folders.cache", cache_folder),
        ] {
            builder = builder.set_default(key, path.to_string_lossy().into_owned())?;
        }
        // A file named on purpose must be there; the default one is optional.
        if file.is_some() || default_file.is_absolute() {
            builder = builder.add_source(
                File::from(file.unwrap_or(&default_file))
                    .format(FileFormat::Toml)
                    .required(file.is_some()),
            );
        }
        let config = builder
            .add_source(
                Environment::with_prefix("RUSTFIN")
                    .prefix_separator("_")
                    .separator("__")
                    .source(Some(env)),
            )
            .build()
            .context("can't read the settings")?;
        refuse_unknown(&config.cache, "")?;
        let settings: Self = config.try_deserialize().context("can't use the settings")?;

        for (key, path) in settings.folders.all() {
            ensure!(
                path.is_absolute(),
                "{key} must be a full path starting with /, but it is {path:?}"
            );
        }
        Ok(settings)
    }
}

impl Folders {
    fn backups(&self) -> PathBuf {
        self.backups
            .clone()
            .unwrap_or_else(|| self.config.join("backups"))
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
        for (key, path) in self.all() {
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

fn refuse_unknown(value: &Value, key: &str) -> Result<()> {
    if let ValueKind::Table(table) = &value.kind {
        for (name, value) in table {
            let key = if key.is_empty() {
                name.clone()
            } else {
                format!("{key}.{name}")
            };
            refuse_unknown(value, &key)?;
        }
    } else if !KEYS.contains(&key) {
        bail!(
            "unknown setting {key} in {}",
            value.origin().unwrap_or("the settings")
        );
    }
    Ok(())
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
