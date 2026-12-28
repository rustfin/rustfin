//! The app connection, `/v1`: its routes, the form of its errors, and the description of both.

use std::{
    collections::BTreeMap,
    path::Path as FilePath,
    sync::{Arc, LazyLock},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Path, Request, rejection::JsonRejection},
    http::{
        HeaderValue, StatusCode,
        header::{CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE},
        request::Parts,
    },
    middleware,
    response::{IntoResponse, Response},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use sqlx::SqlitePool;
use tokio::sync::{RwLock, watch};
use utoipa::{
    IntoResponses, Modify, OpenApi, ToSchema,
    openapi::{
        Content, Ref, RefOr, ResponseBuilder,
        security::{HttpAuthScheme, HttpBuilder, SecurityScheme},
    },
};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    abilities, account_settings, accounts, activity, api_keys, backup,
    clock::Clock,
    convert::Conversions,
    db,
    edit_settings::{self, Running},
    ffmpeg::Ffmpeg,
    households,
    https::{self, Https},
    jobs::{self, JobList},
    libraries, links,
    live::{self, Live},
    logs,
    outside::{self, Outside},
    outside_check,
    passwords::Passwords,
    playback, progress,
    record::Keeper,
    restore::{self, Restores},
    review,
    scan::Looking,
    self_check::{self, SelfCheck},
    series, sessions,
    settings::Settings,
    setup::{self, Setup},
    sign_in, subtitles, titles,
    tmdb::{self, Tmdb},
    tries::{Tries, WrongSecrets},
    updates,
    visitor::{Place, Visitor, Visitors},
};

/// What the routes share.
#[derive(Clone)]
pub struct App {
    pub db: SqlitePool,
    /// Locked for reading while a backup is made, so that a stop can wait for it.
    pub backups: Arc<RwLock<()>>,
    pub clock: Clock,
    pub conversions: Arc<Conversions>,
    pub ffmpeg: Arc<Ffmpeg>,
    pub https: Arc<Https>,
    pub jobs: JobList,
    pub live: Live,
    pub looking: Looking,
    pub looks_for_updates: bool,
    pub log_folder: Arc<FilePath>,
    pub outside: Arc<Outside>,
    pub passwords: Passwords,
    /// What `public_address` said at the start.
    pub public_address: Option<Arc<str>>,
    pub record: Arc<Keeper>,
    pub restores: Arc<Restores>,
    /// True once an admin wants the server to stop and start again.
    pub restart: watch::Sender<bool>,
    pub self_check: Arc<SelfCheck>,
    pub settings: Arc<Running>,
    pub setup: Arc<Setup>,
    pub subtitles: Arc<subtitles::Runs>,
    pub tmdb: Arc<Tmdb>,
    pub tries: Arc<Tries>,
    pub visitors: Arc<Visitors>,
    pub wrong_links: Arc<WrongSecrets>,
}

impl App {
    pub fn new(settings: &Settings, db: SqlitePool, ffmpeg: Arc<Ffmpeg>) -> Self {
        let http = &settings.http;
        let record = Arc::new(Keeper::new(&settings.folders));
        let outside = Outside::new(settings);
        let public_address = public_address(settings);
        // Not that address: a visitor on the plain port who asks for our name must not count as HTTPS.
        let visitors = Visitors::new(http, outside::names(&settings.https));
        Self {
            db,
            backups: Arc::default(),
            clock: Clock::default(),
            conversions: Arc::new(Conversions::new(settings)),
            ffmpeg,
            https: Arc::new(Https::new(settings)),
            jobs: JobList::default(),
            live: Live::new(),
            looking: Looking::default(),
            looks_for_updates: settings.updates.check,
            log_folder: settings.folders.logs().into(),
            outside: Arc::new(outside),
            passwords: Passwords::new(),
            public_address: public_address.map(Into::into),
            restores: Arc::new(Restores::new(settings, record.clone())),
            record,
            restart: watch::Sender::new(false),
            self_check: Arc::new(SelfCheck::new(settings)),
            settings: Arc::new(Running::new(settings)),
            setup: Arc::new(Setup::new(&settings.folders.config)),
            subtitles: Arc::default(),
            tmdb: Arc::new(Tmdb::new(settings)),
            tries: Arc::default(),
            visitors: Arc::new(visitors),
            wrong_links: Arc::default(),
        }
    }
}

