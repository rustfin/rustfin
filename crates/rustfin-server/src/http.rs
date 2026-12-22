//! The web server: its routes, limits, request log and shutdown, and the client for `rustfin health`.

use std::{
    future::Future,
    io::{self, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{MatchedPath, Request, State},
    http::{
        HeaderValue, Method, StatusCode,
        header::{
            ACCEPT_RANGES, AUTHORIZATION, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE,
            CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName, REFERRER_POLICY, RETRY_AFTER,
            X_CONTENT_TYPE_OPTIONS,
        },
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use axum_server::Handle;
use serde_json::json;
use socket2::{Domain, Socket, Type};
use sqlx::SqlitePool;
use tower_http::{
    catch_panic::CatchPanicLayer,
    cors::{self, AllowHeaders, CorsLayer},
    limit::RequestBodyLimitLayer,
    timeout::TimeoutLayer,
};

use crate::{
    api::{self, ApiError, App},
    playback, sessions,
    settings::Http,
    web,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const FIRST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_LIMIT: usize = 1024 * 1024;
const DATABASE_ANSWER: Duration = Duration::from_secs(3);
const JSON: HeaderValue = HeaderValue::from_static("application/json");
/// For answers that are data. A route that sends a page sets its own.
const SECURITY_HEADERS: [(HeaderName, HeaderValue); 4] = [
    (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    // Not `no-referrer`: that hides the page's own address from the check on forged requests.
    (REFERRER_POLICY, HeaderValue::from_static("same-origin")),
    (CACHE_CONTROL, HeaderValue::from_static("no-store")),
    (
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; sandbox"),
    ),
];

pub fn listen(settings: &Http) -> Result<TcpListener> {
    let address = SocketAddr::new(settings.address, settings.port);
    let listener = if settings.address == Ipv6Addr::UNSPECIFIED {
        listen_on_all(settings.port)
    } else {
        TcpListener::bind(address)
    };
    listener.with_context(|| format!("can't listen on {address} (http.address and http.port)"))
}

/// Every address, IPv6 and IPv4 through one socket.
fn listen_on_all(port: u16) -> io::Result<TcpListener> {
    // Only a machine without IPv6 refuses the socket itself.
    let Ok(socket) = Socket::new(Domain::IPV6, Type::STREAM, None) else {
        return TcpListener::bind((Ipv4Addr::UNSPECIFIED, port));
    };
    // A system setting decides otherwise, and the standard library leaves it at that.
    socket.set_only_v6(false)?;
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(1024)?;
    Ok(socket.into())
}

/// Answers requests until `stop` ends, then gives the open ones up to `grace` to finish.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    stop: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> io::Result<()> {
    let handle = Handle::new();
    let server = axum_server::from_tcp(listener)?
        .handle(handle.clone())
        .first_request_timeout(FIRST_REQUEST_TIMEOUT)
        .accept_error_handler(|_, error| tracing::warn!(%error, "can't accept a connection"));
    tokio::spawn(async move {
        stop.await;
        handle.graceful_shutdown(Some(grace));
    });
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    server.serve(app).await
}

/// `websites` are the ones that may read answers from `/v1`.
pub fn router(db: SqlitePool, app: App, websites: Vec<HeaderValue>) -> Router {
    // Outside the limits, so a listed website can read their errors too. Never with credentials: a
    // website needs a token of its own.
    let cors = CorsLayer::new()
        .allow_origin(websites)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::DELETE,
        ])
        // `last-event-id` is how a live updates client says where it was cut off.
        .allow_headers([
            AUTHORIZATION,
            CONTENT_TYPE,
            HeaderName::from_static("last-event-id"),
            sessions::SWITCH_NUMBER,
            sessions::BACKGROUND,
        ])
        // Browsers hide it otherwise, and then an app can't say how long to wait.
        .expose_headers([RETRY_AFTER]);
    // Any website, because a Chromecast asks from its own. It gets nothing without a pass in the
    // address, and no answer depends on a header it is allowed to send.
    let videos_cors = CorsLayer::new()
        .allow_origin(cors::Any)
        .allow_methods([Method::GET, Method::HEAD])
        .allow_headers(AllowHeaders::mirror_request())
        .expose_headers([ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE]);
    let videos = with_limits(playback::files(app.clone())).layer(videos_cors);
    let v1 = with_limits(api::router(app)).layer(cors);
    let others = Router::new()
        .route("/health", get(health))
        .with_state(db)
        // `nest` leaves these two addresses out, and they must not become a page.
        .route("/v1/", any(async || StatusCode::NOT_FOUND))
        .route("/s/", any(async || StatusCode::NOT_FOUND))
        .fallback(get(web::file));
    with_limits(others).nest("/v1", v1).nest("/s", videos)
}

/// Puts what every request goes through around `routes`. The last layer is the outermost.
pub fn with_limits(routes: Router) -> Router {
    routes
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        // Until the answer starts: live updates and videos go on as long as they need.
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            REQUEST_TIMEOUT,
        ))
        // Our own answer, because the default one writes the panic's message to the log.
        .layer(CatchPanicLayer::custom(|_| {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }))
        .layer(middleware::map_response(errors_as_json))
        .layer(middleware::map_response(security_headers))
        .layer(middleware::from_fn(log_request))
}

