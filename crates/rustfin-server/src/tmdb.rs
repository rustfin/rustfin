//! Films' names, descriptions and pictures from TMDb, and the key the owner has for it.

use std::{path::PathBuf, sync::Mutex};

use anyhow::{Context, Result};
use axum::{Json, extract::State, http::StatusCode};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{Change, wrong_input},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    backup::remove_file,
    https, jobs,
    logging::Secret,
    sessions::{Admin, ConfirmedAdmin},
    settings::Settings,
};

/// The job, for `jobs::want`.
pub const JOB: &str = "get film information";
const KEY: &str = "tmdb-key";
const LONGEST_KEY: usize = 512;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(show))
        .routes(routes!(set_key, remove_key))
}

/// What keeps the server from getting film information.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TmdbProblemCode)]
pub enum Problem {
    KeyRefused,
    #[expect(dead_code, reason = "for the part that asks TMDb")]
    NoAnswer,
}

impl Problem {
    /// Says what to do. It goes in the log too, so never the key.
    pub fn message(self) -> &'static str {
        match self {
            Self::KeyRefused => {
                "TMDb doesn't take this key. Copy it again from the page \"API\" in your settings at TMDb. Both kinds there work."
            }
            Self::NoAnswer => {
                "TMDb doesn't answer. The server tries again by itself. Check that it can reach api.themoviedb.org."
            }
        }
    }
}

pub struct Tmdb {
    secrets: PathBuf,
    /// What the job ran into. Not known after a start until it runs.
    problem: Mutex<Option<Problem>>,
}

impl Tmdb {
    pub fn new(settings: &Settings) -> Self {
        Self {
            secrets: https::secrets(&settings.folders.config),
            problem: Mutex::default(),
        }
    }

    /// Also if the server can't tell: then the job says why.
    pub fn has_key(&self) -> bool {
        self.secrets.join(KEY).try_exists().unwrap_or(true)
    }

    pub fn problem(&self) -> Option<Problem> {
        *self.problem.lock().expect("no panic while locked")
    }

    pub fn set_problem(&self, problem: Option<Problem>) {
        *self.problem.lock().expect("no panic while locked") = problem;
    }
}

/// Whether TMDb takes this key.
// The part that asks TMDb does that here. Until then this looks at the form alone.
#[expect(clippy::disallowed_methods, reason = "only looks at its form")]
pub async fn check_key(_app: &App, key: &Secret) -> Result<(), Problem> {
    let key = key.expose_secret();
    let is_short = key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit());
    let is_long = key.starts_with("eyJ") && key.split('.').count() == 3;
    if is_short || is_long {
        Ok(())
    } else {
        Err(Problem::KeyRefused)
    }
}

/// Gets what is missing or old. The job.
// The part that asks TMDb takes the place of what is in here.
pub async fn get_information(_app: App) -> Result<()> {
    Ok(())
}

/// Whether films get their information from TMDb.
#[derive(Serialize, ToSchema)]
#[schema(as = Tmdb)]
struct TmdbState {
    has_key: bool,
    /// Why there is none right now. Also none until the server has asked, after a start.
    problem: Option<TmdbProblem>,
}

#[derive(Serialize, ToSchema)]
struct TmdbProblem {
    code: Problem,
    /// What to do about it, in English.
    message: &'static str,
}