/// Where people open the server from outside: `http.public_address`, or else its own name while outside
/// access isn't off.
pub fn public_address(settings: &Settings) -> Option<String> {
    let own = || outside::address(&settings.https);
    settings.http.public_address.clone().or_else(own)
}

#[derive(OpenApi)]
#[openapi(
    // The version of the connection, not of the program: that one would change the file every release.
    info(
        title = "Rustfin",
        description = "The app connection of a Rustfin server.",
        version = "1",
        license(name = "MIT", identifier = "MIT")
    ),
    components(schemas(ApiError)),
    modifiers(&SignInWithToken),
    // For every route that doesn't say otherwise.
    security(("token" = []))
)]
struct Description;

struct SignInWithToken;

impl Modify for SignInWithToken {
    fn modify(&self, description: &mut utoipa::openapi::OpenApi) {
        let token = HttpBuilder::new()
            .scheme(HttpAuthScheme::Bearer)
            .description(Some(
                "A token from `createToken`, or an API key from `addApiKey`, which only a few calls take. Rustfin's own web app signs in with a cookie instead.\n\nOn a device that is signed in with a household, send the header `Rustfin-Switch-Number` with every call but `getMe` and `signOut`: the `switch_number` that came with the person the screen shows. Any other sign-in may send it too. A call with another number than the current one is refused with `profile_changed`, and so is a household's call without one.\n\nSend the header `Rustfin-Background: 1` with a call the app makes by itself. It doesn't count as use, so a profile nobody uses still closes. Live updates never count, except as the last use of an API key.",
            ))
            .build();
        let components = description.components.get_or_insert_default();
        components.add_security_scheme("token", SecurityScheme::Http(token));
    }
}

/// Every route, with paths as seen from inside `/v1`. Naming one here also describes it.
fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(server))
        .routes(routes!(description))
        .merge(live::routes())
        .merge(setup::routes())
        .merge(sign_in::routes())
        .merge(sessions::routes())
        .merge(accounts::routes())
        .merge(households::routes())
        .merge(libraries::routes())
        .merge(titles::routes())
        .merge(series::routes())
        .merge(tmdb::routes())
        .merge(links::routes())
        .merge(api_keys::routes())
        .merge(account_settings::routes())
        .merge(playback::routes())
        .merge(progress::routes())
        .merge(abilities::routes())
        .merge(activity::routes())
        .merge(jobs::routes())
        .merge(logs::routes())
        .merge(edit_settings::routes())
        .merge(https::routes())
        .merge(outside::routes())
        .merge(outside_check::routes())
        .merge(self_check::routes())
        .merge(updates::routes())
        .merge(backup::routes())
        .merge(restore::routes())
        .merge(review::routes())
}

pub fn router(app: App) -> Router {
    // Its own, so the layers put around `/v1` reach unknown addresses in it too.
    Router::from(routes())
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(sessions::only_from_our_pages(app.public_address.as_deref()))
        .layer(middleware::map_request(sessions::a_token_hides_the_cookie))
        .with_state(app)
}

/// The description in the form of `api/openapi.json`.
pub fn openapi() -> &'static str {
    static TEXT: LazyLock<String> = LazyLock::new(|| {
        let whole = OpenApiRouter::with_openapi(Description::openapi()).nest("/v1", routes());
        let json = whole.into_openapi().to_pretty_json();
        json.expect("a description is always valid JSON") + "\n"
    });
    &TEXT
}

