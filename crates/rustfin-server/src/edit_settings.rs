//! The settings for admins: what each is, changing one in the settings file, and starting again.

use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{self, ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::{Context, ensure};
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::SqlitePool;
use toml_edit::{Array, DocumentMut, Item};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::Change,
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    backup::{MovingSettings, note, refused},
    sessions::{Admin, ConfirmedAdmin},
    settings::{KEYS, MOVING, Origin, Settings, Source},
};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(change))
        .routes(routes!(restart))
}

/// Why a setting can't be changed here.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum Locked {
    /// A variable on the server's machine sets it.
    Variable,
    /// It can only be changed on the server's machine, in the settings file or with a variable.
    OnlyOnMachine,
}

#[derive(Serialize, ToSchema)]
pub struct Setting {
    /// As the settings file has it, such as `log.level`.
    name: &'static str,
    /// `null`: none.
    value: Value,
    default: Value,
    from: Origin,
    /// None: it can be changed here.
    locked: Option<Locked>,
    /// The server still runs with an older value. This one counts from the next start.
    after_restart: bool,
}

/// The settings the server started with, and where to read them again.
pub struct Running {
    source: Source,
    at_start: Value,
}

impl Running {
    pub fn new(settings: &Settings) -> Self {
        Self {
            source: settings.source.clone(),
            at_start: values(settings),
        }
    }

    /// Reads them again: people also change the file by hand.
    fn list(&self) -> Result<Vec<Setting>, Failure> {
        let read = || {
            let (now, origins) = self.source.read(None)?;
            Ok((values(&now), values(&self.source.defaults(&now)?), origins))
        };
        let (now, defaults, origins) = read().map_err(mistake)?;
        let setting = |(name, takes): (&'static str, Option<&str>)| {
            let from = origins.get(name).copied().unwrap_or(Origin::Default);
            Setting {
                name,
                value: get(&now, name),
                default: get(&defaults, name),
                from,
                locked: match (takes, from) {
                    (None, _) => Some(Locked::OnlyOnMachine),
                    (_, Origin::Variable) => Some(Locked::Variable),
                    _ => None,
                },
                after_restart: get(&now, name) != get(&self.at_start, name),
            }
        };
        Ok(KEYS.into_iter().map(setting).collect())
    }

    /// Whether a variable sets it, so that a change of the file would count for nothing.
    pub fn is_from_variable(&self, name: &str) -> anyhow::Result<bool> {
        let (_, origins) = self.source.read(None)?;
        Ok(origins.get(name) == Some(&Origin::Variable))
    }

    pub fn change(&self, name: &str, value: &Value) -> Result<Setting, Failure> {
        let refuse = |error: ErrorCode, message| Failure::from(error).message(message);
        let setting = self.find(name)?;
        match setting.locked {
            Some(Locked::OnlyOnMachine) => {
                return Err(refuse(
                    ErrorCode::Conflict,
                    "This can only be changed on the server's machine, in the settings file or with a variable.",
                ));
            }
            Some(Locked::Variable) => {
                return Err(refuse(
                    ErrorCode::Conflict,
                    "A variable on the server's machine sets this, and it wins over the settings file. Change it there.",
                ));
            }
            None => {}
        }
        let takes = KEYS.iter().find(|(key, _)| *key == name);
        let takes = takes.and_then(|(_, takes)| *takes).unwrap_or_default();

        let file = &self.source.file;
        let text = match fs::read_to_string(file) {
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            text => text.map_err(|error| mistake(error.into()))?,
        };
        let text = edit(&text, name, value);
        let text = text.filter(|text| self.source.read(Some(text)).is_ok());
        let text = text.ok_or_else(|| refuse(ErrorCode::UnprocessableEntity, takes))?;
        replace(file, &text).map_err(|error| {
            tracing::warn!(%error, "can't write the settings file");
            refuse(
                ErrorCode::Conflict,
                "The server can't write its settings file. Change this on the server's machine, or let the server's user write to the file and its folder.",
            )
        })?;
        self.find(name)
    }

