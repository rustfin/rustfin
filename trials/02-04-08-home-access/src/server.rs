// The trial web app: test page, video passes over on-demand HLS, /status, outside-check callback and request log.
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Path, Query, Request, State, connect_info::MockConnectInfo},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use tower_http::cors::{Any, CorsLayer};

use crate::hls::{self, Transcoder};
use crate::netcheck;
use crate::pass::{Passes, prefix};

/// Two names for the same test video. The second exists only so a pass for one can be shown to
/// fail on the other (trial 4 check T4-f).
pub const STREAMS: [&str; 2] = ["test", "test2"];

const SIGN_IN_COOKIE: &str = "trial_user=demo";

pub struct Config {
    pub video: PathBuf,
    pub duration: f64,
    pub work_dir: PathBuf,
    pub idle: Duration,
    pub cap: Duration,
    /// Cast receiver app id for the test page. None means Google's Default Media Receiver.
    pub receiver_id: Option<String>,
    pub outside: Option<OutsideCheck>,
}

/// The one-time outside check of trial 8.
pub struct OutsideCheck {
    pub token: String,
    /// This home's public address; a request from it looped back inside the router.
    pub own_public: Option<IpAddr>,
    /// Answer to `/hairpin`, so the server can recognise itself when it calls its outside name.
    pub hairpin_nonce: String,
}

pub struct AppState {
    cfg: Config,
    passes: Mutex<Passes>,
    streams: Mutex<HashMap<String, Arc<Transcoder>>>,
    outside_used: Mutex<bool>,
}

impl AppState {
    pub fn new(cfg: Config) -> std::io::Result<Arc<Self>> {
        let _ = std::fs::remove_dir_all(&cfg.work_dir);
        std::fs::create_dir_all(&cfg.work_dir)?;
        Ok(Arc::new(Self {
            passes: Mutex::new(Passes::new(cfg.idle, cfg.cap)),
            cfg,
            streams: Mutex::new(HashMap::new()),
            outside_used: Mutex::new(false),
        }))
    }

    /// Ends dead passes and stops their FFmpeg.
    pub async fn reap(&self) -> usize {
        let dead = self.passes.lock().unwrap().reap(Instant::now());
        let gone: Vec<Arc<Transcoder>> = {
            let mut s = self.streams.lock().unwrap();
            dead.iter().filter_map(|k| s.remove(k)).collect()
        };
        for t in &gone {
            t.stop().await;
        }
        dead.len()
    }

    fn touch(&self, pass: &str, stream: &str) -> Option<Arc<Transcoder>> {
        let ok = self
            .passes
            .lock()
            .unwrap()
            .touch(pass, stream, Instant::now())
            .is_ok();
        if !ok {
            return None;
        }
        self.streams.lock().unwrap().get(pass).cloned()
    }
}

