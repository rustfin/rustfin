// Starts the trial server. Settings come from environment variables; see the folder's README.
use std::path::PathBuf;
use std::time::Duration;

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let media_dir = root.join("media");
    let idle: u64 = env_or("TRIAL_IDLE_SECS", "60")
        .parse()
        .expect("TRIAL_IDLE_SECS");
    // Loopback by default. For a device session, set TRIAL_ADDR=0.0.0.0:8740 on a trusted network.
    let addr = env_or("TRIAL_ADDR", "127.0.0.1:8740");

    eprintln!(
        "making test videos in {} (first run only)",
        media_dir.display()
    );
    trial_playback::media::ensure_videos(&media_dir, 150)?;
    let state = trial_playback::AppState::new(trial_playback::Config {
        work_dir: media_dir.join("work"),
        media_dir,
        subs_dir: root.join("subs"),
        web_dir: root.join("web"),
        fonts_dir: root.join("web/lib/fonts"),
        idle: Duration::from_secs(idle),
    })?;
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("listening on http://{addr} (pass idle expiry {idle}s)");
    axum::serve(listener, trial_playback::app(state)).await
}