/// What kind of error it is. Apps decide by this, never by the message.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    /// Not signed in, or not any more. Also a wrong name or password.
    Unauthorized,
    Forbidden,
    /// The account is switched off. The message says why.
    AccountOff,
    /// Let the person type their password for `confirmPassword`, then try again.
    PasswordNeeded,
    /// Someone who is signed in typed their own password wrong, or the one of the profile to open.
    WrongPassword,
    /// The screen this came from may show someone who isn't watching any more, or it didn't send
    /// `Rustfin-Switch-Number`. Nothing was done: call `getMe`, and show that person's screen.
    ProfileChanged,
    /// A household's device on which nobody is picked: open a profile first.
    ProfileNeeded,
    /// This takes the PIN or password of the profile.
    SecretNeeded,
    /// Not the PIN of the profile.
    WrongPin,
    /// The profile has no PIN, or it is off after 100 wrong tries. Ask for the password.
    PinOff,
    /// Not the setup code.
    WrongCode,
    NotFound,
    MethodNotAllowed,
    Conflict,
    /// The link was used, got too old, or was cancelled or replaced.
    LinkEnded,
    /// The film's file can't be reached right now, such as when its disk is off.
    FileNotThere,
    /// The server can't read what is in the film's file.
    FileBroken,
    /// The film has to be converted, and the server has no FFmpeg that can.
    FfmpegMissing,
    /// The server converts as many films as it may at once. Nobody who is watching is stopped.
    TooManyConversions,
    /// The film has to be converted, and the disk has no room for that.
    DiskFull,
    PayloadTooLarge,
    UnsupportedMediaType,
    UnprocessableEntity,
    PasswordTooWeak,
    TooManyRequests,
    InternalServerError,
    ServiceUnavailable,
}

impl From<StatusCode> for ErrorCode {
    fn from(status: StatusCode) -> Self {
        match status {
            StatusCode::UNAUTHORIZED => Self::Unauthorized,
            StatusCode::FORBIDDEN => Self::Forbidden,
            StatusCode::NOT_FOUND => Self::NotFound,
            StatusCode::METHOD_NOT_ALLOWED => Self::MethodNotAllowed,
            StatusCode::CONFLICT => Self::Conflict,
            StatusCode::PAYLOAD_TOO_LARGE => Self::PayloadTooLarge,
            StatusCode::UNSUPPORTED_MEDIA_TYPE => Self::UnsupportedMediaType,
            StatusCode::UNPROCESSABLE_ENTITY => Self::UnprocessableEntity,
            StatusCode::TOO_MANY_REQUESTS => Self::TooManyRequests,
            StatusCode::SERVICE_UNAVAILABLE => Self::ServiceUnavailable,
            other if other.is_server_error() => Self::InternalServerError,
            _ => Self::BadRequest,
        }
    }
}

impl ErrorCode {
    fn status(self) -> StatusCode {
        match self {
            Self::BadRequest => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden
            | Self::AccountOff
            | Self::PasswordNeeded
            | Self::WrongPassword
            | Self::ProfileChanged
            | Self::ProfileNeeded
            | Self::SecretNeeded
            | Self::WrongPin
            | Self::PinOff
            | Self::WrongCode => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::Conflict
            | Self::LinkEnded
            | Self::FileNotThere
            | Self::FileBroken
            | Self::FfmpegMissing
            | Self::TooManyConversions
            | Self::DiskFull => StatusCode::CONFLICT,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::UnprocessableEntity | Self::PasswordTooWeak => StatusCode::UNPROCESSABLE_ENTITY,
            Self::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            Self::InternalServerError => StatusCode::INTERNAL_SERVER_ERROR,
            Self::ServiceUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

/// The answer to every request that fails.
#[derive(Serialize, ToSchema)]
pub struct ApiError {
    error: ErrorCode,
    /// What a person can do about it, in English.
    // Fixed text, so it can never repeat what was sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    message: Option<&'static str>,
    /// Whom the message is about, when that isn't clear from what was asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    names: Vec<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: Option<&'static str>) -> (StatusCode, Json<Self>) {
        let error = Self {
            error: status.into(),
            message,
            names: Vec::new(),
        };
        (status, Json(error))
    }
}

/// What a handler returns when it can't do what was asked. It becomes an `ApiError`.
#[derive(Clone, Debug)]
pub struct Failure {
    pub error: ErrorCode,
    pub message: Option<&'static str>,
    pub names: Vec<String>,
    retry_after: Option<Duration>,
}

impl From<ErrorCode> for Failure {
    fn from(error: ErrorCode) -> Self {
        Self {
            error,
            message: None,
            names: Vec::new(),
            retry_after: None,
        }
    }
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        if db::is_busy(&error) {
            tracing::warn!(%error, "the database is too busy");
            return Self::from(ErrorCode::ServiceUnavailable)
                .message("The server is busy right now. Try again in a moment.");
        }
        tracing::error!(%error, "the database refused");
        ErrorCode::InternalServerError.into()
    }
}

impl Failure {
    /// `message` is what a person can do about it.
    pub fn message(self, message: &'static str) -> Self {
        Self {
            message: Some(message),
            ..self
        }
    }

