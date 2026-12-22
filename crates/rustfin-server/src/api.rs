//! The app connection, `/v1`: its routes, the form of its errors, and the description of both.

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

use axum::{
    Json, Router,
    extract::{FromRequest, Request, rejection::JsonRejection},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use serde::{Serialize, de::DeserializeOwned};
use utoipa::{
    IntoResponses, OpenApi, ToSchema,
    openapi::{Content, Ref, RefOr, ResponseBuilder},
};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    live::{self, Live},
    settings::Http,
    visitor::{Place, Visitor, Visitors},
};

/// What the routes share.
#[derive(Clone)]
pub struct App {
    pub live: Live,
    pub visitors: Arc<Visitors>,
}

impl App {
    pub fn new(settings: &Http) -> Self {
        let visitors = Visitors::new(
            settings.trusted_proxies.clone(),
            settings.home_networks.clone(),
        );
        Self {
            live: Live::new(),
            visitors: Arc::new(visitors),
        }
    }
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
    components(schemas(ApiError))
)]
struct Description;

/// Every route, with paths as seen from inside `/v1`. Naming one here also describes it.
fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(server))
        .routes(routes!(description))
        .routes(routes!(live::open))
}

pub fn router(app: App) -> Router {
    // Its own, so the layers put around `/v1` reach unknown addresses in it too.
    Router::from(routes())
        .fallback(async || StatusCode::NOT_FOUND)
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
    NotFound,
    MethodNotAllowed,
    PayloadTooLarge,
    UnsupportedMediaType,
    UnprocessableEntity,
    InternalServerError,
    ServiceUnavailable,
}

impl From<StatusCode> for ErrorCode {
    fn from(status: StatusCode) -> Self {
        match status {
            StatusCode::NOT_FOUND => Self::NotFound,
            StatusCode::METHOD_NOT_ALLOWED => Self::MethodNotAllowed,
            StatusCode::PAYLOAD_TOO_LARGE => Self::PayloadTooLarge,
            StatusCode::UNSUPPORTED_MEDIA_TYPE => Self::UnsupportedMediaType,
            StatusCode::UNPROCESSABLE_ENTITY => Self::UnprocessableEntity,
            StatusCode::SERVICE_UNAVAILABLE => Self::ServiceUnavailable,
            other if other.is_server_error() => Self::InternalServerError,
            _ => Self::BadRequest,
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
}

impl ApiError {
    pub fn new(status: StatusCode, message: Option<&'static str>) -> (StatusCode, Json<Self>) {
        let error = status.into();
        (status, Json(Self { error, message }))
    }
}

/// The errors any route can answer with. Name it in the `responses` of each.
pub enum CommonErrors {}

impl IntoResponses for CommonErrors {
    fn responses() -> BTreeMap<String, RefOr<utoipa::openapi::Response>> {
        errors([
            (StatusCode::PAYLOAD_TOO_LARGE, "The request is too large"),
            (StatusCode::INTERNAL_SERVER_ERROR, "A fault in the server"),
            (StatusCode::SERVICE_UNAVAILABLE, "No answer in time"),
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

/// The JSON a request brings. A route that takes it names `InputErrors` in its `responses`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "accounts bring the first route with input")
)]
pub struct Input<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Input<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let problem = match Json::from_request(request, state).await {
            Ok(Json(input)) => return Ok(Self(input)),
            Err(problem) => problem,
        };
        // Never the problem's own text: it repeats what was sent, which can be a password.
        let message = match problem {
            JsonRejection::JsonSyntaxError(_) => Some("This is not valid JSON."),
            JsonRejection::JsonDataError(_) => {
                Some("A field is missing, unknown or has the wrong kind of value.")
            }
            JsonRejection::MissingJsonContentType(_) => {
                Some("Send JSON, with the header Content-Type: application/json.")
            }
            _ => None,
        };
        Err(ApiError::new(problem.status(), message).into_response())
    }
}

/// What `Input` can answer.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "accounts bring the first route with input")
)]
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