    /// For a command: also notes it in the activity record.
    pub async fn change_by_command(
        &self,
        db: &SqlitePool,
        name: &str,
        value: &Value,
    ) -> anyhow::Result<()> {
        self.change(name, value).map_err(|failure| {
            anyhow::anyhow!(failure.message.unwrap_or("can't write the settings file"))
        })?;
        Ok(note(db, What::SettingChanged, name).await?)
    }

    fn find(&self, name: &str) -> Result<Setting, Failure> {
        let found = self
            .list()?
            .into_iter()
            .find(|setting| setting.name == name);
        found.ok_or_else(|| Failure::from(ErrorCode::NotFound).message("There is no such setting."))
    }
}

/// The settings that go in a backup, as they are now. `null`: not set.
pub fn moving(source: &Source) -> anyhow::Result<MovingSettings> {
    let (now, origins) = source.read(None).map_err(|_| refused(MISTAKE))?;
    let now = values(&now);
    let value = |name: &str| match origins.get(name) {
        None | Some(Origin::Default) => Value::Null,
        _ => get(&now, name),
    };
    let named = MOVING.map(|name| (name.to_owned(), value(name)));
    Ok(named.into_iter().collect())
}

/// The text of the settings file with those from a backup in it, if a start would take it.
pub fn with_taken(source: &Source, taken: &MovingSettings) -> anyhow::Result<String> {
    let mut text = match fs::read_to_string(&source.file) {
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        text => text?,
    };
    source.read(Some(&text)).map_err(|_| refused(MISTAKE))?;
    for (name, value) in taken {
        // The names are ours, or anyone could change the port or run a program this way.
        let is_ours = MOVING.contains(&&**name);
        let edited = edit(&text, name, value).filter(|_| is_ours);
        text = edited.context("a setting in the backup can't be used")?;
    }
    let is_usable = source.read(Some(&text)).is_ok();
    ensure!(is_usable, "a setting in the backup can't be used");
    Ok(text)
}

fn get(values: &Value, name: &str) -> Value {
    let value = values.pointer(&format!("/{}", name.replace('.', "/")));
    value.cloned().unwrap_or_default()
}

fn values(settings: &Settings) -> Value {
    serde_json::to_value(settings).expect("settings can be written as JSON")
}

const MISTAKE: &str = "The settings file can't be read, or has a mistake in it. Run `rustfin health` on the server's machine to see what is wrong.";

/// The settings file can't be used as it is. What is wrong is not in the answer and not in the log:
/// it repeats what is in the file, and that can be a secret in the wrong place.
fn mistake(_: anyhow::Error) -> Failure {
    Failure::from(ErrorCode::Conflict).message(MISTAKE)
}

/// The file's text with one setting changed, and all else as it was. `null` takes it out, with the
/// comment right above it. None: no setting takes such a value.
fn edit(text: &str, name: &str, value: &Value) -> Option<String> {
    let mut file: DocumentMut = text.parse().ok()?;
    // Each setting that can be changed here is in a table.
    let (table, key) = name.split_once('.')?;
    if value.is_null() {
        if let Some(table) = file.get_mut(table).and_then(Item::as_table_like_mut) {
            table.remove(key);
        }
        return Some(file.to_string());
    }
    let mut value: toml_edit::Value = match value {
        Value::String(text) => text.into(),
        Value::Bool(is_on) => (*is_on).into(),
        Value::Array(items) => {
            let items: Option<Array> = items.iter().map(Value::as_str).collect();
            items?.into()
        }
        _ => return None,
    };
    let table = file.entry(table).or_insert(toml_edit::table());
    let table = table.as_table_like_mut()?;
    match table.get_mut(key) {
        Some(old) => {
            // The comment behind it, on the same line.
            if let Some(old) = old.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *old = value.into();
        }
        None => {
            table.insert(key, value.into());
        }
    }
    Some(file.to_string())
}