/// Gives every error the same form, `{"error": "not_found"}`, also those from axum and the layers.
/// Leaves an answer alone that is JSON already.
async fn errors_as_json(response: Response) -> Response {
    let status = response.status();
    let is_json = response.headers().get(CONTENT_TYPE) == Some(&JSON);
    if is_json || !(status.is_client_error() || status.is_server_error()) {
        return response;
    }
    // Keeps the other headers, such as `Allow`.
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(CONTENT_LENGTH);
    parts.headers.remove(CONTENT_TYPE);
    (parts, ApiError::new(status, None)).into_response()
}

async fn security_headers(mut response: Response) -> Response {
    for (name, value) in SECURITY_HEADERS {
        response.headers_mut().entry(name).or_insert(value);
    }
    response
}

/// Writes the route's pattern, never the address, query or headers: those can hold secrets.
async fn log_request(request: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = request.method().clone();
    let route = request.extensions().get::<MatchedPath>().cloned();
    let route = route.as_ref().map_or("unmatched", MatchedPath::as_str);
    let response = next.run(request).await;
    // A container asks for its health every few seconds, and one page of the web app is many files,
    // the only answers without a route that succeed: only a bad answer is worth a line.
    if matches!(route, "/health" | "unmatched") && response.status().is_success() {
        return response;
    }
    tracing::info!(
        %method,
        route,
        status = response.status().as_u16(),
        ms = start.elapsed().as_millis() as u64,
        "request"
    );
    response
}

async fn health(State(db): State<SqlitePool>) -> Response {
    let query = sqlx::query("SELECT id FROM server").fetch_one(&db);
    let problem = match tokio::time::timeout(DATABASE_ANSWER, query).await {
        Ok(Ok(_)) => return Json(json!({"status": "ok"})).into_response(),
        Ok(Err(error)) => error.to_string(),
        Err(_) => "no answer in time".to_owned(),
    };
    tracing::error!(problem, "the database doesn't answer");
    let body = Json(json!({"status": "unavailable"}));
    (StatusCode::SERVICE_UNAVAILABLE, body).into_response()
}

