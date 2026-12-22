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
    body::Body,
    extract::{MatchedPath, Request, State},
    http::{
        HeaderValue, StatusCode,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use axum_server::Handle;
use serde_json::json;
use socket2::{Domain, Socket, Type};
use sqlx::SqlitePool;
use tower_http::{
    catch_panic::CatchPanicLayer, limit::RequestBodyLimitLayer, timeout::TimeoutLayer,
};

use crate::settings::Http;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const FIRST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_LIMIT: usize = 1024 * 1024;
const DATABASE_ANSWER: Duration = Duration::from_secs(3);
const JSON: HeaderValue = HeaderValue::from_static("application/json");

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
    server.serve(app.into_make_service()).await
}

pub fn router(db: SqlitePool) -> Router {
    with_limits(Router::new().route("/health", get(health)).with_state(db))
}

/// Puts what every request goes through around `routes`. The last layer is the outermost.
pub fn with_limits(routes: Router) -> Router {
    routes
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            REQUEST_TIMEOUT,
        ))
        // Our own answer, because the default one writes the panic's message to the log.
        .layer(CatchPanicLayer::custom(|_| {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }))
        .layer(middleware::map_response(errors_as_json))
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
    let name = status.canonical_reason().unwrap_or("error");
    let body = json!({"error": name.to_lowercase().replace(' ', "_")});
    // Keeps the other headers, such as `Allow`.
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(CONTENT_LENGTH);
    parts.headers.insert(CONTENT_TYPE, JSON);
    Response::from_parts(parts, Body::from(body.to_string()))
}

/// Writes the route's pattern, never the address, query or headers: those can hold secrets.
async fn log_request(request: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = request.method().clone();
    let route = request.extensions().get::<MatchedPath>().cloned();
    let route = route.as_ref().map_or("unmatched", MatchedPath::as_str);
    let response = next.run(request).await;
    // A container asks every few seconds: only a bad answer is worth a line.
    if route == "/health" && response.status().is_success() {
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
mod tests {
    use axum::body::to_bytes;
    use tokio::sync::oneshot;
    use tower::ServiceExt;

    use super::*;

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
        let app = router(db.clone());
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

    #[test]
    fn listens_on_ipv4_and_ipv6_by_default() {
        let listener = listen(&Http {
            port: 0,
            ..Http::default()
        })
        .unwrap();
        let address = listener.local_addr().unwrap();
        TcpStream::connect((Ipv4Addr::LOCALHOST, address.port())).unwrap();
        if address.is_ipv6() {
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
