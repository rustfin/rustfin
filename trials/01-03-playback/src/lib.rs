// Prototype server for trials 1 and 3: video passes, on-demand HLS, subtitles and test pages.
pub mod hls;
pub mod media;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use tower_http::{
    cors::{Any, CorsLayer},
    services::ServeDir,
    set_header::SetResponseHeaderLayer,
};

pub struct Config {
    pub media_dir: PathBuf,
    pub subs_dir: PathBuf,
    pub web_dir: PathBuf,
    pub fonts_dir: PathBuf,
    pub work_dir: PathBuf,
    /// A pass dies after this long with no playlist, segment, subtitle or keep-alive request.
    pub idle: Duration,
}

struct Session {
    id: String,
    pass: String,
    last_seen: Mutex<Instant>,
    tx: hls::Transcoder,
}

pub struct AppState {
    cfg: Config,
    durations: HashMap<String, f64>,
    /// Keyed by pass. A pass is bound to one session and one video.
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    events: Arc<Mutex<Vec<hls::SeekEvent>>>,
}

const SIGN_IN_COOKIE: &str = "trial_user=demo";

fn token() -> String {
    rand::random::<[u8; 24]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn signed_in(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|c| c.split(';').any(|p| p.trim() == SIGN_IN_COOKIE))
}

impl AppState {
    pub fn new(cfg: Config) -> std::io::Result<Arc<Self>> {
        let mut durations = HashMap::new();
        for (id, _) in media::VIDEOS {
            let path = media::video_path(&cfg.media_dir, id).expect("known id");
            durations.insert(id.to_string(), media::probe_duration(&path)?);
        }
        media::srt_to_vtt(
            &cfg.subs_dir.join("plain.srt"),
            &cfg.media_dir.join("plain.vtt"),
        )?;
        // Segments from an earlier run are never reused: sessions are new on every start.
        let _ = std::fs::remove_dir_all(&cfg.work_dir);
        std::fs::create_dir_all(&cfg.work_dir)?;
        Ok(Arc::new(Self {
            cfg,
            durations,
            sessions: Mutex::new(HashMap::new()),
            events: Arc::new(Mutex::new(Vec::new())),
        }))
    }

    /// Checks a pass for a video. Any use counts as activity and keeps the pass alive.
    fn check(&self, pass: &str, video: &str) -> Option<Arc<Session>> {
        let sessions = self.sessions.lock().unwrap();
        let s = sessions.get(pass)?;
        if s.tx.video != video {
            return None;
        }
        let mut seen = s.last_seen.lock().unwrap();
        if seen.elapsed() > self.cfg.idle {
            return None;
        }
        *seen = Instant::now();
        Some(s.clone())
    }

    async fn end(&self, pred: impl Fn(&Session) -> bool) -> usize {
        let gone: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().unwrap();
            let keys: Vec<String> = sessions
                .values()
                .filter(|s| pred(s))
                .map(|s| s.pass.clone())
                .collect();
            keys.iter().filter_map(|k| sessions.remove(k)).collect()
        };
        for s in &gone {
            s.tx.stop().await;
        }
        gone.len()
    }

    /// Ends sessions that have gone idle: their pass stops working and FFmpeg is stopped.
    pub async fn reap(&self) -> usize {
        let idle = self.cfg.idle;
        self.end(|s| s.last_seen.lock().unwrap().elapsed() > idle)
            .await
    }
}

/// Builds the router and starts the idle reaper.
pub fn app(state: Arc<AppState>) -> Router {
    let reaper = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            reaper.reap().await;
        }
    });

    // Cast and AirPlay receivers fetch media from their own origin, with no cookies, so media
    // routes allow any origin: the pass in the URL is the only credential.
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);
    let web = ServeDir::new(&state.cfg.web_dir);
    // The same pages again under /coi with cross-origin isolation, to compare JASSUB with and
    // without SharedArrayBuffer.
    let coi = Router::new()
        .fallback_service(ServeDir::new(&state.cfg.web_dir))
        .layer(SetResponseHeaderLayer::overriding(
            header::HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::HeaderName::from_static("cross-origin-embedder-policy"),
            HeaderValue::from_static("require-corp"),
        ));

    Router::new()
        .route("/api/login", post(login))
        .route("/api/session", post(create_session))
        .route("/api/session/{id}", axum::routing::delete(end_session))
        .route("/api/debug", get(debug))
        .route("/p/{pass}/{video}/{file}", get(media_file))
        .route("/p/{pass}/keepalive", post(keepalive))
        .nest("/coi", coi)
        .fallback_service(web)
        .layer(SetResponseHeaderLayer::overriding(
            header::HeaderName::from_static("cross-origin-resource-policy"),
            HeaderValue::from_static("cross-origin"),
        ))
        .layer(cors)
        .with_state(state)
}