/// Whether there is a key for TMDb, and whether it works. The key itself is in no answer. For admins.
#[utoipa::path(
    get,
    path = "/tmdb",
    operation_id = "getTmdb",
    responses((status = 200, description = "How it is", body = TmdbState), GuardErrors, CommonErrors)
)]
async fn show(_by: Admin, State(app): State<App>) -> Json<TmdbState> {
    let problem = app.tmdb.problem().map(|code| TmdbProblem {
        code,
        message: code.message(),
    });
    Json(TmdbState {
        has_key: app.tmdb.has_key(),
        problem,
    })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewTmdbKey {
    /// From the page "API" in the settings at TMDb. The short key and the long token both work.
    #[schema(value_type = String, format = Password, min_length = 1, max_length = 512)]
    key: Secret,
}

/// Save the key for TMDb, if TMDb takes it. For admins, after their own password.
///
/// The server then gets information for films that have none. The key is in no answer, no log and no backup.
#[utoipa::path(
    put,
    path = "/tmdb/key",
    operation_id = "setTmdbKey",
    request_body = NewTmdbKey,
    responses(
        (status = 204, description = "Saved"),
        (status = 409, description = "TMDb refuses the key, or doesn't answer. An old key stays", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn set_key(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(sent): Input<NewTmdbKey>,
) -> Result<StatusCode, Failure> {
    let key = clean_key(&sent.key).ok_or_else(|| {
        wrong_input("This is no key: it has up to 512 letters, digits and signs, without spaces.")
    })?;
    let checked = check_key(&app, &key).await;
    checked.map_err(|problem| Failure::from(ErrorCode::Conflict).message(problem.message()))?;
    let mut change = Change::start(&app, &by).await?;
    jobs::want(&mut **change, JOB).await?;
    save_key(&app.tmdb, &key).map_err(cant_change)?;
    change.save(What::TmdbKeySet, ("", "")).await?;
    app.tmdb.set_problem(None);
    app.jobs.start_wanted(JOB);
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the key for TMDb from this server. For admins, after their own password.
///
/// What films have already stays.
#[utoipa::path(
    delete,
    path = "/tmdb/key",
    operation_id = "removeTmdbKey",
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "There is none", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_key(by: ConfirmedAdmin, State(app): State<App>) -> Result<StatusCode, Failure> {
    let change = Change::start(&app, &by).await?;
    if !app.tmdb.has_key() {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no key."));
    }
    let removed = remove_file(&app.tmdb.secrets.join(KEY)).context("can't remove it");
    removed.map_err(cant_change)?;
    change.save(What::TmdbKeyRemoved, ("", "")).await?;
    app.tmdb.set_problem(None);
    Ok(StatusCode::NO_CONTENT)
}

#[expect(clippy::disallowed_methods, reason = "it has to be saved for TMDb")]
fn save_key(tmdb: &Tmdb, key: &Secret) -> Result<()> {
    https::save(&tmdb.secrets, KEY, key.expose_secret())
}

/// A key as people paste it. None: it can't be one.
#[expect(clippy::disallowed_methods, reason = "only looks at its form")]
fn clean_key(typed: &Secret) -> Option<Secret> {
    let key = typed.expose_secret().trim();
    let is_key =
        (1..=LONGEST_KEY).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic());
    is_key.then(|| key.into())
}

fn cant_change(error: anyhow::Error) -> Failure {
    tracing::error!(error = format!("{error:#}"), "can't change the TMDb key");
    ErrorCode::InternalServerError.into()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::testing::TestServer;

    #[tokio::test]
    async fn a_key_is_saved_apart_and_only_when_it_is_right() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let state = async || server.ask(&admin, "GET /v1/tmdb", Value::Null).await.body;
        let none = json!({"has_key": false, "problem": null});
        assert_eq!(state().await, none);
        let file = server.config().join("secrets/tmdb-key");
        for (key, status) in [
            ("two words", 422),
            ("", 422),
            ("MARKED", 409),
            (" 0123456789abcdef0123456789abcdef\n", 204),
        ] {
            let sent = json!({"key": key});
            let answer = server.ask(&admin, "PUT /v1/tmdb/key", sent).await;
            assert_eq!(answer.status, status, "{key}: {}", answer.body);
            assert!(!answer.body.to_string().contains("MARKED"));
            assert_eq!(file.exists(), status == 204);
        }
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(saved, "0123456789abcdef0123456789abcdef");
        assert_eq!(state().await, json!({"has_key": true, "problem": null}));
        for status in [204, 404] {
            let removed = server.ask(&admin, "DELETE /v1/tmdb/key", Value::Null);
            assert_eq!(removed.await.status, status);
        }
        assert_eq!(state().await, none);
    }
}