/// Replaces every pass (48 hex characters) and every `token=` value in a path with its first 4
/// characters, so the log never holds a working pass (trial 4 check T4-g).
pub fn redact(path_and_query: &str) -> String {
    let (path, query) = path_and_query
        .split_once('?')
        .map_or((path_and_query, None), |(p, q)| (p, Some(q)));
    let mut out: String = path
        .split('/')
        .map(|seg| {
            if seg.len() == 48 && seg.bytes().all(|b| b.is_ascii_hexdigit()) {
                format!("{}…", prefix(seg))
            } else {
                seg.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    if let Some(q) = query {
        let q: Vec<String> = q
            .split('&')
            .map(|kv| match kv.split_once('=') {
                Some(("token", v)) => format!("token={}…", prefix(v)),
                _ => kv.to_string(),
            })
            .collect();
        out.push('?');
        out.push_str(&q.join("&"));
    }
    out
}

fn client_ip(req: &Request) -> Option<IpAddr> {
    let ext = req.extensions();
    ext.get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0)
        // Tests set the client address with axum's MockConnectInfo layer.
        .or_else(|| ext.get::<MockConnectInfo<SocketAddr>>().map(|m| m.0))
        // A dual-stack listener reports IPv4 clients as ::ffff:a.b.c.d; turn those back into IPv4.
        .map(|a| a.ip().to_canonical())
}

/// One line per request: client address, cookie sent or not, status, method, redacted path,
/// user agent. This shows which device really fetches the video and whether it carries cookies.
async fn log_requests(req: Request, next: Next) -> Response {
    let ip = client_ip(&req).map_or("-".into(), |i| i.to_string());
    let ua = req
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_string();
    let cookie = if req.headers().contains_key(header::COOKIE) {
        "yes"
    } else {
        "no"
    };
    let method = req.method().clone();
    let path = redact(req.uri().path_and_query().map_or("/", |p| p.as_str()));
    // Which of the test hostnames the device used (HTTP/2 carries it in the URI, HTTP/1 in Host).
    let host = req
        .uri()
        .host()
        .map(str::to_string)
        .or_else(|| {
            req.headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(|h| h.split(':').next().unwrap_or(h).to_string())
        })
        .unwrap_or_else(|| "-".into());
    let rsp = next.run(req).await;
    println!(
        "{ip} cookie={cookie} {} {method} {host}{path} \"{ua}\"",
        rsp.status().as_u16()
    );
    rsp
}

/// Builds the router and starts the pass reaper.
pub fn app(state: Arc<AppState>) -> Router {
    let reaper = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            reaper.reap().await;
        }
    });

    // Cast and AirPlay receivers fetch from their own origin with no cookies. The pass in the URL
    // is the only credential, so any origin may read. Range is allowed in and Content-Range
    // exposed for players that fetch byte ranges.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::HEAD, Method::POST, Method::OPTIONS])
        .allow_headers([header::RANGE, header::CONTENT_TYPE])
        .expose_headers([header::CONTENT_RANGE, header::CONTENT_LENGTH]);

    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/check",
            get(|| async { Html(include_str!("../web/check.html")) }),
        )
        .route("/config", get(config))
        .route("/api/login", post(login))
        .route("/cast/start", post(start))
        .route("/s/{pass}/keepalive", post(keepalive))
        .route("/s/{pass}/{stream}/{file}", get(media))
        .route("/status", get(status))
        .route("/ping", get(ping))
        .route("/hairpin", get(hairpin))
        .layer(cors)
        .layer(middleware::from_fn(log_requests))
        .with_state(state)
}

async fn config(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "receiver": st.cfg.receiver_id,
        "idle_secs": st.cfg.idle.as_secs(),
        "cap_secs": st.cfg.cap.as_secs(),
    }))
}

fn signed_in(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|c| c.split(';').any(|p| p.trim() == SIGN_IN_COOKIE))
}

/// Stand-in for a real sign-in: a cookie that `/cast/start` needs and media URLs ignore.
async fn login() -> impl IntoResponse {
    (
        [(
            header::SET_COOKIE,
            format!("{SIGN_IN_COOKIE}; Path=/; HttpOnly; SameSite=Lax"),
        )],
        StatusCode::NO_CONTENT,
    )
}

#[derive(Deserialize)]
struct Start {
    stream: String,
}