/// Stand-in for a real sign-in: sets a cookie the session API requires and media URLs ignore.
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
struct NewSession {
    video: String,
    #[serde(default)]
    burn: bool,
}

async fn create_session(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NewSession>,
) -> Response {
    if !signed_in(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (Some(input), Some(duration)) = (
        media::video_path(&st.cfg.media_dir, &req.video),
        st.durations.get(&req.video).copied(),
    ) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let id = token();
    let pass = token();
    let burn = req
        .burn
        .then(|| (st.cfg.subs_dir.join("styled.ass"), st.cfg.fonts_dir.clone()));
    let tx = hls::Transcoder::new(
        &req.video,
        input,
        hls::dir_for(&st.cfg.work_dir, &id),
        duration,
        burn,
        st.events.clone(),
    );
    st.sessions.lock().unwrap().insert(
        pass.clone(),
        Arc::new(Session {
            id: id.clone(),
            pass: pass.clone(),
            last_seen: Mutex::new(Instant::now()),
            tx,
        }),
    );
    let base = format!("/p/{pass}/{}", req.video);
    (
        StatusCode::CREATED,
        Json(json!({
            "session": id,
            "pass": pass,
            "duration": duration,
            "playlist": format!("{base}/index.m3u8"),
            "ass": format!("{base}/styled.ass"),
            "vtt": format!("{base}/plain.vtt"),
            "keepalive": format!("/p/{pass}/keepalive"),
            // Four keep-alives per idle period, so one lost request never ends the session.
            "keepalive_every_ms": st.cfg.idle.as_millis() / 4,
        })),
    )
        .into_response()
}

async fn end_session(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> StatusCode {
    if !signed_in(&headers) {
        return StatusCode::UNAUTHORIZED;
    }
    match st.end(|s| s.id == id).await {
        0 => StatusCode::NOT_FOUND,
        _ => StatusCode::NO_CONTENT,
    }
}

/// Lets a player (or a Cast receiver, which has no sign-in) keep its pass alive through a long
/// pause, when no segments are being fetched.
async fn keepalive(State(st): State<Arc<AppState>>, Path(pass): Path<String>) -> StatusCode {
    let video = st
        .sessions
        .lock()
        .unwrap()
        .get(&pass)
        .map(|s| s.tx.video.clone());
    match video.and_then(|v| st.check(&pass, &v)) {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::FORBIDDEN,
    }
}

async fn media_file(
    State(st): State<Arc<AppState>>,
    Path((pass, video, file)): Path<(String, String, String)>,
) -> Response {
    let Some(s) = st.check(&pass, &video) else {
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
    match file.as_str() {
        "index.m3u8" => typed(
            "application/vnd.apple.mpegurl",
            hls::playlist(s.tx.duration()).into(),
        ),
        "styled.ass" => match tokio::fs::read(st.cfg.subs_dir.join("styled.ass")).await {
            Ok(b) => typed("text/plain; charset=utf-8", b.into()),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        },
        "plain.vtt" => match tokio::fs::read(st.cfg.media_dir.join("plain.vtt")).await {
            Ok(b) => typed("text/vtt; charset=utf-8", b.into()),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        },
        f => {
            let Some(n) = f.strip_suffix(".ts").and_then(|n| n.parse::<u32>().ok()) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let result = s.tx.segment(n).await;
            // A request that waited on FFmpeg counts as activity until it ends, so a slow
            // segment can't let the pass go idle under the player.
            *s.last_seen.lock().unwrap() = Instant::now();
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
    }
}

/// Numbers for the trial write-up: seek timings and which sessions still run FFmpeg.
async fn debug(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let sessions: Vec<Arc<Session>> = st.sessions.lock().unwrap().values().cloned().collect();
    let mut list = Vec::new();
    for s in sessions {
        list.push(json!({ "session": s.id, "video": s.tx.video, "ffmpeg_pid": s.tx.pid().await }));
    }
    let events = st.events.lock().unwrap().clone();
    Json(json!({ "sessions": list, "events": events }))
}