/// Asks the running server for `GET /health`, so a container image needs no `curl`.
pub fn check_health(settings: &Http) -> Result<()> {
    // A server that listens everywhere always has IPv4, but not always IPv6.
    let ip = match settings.address {
        ip if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        ip => ip,
    };
    let address = SocketAddr::new(ip, settings.port);
    let ask = || -> io::Result<[u8; 12]> {
        let limit = Duration::from_secs(5);
        let mut stream = TcpStream::connect_timeout(&address, limit)?;
        stream.set_read_timeout(Some(limit))?;
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut status = [0; 12];
        stream.read_exact(&mut status)?;
        Ok(status)
    };
    let status = ask().with_context(|| format!("no answer from a server on {address}"))?;
    let status = String::from_utf8_lossy(&status);
    ensure!(
        status == "HTTP/1.1 200",
        "the server on {address} is not healthy: {status}"
    );
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::path::Path;

    use axum::{
        body::{Body, to_bytes},
        extract::ConnectInfo,
    };
    use tokio::sync::oneshot;
    use tower::ServiceExt;

    use super::*;
    use crate::testing::settings;

    /// Everything but a working database, with one website that may call.
    pub fn app() -> Router {
        let db = SqlitePool::connect_lazy("sqlite::memory:").unwrap();
        let website = HeaderValue::from_static("https://app.example.com");
        let settings = settings(Path::new("/nowhere"), &Http::default());
        router(db.clone(), App::new(&settings, db), vec![website])
    }

    /// A request as it comes from a neighbor at home.
    pub fn from_home(path: &str) -> Request {
        let peer = SocketAddr::from(([192, 168, 77, 5], 40000));
        let request = Request::get(path).extension(ConnectInfo(peer));
        request.body(Body::empty()).unwrap()
    }

    async fn ask(app: Router, request: Request) -> (u16, String) {
        let response = app.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    fn get_request(path: &str) -> Request {
        Request::get(path).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn health_follows_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(dir.path()).await.unwrap();
        let settings = settings(dir.path(), &Http::default());
        let app = router(db.clone(), App::new(&settings, db.clone()), Vec::new());
        let answer = ask(app.clone(), get_request("/health")).await;
        assert_eq!(answer, (200, r#"{"status":"ok"}"#.into()));
        db.close().await;
        assert_eq!(ask(app, get_request("/health")).await.0, 503);
    }

    #[tokio::test]
    async fn every_error_has_the_same_form() {
        let app = with_limits(
            Router::new()
                .route("/panic", get(async || -> () { panic!("private") }))
                .route("/slow", get(std::future::pending::<()>)),
        );
        let answer = ask(app.clone(), get_request("/panic")).await;
        let expected = r#"{"error":"internal_server_error"}"#;
        assert_eq!(answer, (500, expected.into()));

        let nowhere = ask(app.clone(), get_request("/nowhere")).await;
        assert_eq!(nowhere, (404, r#"{"error":"not_found"}"#.into()));
        let post = Request::post("/slow").body(Body::empty()).unwrap();
        let expected = r#"{"error":"method_not_allowed"}"#;
        assert_eq!(ask(app.clone(), post).await, (405, expected.into()));

        let big = Request::get("/slow").header("content-length", BODY_LIMIT + 1);
        let big = big.body(Body::empty()).unwrap();
        let expected = r#"{"error":"payload_too_large"}"#;
        assert_eq!(ask(app.clone(), big).await, (413, expected.into()));

        // The clock jumps ahead while nothing else is left to do.
        tokio::time::pause();
        let expected = r#"{"error":"service_unavailable"}"#;
        let slow = ask(app, get_request("/slow")).await;
        assert_eq!(slow, (503, expected.into()));
    }

    #[tokio::test]
    async fn only_a_listed_website_can_read_answers_and_only_from_v1() {
        let app = app();
        let allowed = async |method: Method, path: &str, origin: &'static str| {
            let is_preflight = method == Method::OPTIONS;
            let mut request = from_home(path);
            *request.method_mut() = method;
            let headers = request.headers_mut();
            headers.insert("origin", HeaderValue::from_static(origin));
            headers.insert("content-length", HeaderValue::from(0));
            let response = app.clone().oneshot(request).await.unwrap();
            let headers = response.headers();
            assert!(!headers.contains_key("access-control-allow-credentials"));
            let website = headers.get("access-control-allow-origin").cloned();
            if website.is_some() && is_preflight {
                let allowed = headers["access-control-allow-headers"].to_str().unwrap();
                assert_eq!(
                    allowed,
                    "authorization,content-type,last-event-id,rustfin-switch-number,rustfin-background"
                );
            }
            // Not in the answer a browser asks for beforehand.
            if website.is_some() && !is_preflight {
                assert_eq!(headers["access-control-expose-headers"], "retry-after");
            }
            website
        };
        let listed = "https://app.example.com";
        for path in ["/v1/server", "/v1/live", "/v1/no-such-route", "/v1"] {
            for method in [Method::GET, Method::OPTIONS, Method::POST] {
                let answer = allowed(method.clone(), path, listed).await;
                assert_eq!(answer.as_ref().unwrap(), listed, "{method} {path}");
                for origin in [
                    "https://other.example.com",
                    "http://app.example.com",
                    "https://app.example.com:8443",
                    "null",
                ] {
                    assert_eq!(allowed(method.clone(), path, origin).await, None);
                }
            }
        }
        assert_eq!(allowed(Method::GET, "/health", listed).await, None);
        let preflight = Request::options("/v1/server")
            .header("origin", listed)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(preflight).await.unwrap();
        assert_eq!(
            response.headers()["access-control-allow-methods"],
            "GET,POST,PATCH,PUT,DELETE"
        );

        let mut big = from_home("/v1/server");
        big.headers_mut()
            .insert("origin", HeaderValue::from_static(listed));
        big.headers_mut()
            .insert("content-length", HeaderValue::from(BODY_LIMIT + 1));
        let response = app.clone().oneshot(big).await.unwrap();
        assert_eq!(response.status(), 413);
        assert!(
            response
                .headers()
                .contains_key("access-control-allow-origin")
        );
    }

    #[tokio::test]
    async fn every_answer_has_the_security_headers() {
        let app = app();
        for path in [
            "/v1/server",
            "/v1/live",
            "/v1/openapi.json",
            "/v1/nowhere",
            "/v1/",
            "/s/",
            "/s/nowhere",
            "/health",
            "/_app/nowhere.js",
        ] {
            let response = app.clone().oneshot(from_home(path)).await.unwrap();
            for (name, value) in [
                ("x-content-type-options", "nosniff"),
                ("referrer-policy", "same-origin"),
                ("cache-control", "no-store"),
                (
                    "content-security-policy",
                    "default-src 'none'; frame-ancestors 'none'; sandbox",
                ),
            ] {
                assert_eq!(response.headers()[name], value, "{name} {path}");
            }
        }
    }

    #[test]
    fn listens_on_ipv4_and_ipv6_by_default() {
        let listener = listen(&Http {
            port: 0,
            ..Http::default()
        })
        .unwrap();
        let address = listener.local_addr().unwrap();
        TcpStream::connect((Ipv4Addr::LOCALHOST, address.port())).unwrap();
        if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            TcpStream::connect((Ipv6Addr::LOCALHOST, address.port())).unwrap();
        }
    }

    #[tokio::test]
    async fn stopping_lets_a_request_finish_but_not_forever() {
        for (grace, finishes) in [(Duration::from_secs(60), true), (Duration::ZERO, false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (arrived, wait_for_arrival) = oneshot::channel();
            let (release, released) = oneshot::channel::<()>();
            let signals = std::sync::Mutex::new(Some((arrived, released)));
            let signals = std::sync::Arc::new(signals);
            let app = Router::new().route(
                "/",
                get(async move || {
                    let (arrived, released) = signals.lock().unwrap().take().unwrap();
                    arrived.send(()).unwrap();
                    let _ = released.await;
                    "done"
                }),
            );
            let (stop, stopped) = oneshot::channel::<()>();
            let server = tokio::spawn(serve(
                listener,
                app,
                async { stopped.await.unwrap() },
                grace,
            ));
            let client = tokio::task::spawn_blocking(move || {
                let mut stream = TcpStream::connect(address).unwrap();
                stream
                    .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
                    .unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).unwrap();
                answer
            });
            wait_for_arrival.await.unwrap();
            stop.send(()).unwrap();
            if finishes {
                // Refused connections show that the server has stopped listening.
                while TcpStream::connect(address).is_ok() {
                    tokio::task::yield_now().await;
                }
                release.send(()).unwrap();
            }
            server.await.unwrap().unwrap();
            assert_eq!(client.await.unwrap().ends_with("done"), finishes);
        }
    }
}