async fn start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<Start>,
) -> Response {
    if !signed_in(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !STREAMS.contains(&req.stream.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let pass = st.passes.lock().unwrap().issue(&req.stream, Instant::now());
    let tx = Transcoder::new(
        st.cfg.video.clone(),
        hls::dir_for(&st.cfg.work_dir, &pass),
        st.cfg.duration,
    );
    st.streams
        .lock()
        .unwrap()
        .insert(pass.clone(), Arc::new(tx));
    (
        StatusCode::CREATED,
        Json(json!({
            "pass": pass,
            "playlist": format!("/s/{pass}/{}/index.m3u8", req.stream),
            "keepalive": format!("/s/{pass}/keepalive"),
            "duration": st.cfg.duration,
        })),
    )
        .into_response()
}

/// Lets a sender or receiver keep a pass alive through a pause. Never past the hard cap.
async fn keepalive(State(st): State<Arc<AppState>>, Path(pass): Path<String>) -> StatusCode {
    let stream = st
        .passes
        .lock()
        .unwrap()
        .stream_of(&pass)
        .map(str::to_string);
    match stream.and_then(|s| st.touch(&pass, &s)) {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::FORBIDDEN,
    }
}

async fn media(
    State(st): State<Arc<AppState>>,
    Path((pass, stream, file)): Path<(String, String, String)>,
) -> Response {
    let Some(tx) = st.touch(&pass, &stream) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let typed = |ct: &'static str, body: Body| {
        (
            [
                (header::CONTENT_TYPE, ct),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response()
    };
    if file == "index.m3u8" {
        return typed(
            "application/vnd.apple.mpegurl",
            hls::playlist(tx.duration()).into(),
        );
    }
    let Some(n) = file.strip_suffix(".ts").and_then(|n| n.parse::<u32>().ok()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let result = tx.segment(n).await;
    // A request that waited on FFmpeg counts as activity until it ends.
    let _ = st.touch(&pass, &stream);
    match result {
        Ok(path) => match tokio::fs::read(path).await {
            Ok(b) => typed("video/mp2t", b.into()),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        },
        Err(hls::SegError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(hls::SegError::Superseded) => StatusCode::CONFLICT.into_response(),
        Err(hls::SegError::Ffmpeg(e)) => {
            eprintln!("segment {n}: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Live passes and time left. Only from this machine: it is a debugging view.
async fn status(State(st): State<Arc<AppState>>, req: Request) -> Response {
    if !client_ip(&req).is_some_and(|ip| ip.is_loopback()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(json!({ "passes": st.passes.lock().unwrap().live(Instant::now()) })).into_response()
}

#[derive(Deserialize)]
struct Token {
    token: String,
}

/// The outside check's callback. Passes only for the right one-time token from a public address
/// that is not this home's own. A failed try (say, still on Wi-Fi) does not use up the token.
async fn ping(State(st): State<Arc<AppState>>, Query(q): Query<Token>, req: Request) -> Response {
    let Some(check) = &st.cfg.outside else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut used = st.outside_used.lock().unwrap();
    if *used || q.token != check.token {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(src) = client_ip(&req) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let outside = netcheck::is_outside(src, check.own_public);
    let message = if outside {
        *used = true;
        "Reached from outside your home. Outside access works."
    } else if Some(src) == check.own_public {
        "This came from your own home connection. Turn off Wi-Fi on the phone and try again."
    } else {
        "This came from inside your home network. Turn off Wi-Fi on the phone and try again."
    };
    eprintln!(
        "outside check: from {} -> {}",
        if netcheck::is_private(src) {
            "a private address"
        } else {
            "a public address"
        },
        if outside { "PASS" } else { "not outside" }
    );
    Json(json!({ "outside": outside, "message": message })).into_response()
}

#[derive(Deserialize)]
struct Nonce {
    nonce: String,
}

async fn hairpin(State(st): State<Arc<AppState>>, Query(q): Query<Nonce>) -> Response {
    match &st.cfg.outside {
        Some(c) if c.hairpin_nonce == q.nonce => (
            [(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))],
            c.hairpin_nonce.clone(),
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn log_lines_never_hold_a_whole_pass() {
        let pass = "ab12".to_string() + &"0".repeat(44);
        assert_eq!(
            redact(&format!("/s/{pass}/test/3.ts")),
            "/s/ab12…/test/3.ts"
        );
        assert_eq!(
            redact("/ping?token=deadbeefcafe&x=1"),
            "/ping?token=dead…&x=1"
        );
        assert_eq!(redact("/status"), "/status");
    }
}
