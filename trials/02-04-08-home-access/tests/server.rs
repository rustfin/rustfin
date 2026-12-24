// Server tests through the real router and FFmpeg: cookie-less pass fetches, expiry, wrong stream, /status, outside check.
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use trial_home_access::server::{self, AppState, OutsideCheck};

fn video() -> PathBuf {
    static V: OnceLock<PathBuf> = OnceLock::new();
    V.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("media");
        trial_home_access::media::ensure_video(&dir, 12).expect("ffmpeg makes the test video")
    })
    .clone()
}

fn state(idle: Duration, cap: Duration, outside: Option<OutsideCheck>) -> Arc<AppState> {
    AppState::new(server::Config {
        duration: 12.0,
        video: video(),
        work_dir: PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("work-{}", rand::random::<u32>())),
        idle,
        cap,
        receiver_id: None,
        outside,
    })
    .unwrap()
}

/// The app as a client at `from` sees it.
fn app_from(st: &Arc<AppState>, from: &str) -> Router {
    let ip: std::net::IpAddr = from.parse().unwrap();
    let addr = SocketAddr::new(ip, 50000);
    server::app(st.clone()).layer(MockConnectInfo(addr))
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let rsp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = rsp.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, bytes.to_vec())
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

async fn start(app: &Router, stream: &str, cookie: bool) -> (StatusCode, serde_json::Value) {
    let mut req = Request::post("/cast/start").header("content-type", "application/json");
    if cookie {
        req = req.header("cookie", "trial_user=demo");
    }
    let body = Body::from(format!(r#"{{"stream":"{stream}"}}"#));
    let (status, _, b) = send(app, req.body(body).unwrap()).await;
    (status, serde_json::from_slice(&b).unwrap_or_default())
}

#[tokio::test]
async fn tv_fetches_without_cookies_through_the_pass() {
    let st = state(Duration::from_secs(60), Duration::from_secs(600), None);
    let tv = app_from(&st, "192.168.1.50");
    assert_eq!(start(&tv, "test", false).await.0, StatusCode::UNAUTHORIZED);

    let (status, s) = start(&tv, "test", true).await;
    assert_eq!(status, StatusCode::CREATED);
    let playlist = s["playlist"].as_str().unwrap().to_string();
    assert!(playlist.starts_with("/s/") && playlist.ends_with("/test/index.m3u8"));

    // No cookie on any media request, like a Chromecast or AirPlay receiver.
    let (st1, h, body) = send(&tv, get(&playlist)).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(h["access-control-allow-origin"], "*");
    assert!(String::from_utf8(body).unwrap().contains("\n0.ts\n"));

    let (st2, h, seg) = send(&tv, get(&playlist.replace("index.m3u8", "0.ts"))).await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(h["content-type"], "video/mp2t");
    assert!(seg.len() > 10_000, "segment is {} bytes", seg.len());

    // The same pass on the other stream is refused (T4-f).
    let other = playlist.replace("/test/", "/test2/");
    assert_eq!(send(&tv, get(&other)).await.0, StatusCode::FORBIDDEN);
    // A made-up pass is refused.
    let fake = format!("/s/{}/test/index.m3u8", "0".repeat(48));
    assert_eq!(send(&tv, get(&fake)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cors_preflight_allows_range_and_exposes_content_range() {
    let st = state(Duration::from_secs(60), Duration::from_secs(600), None);
    let app = app_from(&st, "192.168.1.50");
    let req = Request::options("/s/x/test/index.m3u8")
        .header("origin", "https://receiver.example")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "range")
        .body(Body::empty())
        .unwrap();
    let (_, h, _) = send(&app, req).await;
    assert_eq!(h["access-control-allow-origin"], "*");
    assert!(
        h["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("range")
    );
    let (_, h, _) = send(&app, get("/config")).await;
    let exposed = h["access-control-expose-headers"].to_str().unwrap();
    assert!(exposed.contains("content-range"), "{exposed}");
}

#[tokio::test]
async fn idle_pass_dies_and_leaves_status() {
    let st = state(Duration::from_secs(1), Duration::from_secs(600), None);
    let tv = app_from(&st, "192.168.1.50");
    let local = app_from(&st, "127.0.0.1");
    let (_, s) = start(&tv, "test", true).await;
    let playlist = s["playlist"].as_str().unwrap().to_string();
    let keepalive = s["keepalive"].as_str().unwrap().to_string();

    let (code, _, body) = send(&local, get("/status")).await;
    assert_eq!(code, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["passes"].as_array().unwrap().len(), 1);
    // Only a 4 character prefix is shown.
    assert_eq!(v["passes"][0]["prefix"].as_str().unwrap().len(), 4);

    // A keep-alive within the timeout keeps it going.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let ka = Request::post(&keepalive).body(Body::empty()).unwrap();
    assert_eq!(send(&tv, ka).await.0, StatusCode::NO_CONTENT);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(send(&tv, get(&playlist)).await.0, StatusCode::OK);

    // Abandoned: no requests for longer than the timeout.
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(send(&tv, get(&playlist)).await.0, StatusCode::FORBIDDEN);
    let (_, _, body) = send(&local, get("/status")).await;
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(v["passes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn hard_cap_ends_a_busy_pass() {
    let st = state(Duration::from_secs(60), Duration::from_secs(1), None);
    let tv = app_from(&st, "192.168.1.50");
    let (_, s) = start(&tv, "test", true).await;
    let playlist = s["playlist"].as_str().unwrap().to_string();
    for _ in 0..4 {
        assert_eq!(send(&tv, get(&playlist)).await.0, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(send(&tv, get(&playlist)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn status_is_loopback_only() {
    let st = state(Duration::from_secs(60), Duration::from_secs(600), None);
    for from in ["192.168.1.50", "203.0.113.9"] {
        assert_eq!(
            send(&app_from(&st, from), get("/status")).await.0,
            StatusCode::FORBIDDEN
        );
    }
    // IPv4 loopback as a dual-stack listener reports it.
    assert_eq!(
        send(&app_from(&st, "::ffff:127.0.0.1"), get("/status"))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn outside_check_needs_a_public_source_and_works_once() {
    let check = OutsideCheck {
        token: "t0ken".into(),
        own_public: Some("203.0.113.9".parse().unwrap()),
        hairpin_nonce: "n0nce".into(),
    };
    let st = state(
        Duration::from_secs(60),
        Duration::from_secs(600),
        Some(check),
    );
    let ping = |from: &str| {
        let app = app_from(&st, from);
        async move {
            let (code, _, b) = send(&app, get("/ping?token=t0ken")).await;
            (code, serde_json::from_slice::<serde_json::Value>(&b).ok())
        }
    };
    assert_eq!(
        send(&app_from(&st, "198.51.100.7"), get("/ping?token=wrong"))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    // From the home Wi-Fi, and looped back through the home's own address: not outside, token kept.
    for from in ["192.168.1.20", "203.0.113.9"] {
        let (code, v) = ping(from).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(v.unwrap()["outside"], false, "{from}");
    }
    let (_, v) = ping("198.51.100.7").await;
    assert_eq!(v.unwrap()["outside"], true);
    // One-time: used up.
    assert_eq!(ping("198.51.100.7").await.0, StatusCode::FORBIDDEN);

    let app = app_from(&st, "192.168.1.20");
    let (code, _, b) = send(&app, get("/hairpin?nonce=n0nce")).await;
    assert_eq!((code, b.as_slice()), (StatusCode::OK, b"n0nce".as_slice()));
    assert_eq!(
        send(&app, get("/hairpin?nonce=x")).await.0,
        StatusCode::NOT_FOUND
    );
}