/// Puts `text` in the place of `file`, so that a crash leaves either the old or the new one.
pub fn replace(file: &Path, text: &str) -> io::Result<()> {
    let is_missing = |error: &io::Error| error.kind() == ErrorKind::NotFound;
    let file = match file.canonicalize() {
        Err(error) if is_missing(&error) => file.to_owned(),
        // Where a link leads, or the new file would take the place of the link.
        found => found?,
    };
    // Opened, because a new file could also take the place of one that is read-only on purpose.
    let rights = match OpenOptions::new().write(true).open(&file) {
        Err(error) if is_missing(&error) => Permissions::from_mode(0o600),
        old => old?.metadata()?.permissions(),
    };
    let folder = file.parent().unwrap_or(Path::new("/"));
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let new = folder.join(format!(".{name}.new"));
    let write = || {
        let mut to = File::create(&new)?;
        to.set_permissions(rights)?;
        to.write_all(text.as_bytes())?;
        to.sync_all()?;
        fs::rename(&new, &file)?;
        // Without this, a power cut can still bring the old file back.
        File::open(folder)?.sync_all()
    };
    write().inspect_err(|_| {
        // The first problem is the one to tell. This file is written anew next time.
        let _ = fs::remove_file(&new);
    })
}

/// The server's settings. For admins.
#[utoipa::path(
    get,
    path = "/settings",
    operation_id = "listSettings",
    responses(
        (status = 200, description = "Every setting, by name", body = Vec<Setting>),
        (status = 409, description = "The settings file has a mistake in it", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn list(_by: Admin, State(app): State<App>) -> Result<Json<Vec<Setting>>, Failure> {
    app.settings.list().map(Json)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SettingChange {
    /// A text, a list of texts, or true or false. `null` takes the setting out of the file, so its default counts.
    value: Value,
}

/// Change a setting, in the settings file. For admins, after their own password.
///
/// `after_restart` in the answer says whether it counts now or from the next start.
#[utoipa::path(
    patch,
    path = "/settings/{name}",
    operation_id = "changeSetting",
    params(("name" = String, Path)),
    request_body = SettingChange,
    responses(
        (status = 200, description = "The setting as it is now", body = Setting),
        (status = 404, description = "No such setting", body = ApiError),
        (status = 409, description = "It can only be changed on the server's machine, or the settings file can't be written or has a mistake in it", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn change(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(name): Id,
    Input(new): Input<SettingChange>,
) -> Result<Json<Setting>, Failure> {
    // The database lets one change in at a time, so two can't write the file at once either.
    let change = Change::start(&app, &by).await?;
    // Not on another thread: it is short, and a visitor who leaves can't stop it halfway.
    let setting = app.settings.change(&name, &new.value)?;
    change
        .save(What::SettingChanged, ("", setting.name))
        .await?;
    Ok(Json(setting))
}

/// Restart the server, so that changed settings count. For admins, after their own password.
///
/// It stops the way it always does, so films stop too, and is back after a few seconds. If a backup is
/// being made, it finishes that first, and answers nobody meanwhile.
#[utoipa::path(
    post,
    path = "/restart",
    operation_id = "restart",
    responses(
        (status = 204, description = "It restarts"),
        (status = 409, description = "The settings file has a mistake in it, so it would not start again", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn restart(by: ConfirmedAdmin, State(app): State<App>) -> Result<StatusCode, Failure> {
    app.settings.source.read(None).map_err(mistake)?;
    let change = Change::start(&app, &by).await?;
    change.save(What::ServerRestarted, ("", "")).await?;
    app.restart.send_replace(true);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use serde_json::json;

    use super::*;
    use crate::testing::{Answer, TestServer};

    async fn set(server: &TestServer, token: &str, name: &str, value: Value) -> Answer {
        let what = format!("PATCH /v1/settings/{name}");
        server.ask(token, &what, json!({ "value": value })).await
    }

    fn file(server: &TestServer) -> &Path {
        &server.app.settings.source.file
    }

    #[test]
    fn an_edit_leaves_all_else_as_it_was() {
        let text = "\
# My server
[log] # for me
# more while I look for something
level   =   'debug' # until Friday
format = \"json\"

[http]
port = 8420
# the proxy
trusted_proxies = [
    \"192.0.2.1\",
]
";
        let level = text.replace("'debug'", "\"warn\"");
        assert_eq!(edit(text, "log.level", &json!("warn")).unwrap(), level);
        let proxies = text.replace(
            "[\n    \"192.0.2.1\",\n]",
            "[\"192.0.2.0/24\", \"192.0.2.9\"]",
        );
        let new = json!(["192.0.2.0/24", "192.0.2.9"]);
        assert_eq!(edit(text, "http.trusted_proxies", &new).unwrap(), proxies);
        let added = format!("{text}home_networks = [\"192.0.2.0/24\"]\n");
        let new = json!(["192.0.2.0/24"]);
        assert_eq!(edit(text, "http.home_networks", &new).unwrap(), added);
        let gone = text.replace("format = \"json\"\n", "");
        assert_eq!(edit(text, "log.format", &Value::Null).unwrap(), gone);
        assert_eq!(
            edit(text, "http.home_networks", &Value::Null).unwrap(),
            text
        );

        for other_form in ["log = { level = 'info' }\n", "log.level = 'info'\n"] {
            let expected = other_form.replace("'info'", "\"warn\"");
            assert_eq!(
                edit(other_form, "log.level", &json!("warn")).unwrap(),
                expected
            );
        }
        assert_eq!(
            edit("", "log.level", &json!("warn")).unwrap(),
            "[log]\nlevel = \"warn\"\n"
        );
        assert_eq!(edit("", "log.level", &Value::Null).unwrap(), "");
    }

    #[tokio::test]
    async fn admins_change_settings_that_count_after_a_restart() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let get = async |name: &str| {
            let answer = server.ask(&admin, "GET /v1/settings", Value::Null).await;
            let all = answer.body.as_array().unwrap().clone();
            assert_eq!(all.len(), KEYS.len());
            all.into_iter()
                .find(|setting| setting["name"] == name)
                .unwrap()
        };
        let level = |value: &str, from: &str, later: bool| {
            json!({"name": "log.level", "value": value, "default": "info", "from": from,
                "locked": null, "after_restart": later})
        };
        assert_eq!(get("log.level").await, level("info", "default", false));
        // The variable that the test server has.
        let folder = get("folders.config").await;
        assert_eq!(folder["from"], "variable");
        assert_ne!(folder["value"], folder["default"]);
        assert_eq!(
            (
                &get("http.port").await["value"],
                &get("ffmpeg_path").await["value"]
            ),
            (&json!(8420), &Value::Null)
        );
        let backups = get("folders.backups").await;
        assert_eq!(backups["value"], backups["default"]);

        assert!(!file(&server).exists());
        let answer = set(&server, &admin, "log.level", json!("debug")).await;
        assert_eq!(
            (answer.status, &answer.body),
            (200, &level("debug", "file", true))
        );
        assert_eq!(
            fs::read_to_string(file(&server)).unwrap(),
            "[log]\nlevel = \"debug\"\n"
        );
        let rights = fs::metadata(file(&server)).unwrap().permissions();
        assert_eq!(rights.mode() & 0o777, 0o600);
        let answer = set(&server, &admin, "log.level", Value::Null).await;
        assert_eq!(answer.body, level("info", "default", false));

        let answer = set(&server, &admin, "updates.check", json!(false)).await;
        let expected = json!({"name": "updates.check", "value": false, "default": true, "from": "file",
            "locked": null, "after_restart": true});
        assert_eq!((answer.status, answer.body), (200, expected));
        let text = fs::read_to_string(file(&server)).unwrap();
        assert!(text.ends_with("[updates]\ncheck = false\n"), "{text}");

        let activity = server.ask(&admin, "GET /v1/activity", Value::Null).await;
        let last = &activity.body["activity"][0];
        assert_eq!(
            (&last["what"], &last["subject_name"]),
            (&json!("setting_changed"), &json!("updates.check"))
        );
    }

    #[tokio::test]
    async fn what_a_start_would_refuse_is_refused_here_too() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let refused = async |name: &str, value: Value| {
            let answer = set(&server, &admin, name, value.clone()).await;
            let message = answer.body["message"].as_str().unwrap().to_owned();
            assert!(!file(&server).exists(), "{name} = {value} was written");
            (answer.status, message)
        };
        for (name, value) in [
            ("log.level", json!("loud")),
            ("log.level", json!(5)),
            ("log.level", json!({"a": 1})),
            ("log.level", json!(true)),
            ("updates.check", json!("sometimes")),
            ("updates.check", json!(["true"])),
            ("http.public_address", json!("http://tv.example.com")),
            ("http.allowed_websites", json!(["*"])),
            ("http.trusted_proxies", json!(["192.0.2.1", 5])),
            ("http.home_networks", json!(["192.168.1.0/33"])),
            ("films.country", json!("Germany")),
        ] {
            let (status, message) = refused(name, value).await;
            assert_eq!(
                (status, message.starts_with("This takes")),
                (422, true),
                "{name}"
            );
        }
        let only_there = KEYS.iter().filter(|(_, takes)| takes.is_none());
        let only_there: Vec<_> = only_there.map(|(name, _)| *name).collect();
        let expected = [
            "ffmpeg_path",
            "folders.backups",
            "folders.cache",
            "folders.config",
            "folders.transcode",
            "http.address",
            "http.port",
            "https.certificate",
            "https.key",
            "https.port",
        ];
        assert_eq!(only_there, expected);
        for (name, takes) in KEYS {
            if takes.is_none() {
                let (status, message) = refused(name, json!("/bin/sh")).await;
                assert_eq!(status, 409, "{name}");
                assert!(
                    message.contains("only be changed on the server's machine"),
                    "{message}"
                );
            }
        }
        assert_eq!(refused("log.nothing", json!("x")).await.0, 404);
    }

    #[tokio::test]
    async fn a_variable_wins_so_its_setting_is_locked() {
        let folder = tempfile::tempdir().unwrap();
        let env = [
            ("RUSTFIN_FOLDERS__CONFIG", folder.path().to_str().unwrap()),
            ("HOME", "/h"),
            ("RUSTFIN_LOG__LEVEL", "warn"),
        ];
        let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let running = Running::new(&Settings::load(None, env.into()).unwrap());
        let level = running.find("log.level").ok().unwrap();
        assert_eq!(
            (level.value, level.locked),
            (json!("warn"), Some(Locked::Variable))
        );
        let refused = running.change("log.level", &json!("info")).err().unwrap();
        assert!(refused.message.unwrap().contains("variable"));
        assert!(running.change("log.format", &json!("json")).is_ok());
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_used_or_written_gets_a_clear_answer_and_stays() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let file = file(&server);
        let refused = async |word: &str| {
            let before = fs::read_to_string(file).unwrap();
            let answer = set(&server, &admin, "log.level", json!("debug")).await;
            let message = answer.body["message"].as_str().unwrap();
            assert_eq!(answer.status, 409);
            assert!(message.contains(word), "{message}");
            assert_eq!(fs::read_to_string(file).unwrap(), before);
        };
        fs::write(file, "[http]\npublic_address = 'MARKED'\n").unwrap();
        refused("mistake").await;
        let answer = server.ask(&admin, "GET /v1/settings", Value::Null).await;
        assert_eq!(answer.status, 409);
        assert!(!answer.body.to_string().contains("MARKED"));
        let answer = server.ask(&admin, "POST /v1/restart", Value::Null).await;
        assert_eq!(answer.status, 409);
        assert!(!*server.app.restart.borrow(), "it would not come back");

        // As a user who may write anything, nothing here is read-only.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        fs::write(file, "[log]\nlevel = 'info'\n").unwrap();
        let folder = file.parent().unwrap();
        let rights = |path: &Path, mode| {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        };
        rights(file, 0o444);
        refused("can't write").await;
        rights(file, 0o644);
        rights(folder, 0o500);
        refused("can't write").await;
        rights(folder, 0o700);

        // Through a link, and with the rights it had.
        let real = folder.join("real.toml");
        fs::rename(file, &real).unwrap();
        symlink(&real, file).unwrap();
        assert_eq!(
            set(&server, &admin, "log.level", json!("debug"))
                .await
                .status,
            200
        );
        assert!(file.is_symlink());
        assert_eq!(
            fs::read_to_string(&real).unwrap(),
            "[log]\nlevel = \"debug\"\n"
        );
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert!(!folder.join(".rustfin.toml.new").exists());
    }
}