    pub fn names(self, names: Vec<String>) -> Self {
        Self { names, ..self }
    }

    pub fn retry_after(self, wait: Duration) -> Self {
        Self {
            retry_after: Some(wait),
            ..self
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let Self {
            error,
            message,
            names,
            retry_after,
        } = self;
        let answer = ApiError {
            error,
            message,
            names,
        };
        let mut response = (error.status(), Json(answer)).into_response();
        if let Some(wait) = retry_after {
            // Rounded up, so a try after that time is never too early.
            let seconds = wait.as_millis().div_ceil(1000) as u64;
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(seconds));
        }
        if let ErrorCode::Unauthorized = error {
            let how = HeaderValue::from_static("Bearer");
            response.headers_mut().insert(WWW_AUTHENTICATE, how);
        }
        response
    }
}

/// The ID in a route's address, or more than one thing. Text that can't be one is not found, like any other
/// wrong ID.
pub struct Id<T = String>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Id<T> {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        let id = Path::from_request_parts(parts, state).await;
        id.map(|Path(id)| Self(id))
            .map_err(|_| ErrorCode::NotFound.into())
    }
}

/// The errors any route can answer with. Name it in the `responses` of each.
pub enum CommonErrors {}

impl IntoResponses for CommonErrors {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        errors([
            (StatusCode::PAYLOAD_TOO_LARGE, "The request is too large"),
            (StatusCode::INTERNAL_SERVER_ERROR, "A fault in the server"),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Too busy, or no answer in time",
            ),
        ])
    }
}

fn errors<const N: usize>(
    list: [(StatusCode, &str); N],
) -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
    list.map(|(status, description)| {
        let content = Content::new(Some(Ref::from_schema_name("ApiError")));
        let response = ResponseBuilder::new()
            .description(description)
            .content("application/json", content);
        (status.as_str().to_owned(), response.build().into())
    })
    .into()
}

/// What the guards in `sessions.rs` can answer. A route behind one names it in its `responses`.
pub enum GuardErrors {}

impl IntoResponses for GuardErrors {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        errors([
            (StatusCode::UNAUTHORIZED, "Not signed in"),
            (StatusCode::FORBIDDEN, "Not allowed, or not right now"),
        ])
    }
}

/// The JSON a request brings. A route that takes it names `InputErrors` in its `responses`.
pub struct Input<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Input<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        // Never the problem's own text: it repeats what was sent, which can be a password.
        let (status, message) = match Json::<Box<RawValue>>::from_request(request, state).await {
            Ok(Json(sent)) => {
                // serde also takes a list for a struct, with its fields in order. Nobody means that.
                if sent.get().starts_with('{')
                    && let Ok(input) = serde_json::from_str(sent.get())
                {
                    return Ok(Self(input));
                }
                let message = "A field is missing, unknown or has the wrong kind of value.";
                (StatusCode::UNPROCESSABLE_ENTITY, Some(message))
            }
            Err(problem) => {
                let message = match problem {
                    JsonRejection::JsonSyntaxError(_) => Some("This is not valid JSON."),
                    JsonRejection::MissingJsonContentType(_) => {
                        Some("Send JSON, with the header Content-Type: application/json.")
                    }
                    _ => None,
                };
                (problem.status(), message)
            }
        };
        Err(ApiError::new(status, message).into_response())
    }
}

/// What `Input` can answer.
pub enum InputErrors {}

impl IntoResponses for InputErrors {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        errors([
            (StatusCode::BAD_REQUEST, "Not valid JSON"),
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, "Not sent as JSON"),
            (StatusCode::UNPROCESSABLE_ENTITY, "Not the JSON this needs"),
        ])
    }
}

/// What axum's `Query` can answer. A route that takes one names it in its `responses`.
pub enum QueryErrors {}

impl IntoResponses for QueryErrors {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        errors([(StatusCode::BAD_REQUEST, "Something after the ? is wrong")])
    }
}

