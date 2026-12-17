// Video pass and seeking tests: run the real server on a short generated video, fetch like a Cast device.
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const SECS: u32 = 30;

fn media_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("media-{SECS}s"));
        trial_playback::media::ensure_videos(&dir, SECS).expect("ffmpeg makes test videos");
        dir
    })
    .clone()
}

async fn start(idle: Duration) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let media = media_dir();
    let state = trial_playback::AppState::new(trial_playback::Config {
        work_dir: PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("work-{}", rand::random::<u32>())),
        media_dir: media,
        subs_dir: root.join("subs"),
        web_dir: root.join("web"),
        fonts_dir: root.join("web/lib/fonts"),
        idle,
    })
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, trial_playback::app(state)).await });
    format!("http://{addr}")
}

const COOKIE: &str = "trial_user=demo";

async fn new_session(base: &str, video: &str) -> serde_json::Value {
    reqwest::Client::new()
        .post(format!("{base}/api/session"))
        .header("cookie", COOKIE)
        .json(&serde_json::json!({ "video": video }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn status(url: String) -> u16 {
    // No cookie and no cookie store: the way a Chromecast or AirPlay receiver fetches.
    reqwest::get(url).await.unwrap().status().as_u16()
}

async fn ffmpeg_pid(base: &str) -> Option<u64> {
    let v: serde_json::Value = reqwest::get(format!("{base}/api/debug"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["sessions"][0]["ffmpeg_pid"].as_u64()
}

#[tokio::test]
async fn media_urls_work_without_cookies_and_die_with_the_session() {
    let base = start(Duration::from_secs(60)).await;
    let c = reqwest::Client::new();
    let no_sign_in = c
        .post(format!("{base}/api/session"))
        .json(&serde_json::json!({ "video": "h264" }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_sign_in.status(), 401, "session API needs the sign-in");

    let s = new_session(&base, "h264").await;
    let playlist = format!("{base}{}", s["playlist"].as_str().unwrap());
    let seg = playlist.replace("index.m3u8", "0.ts");
    assert_eq!(status(playlist.clone()).await, 200);
    let r = reqwest::get(&seg).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "video/mp2t");
    assert_eq!(r.headers()["access-control-allow-origin"], "*");
    assert!(r.bytes().await.unwrap().len() > 10_000);

    // The pass is bound to one video.
    assert_eq!(status(playlist.replace("/h264/", "/hevc10/")).await, 403);
    // A made-up pass is refused.
    assert_eq!(
        status(playlist.replace(s["pass"].as_str().unwrap(), "00ff")).await,
        403
    );

    let pid = ffmpeg_pid(&base).await;
    let ended = c
        .delete(format!(
            "{base}/api/session/{}",
            s["session"].as_str().unwrap()
        ))
        .header("cookie", COOKIE)
        .send()
        .await
        .unwrap();
    assert_eq!(ended.status(), 204);
    assert_eq!(status(playlist).await, 403);
    assert_eq!(status(seg).await, 403);
    if let Some(pid) = pid {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "ffmpeg {pid} still running after the session ended"
        );
    }
}

#[tokio::test]
async fn pass_survives_a_long_pause_with_keepalive_then_expires_when_idle() {
    let base = start(Duration::from_millis(1000)).await;
    let s = new_session(&base, "ac3").await;
    let playlist = format!("{base}{}", s["playlist"].as_str().unwrap());
    let keepalive = format!("{base}{}", s["keepalive"].as_str().unwrap());
    let c = reqwest::Client::new();
    // A "pause" three times longer than the idle limit, with a keep-alive every 400 ms.
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(c.post(&keepalive).send().await.unwrap().status(), 204);
    }
    assert_eq!(status(playlist.clone()).await, 200);
    // Abandoned: no requests at all.
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(status(playlist).await, 403);
    assert_eq!(c.post(&keepalive).send().await.unwrap().status(), 403);
}

fn probe_start(bytes: &[u8]) -> f64 {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("probe-{}.ts", rand::random::<u32>()));
    std::fs::write(&path, bytes).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=start_time",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    // ffprobe prints the stream once under its program and once on its own; take the first.
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().unwrap().trim().parse().unwrap()
}

#[tokio::test]
async fn far_seek_restarts_ffmpeg_and_its_segments_line_up_with_the_first_run() {
    let base = start(Duration::from_secs(60)).await;
    let s = new_session(&base, "hevc10").await;
    let playlist = format!("{base}{}", s["playlist"].as_str().unwrap());
    let get = |n: u32| {
        let url = playlist.replace("index.m3u8", &format!("{n}.ts"));
        async move {
            let r = reqwest::get(url).await.unwrap();
            assert_eq!(r.status(), 200);
            r.bytes().await.unwrap()
        }
    };
    let first = get(0).await;
    let pid_before = ffmpeg_pid(&base).await;
    // Segment 5 (20 s) is far past FFmpeg's output right after segment 0, so FFmpeg restarts
    // there. The new run's segments must still sit on the source's timeline, the first one and
    // the ones after it.
    for (n, want) in [(5, 20.0), (6, 24.0)] {
        let gap = probe_start(&get(n).await) - probe_start(&first);
        assert!(
            (gap - want).abs() < 0.1,
            "segment {n} starts {gap:.3}s after segment 0, wanted {want}"
        );
    }
    let v: serde_json::Value = reqwest::get(format!("{base}/api/debug"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let kinds: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["start", "seek"]);
    if let Some(pid) = pid_before {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "old ffmpeg {pid} kept running after a far seek"
        );
    }
}