#[derive(Serialize, ToSchema)]
struct Server {
    /// Always `Rustfin`.
    name: &'static str,
    version: &'static str,
    /// Where the server thinks this request comes from.
    your_place: Place,
}

/// What this server is.
#[utoipa::path(
    get,
    path = "/server",
    operation_id = "getServer",
    security(()),
    responses((status = 200, description = "The server", body = Server), CommonErrors)
)]
async fn server(visitor: Visitor) -> Json<Server> {
    Json(Server {
        name: "Rustfin",
        version: env!("CARGO_PKG_VERSION"),
        your_place: visitor.place,
    })
}

/// This description.
#[utoipa::path(
    get,
    path = "/openapi.json",
    operation_id = "getDescription",
    security(()),
    responses(
        (status = 200, description = "An OpenAPI document", body = serde_json::Value),
        CommonErrors,
    )
)]
async fn description() -> impl IntoResponse {
    ([(CONTENT_TYPE, "application/json")], openapi())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::header::CONTENT_LENGTH,
    };
    use serde::Deserialize;
    use serde_json::Value;
    use tower::ServiceExt;

    use super::*;

    #[derive(Deserialize, ToSchema)]
    #[serde(deny_unknown_fields)]
    struct SignIn {
        #[allow(dead_code)]
        pin: u32,
    }

    #[utoipa::path(post, path = "/try", request_body = SignIn,
        responses((status = 200), InputErrors, CommonErrors))]
    async fn try_input(Input(_): Input<SignIn>) {}

    #[tokio::test]
    async fn a_busy_database_is_no_fault() {
        let folder = tempfile::tempdir().unwrap();
        let db = db::open(folder.path()).await.unwrap();
        let mut other = db.acquire().await.unwrap();
        // Instead of waiting for 5 seconds.
        let hurry = sqlx::query("PRAGMA busy_timeout = 0");
        hurry.execute(&mut *other).await.unwrap();
        let write = db::change(&db).await.unwrap();
        let mut try_to_write = async || {
            let query = sqlx::query("UPDATE server SET access_change = access_change");
            query.execute(&mut *other).await
        };
        let refused = Failure::from(try_to_write().await.unwrap_err());
        assert_eq!(refused.error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(refused.message.is_some());
        write.rollback().await.unwrap();
        try_to_write().await.unwrap();
        let other = sqlx::query("SELECT nothing").execute(&db).await;
        let fault = Failure::from(other.unwrap_err());
        assert_eq!(fault.error.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// The answers of a route with input, against its description and against the one error form.
    #[tokio::test]
    async fn wrong_input_gets_a_described_answer_that_repeats_nothing() {
        let description = Description::openapi();
        let routes = OpenApiRouter::<()>::with_openapi(description).routes(routes!(try_input));
        let (router, description) = routes.split_for_parts();
        let router = crate::http::with_limits(router);
        let mut description = serde_json::to_value(description).unwrap();
        let described = description["paths"]["/try"]["post"]["responses"].clone();
        description["$ref"] = "#/components/schemas/ApiError".into();
        let form = jsonschema::validator_for(&description).unwrap();

        let json = "application/json";
        for (kind, extra_length, body, status, error) in [
            (json, 0, r#"{"pin": "MARKED"}"#, 422, "unprocessable_entity"),
            (
                json,
                0,
                r#"{"pin": 1, "MARKED": 1}"#,
                422,
                "unprocessable_entity",
            ),
            (json, 0, "[1]", 422, "unprocessable_entity"),
            (json, 0, "MARKED", 400, "bad_request"),
            (
                "text/MARKED",
                0,
                r#"{"pin": 1}"#,
                415,
                "unsupported_media_type",
            ),
            (json, 9_999_999, r#"{"pin": 1}"#, 413, "payload_too_large"),
        ] {
            let request = Request::post("/try")
                .header(CONTENT_TYPE, kind)
                .header(CONTENT_LENGTH, body.len() + extra_length)
                .body(Body::from(body))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{body}");
            assert!(described[status.to_string()].is_object(), "{status}");
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            let answer: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(form.is_valid(&answer), "{answer}");
            assert_eq!(answer["error"], error);
            assert!(!answer.to_string().contains("MARKED"), "{answer}");
        }
    }
}
