// On-demand HLS, taken from the trial 1 prototype without subtitle burn-in: one FFmpeg per pass, restarted on a far seek.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

/// Segment length in seconds.
pub const SEG: f64 = 4.0;
/// A request this many segments past FFmpeg's output waits instead of restarting FFmpeg.
const LOOKAHEAD: u32 = 3;
const WAIT_LIMIT: Duration = Duration::from_secs(30);

pub fn segment_count(duration: f64) -> u32 {
    (duration / SEG).ceil() as u32
}

/// The full VOD playlist, written before any segment exists. Segment URLs are relative, so they
/// keep the video pass that sits in the playlist's own path. A pass in the query string would be
/// lost: relative URL resolution (RFC 3986 section 5.2.2) never carries the base's query over.
pub fn playlist(duration: f64) -> String {
    let n = segment_count(duration);
    let mut s = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n",
        SEG.ceil() as u32
    );
    for i in 0..n {
        let len = (duration - i as f64 * SEG).min(SEG);
        s.push_str(&format!("#EXTINF:{len:.3},\n{i}.ts\n"));
    }
    s.push_str("#EXT-X-ENDLIST\n");
    s
}

struct Job {
    start: u32,
    child: Child,
}

pub struct Transcoder {
    input: PathBuf,
    dir: PathBuf,
    duration: f64,
    job: tokio::sync::Mutex<Option<Job>>,
}

#[derive(Debug)]
pub enum SegError {
    NotFound,
    /// The viewer seeked away while this request waited.
    Superseded,
    Ffmpeg(String),
}

impl Transcoder {
    pub fn new(input: PathBuf, dir: PathBuf, duration: f64) -> Self {
        Self {
            input,
            dir,
            duration,
            job: tokio::sync::Mutex::new(None),
        }
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    fn seg_path(&self, n: u32) -> PathBuf {
        self.dir.join(format!("seg_{n}.ts"))
    }

    fn first_missing(&self, from: u32) -> u32 {
        let mut k = from;
        while self.seg_path(k).exists() {
            k += 1;
        }
        k
    }

    /// Returns the path of segment `n`, starting or restarting FFmpeg when needed.
    pub async fn segment(&self, n: u32) -> Result<PathBuf, SegError> {
        if n >= segment_count(self.duration) {
            return Err(SegError::NotFound);
        }
        let path = self.seg_path(n);
        if path.exists() {
            return Ok(path);
        }
        {
            let mut job = self.job.lock().await;
            let restart = match job.as_mut() {
                None => true,
                Some(j) => {
                    let finished = matches!(j.child.try_wait(), Ok(Some(_)));
                    let covered = n >= j.start && n <= self.first_missing(j.start) + LOOKAHEAD;
                    finished || !covered
                }
            };
            if restart {
                if let Some(mut old) = job.take() {
                    let _ = old.child.kill().await;
                }
                *job = Some(self.spawn(n)?);
            }
        }
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            if path.exists() {
                return Ok(path);
            }
            if Instant::now() > deadline {
                return Err(SegError::Ffmpeg(format!("segment {n} not ready in time")));
            }
            {
                let mut job = self.job.lock().await;
                match job.as_mut() {
                    Some(j) if j.start <= n => {
                        if let Ok(Some(status)) = j.child.try_wait()
                            && !path.exists()
                        {
                            return Err(SegError::Ffmpeg(format!("ffmpeg exited: {status}")));
                        }
                    }
                    _ => return Err(SegError::Superseded),
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn spawn(&self, n: u32) -> Result<Job, SegError> {
        let start = n as f64 * SEG;
        let mut cmd = Command::new("ffmpeg");
        // Same settings as trial 1: -ss before -i with -copyts keeps restarted segments on the
        // source's timeline; keyframes forced every SEG seconds from where this run started.
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(["-ss", &format!("{start:.3}"), "-copyts", "-i"])
            .arg(&self.input)
            .args(["-map", "0:v:0", "-map", "0:a:0"])
            .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"])
            .args(["-pix_fmt", "yuv420p", "-profile:v", "high", "-level", "4.0"])
            .args(["-force_key_frames", &format!("expr:gte(t,n_forced*{SEG})")])
            .args(["-c:a", "aac", "-b:a", "128k", "-ac", "2"])
            .args([
                "-f",
                "hls",
                "-hls_time",
                &SEG.to_string(),
                "-hls_list_size",
                "0",
            ])
            .args([
                "-hls_segment_type",
                "mpegts",
                "-start_number",
                &n.to_string(),
            ])
            .args([
                "-hls_flags",
                "temp_file+independent_segments",
                "-hls_segment_filename",
            ])
            .arg(self.dir.join("seg_%d.ts"))
            .arg(self.dir.join("ffmpeg.m3u8"))
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        std::fs::create_dir_all(&self.dir).map_err(|e| SegError::Ffmpeg(e.to_string()))?;
        let child = cmd.spawn().map_err(|e| SegError::Ffmpeg(e.to_string()))?;
        Ok(Job { start: n, child })
    }

    /// Stops FFmpeg and deletes this pass's segments.
    pub async fn stop(&self) {
        if let Some(mut j) = self.job.lock().await.take() {
            let _ = j.child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn dir_for(work: &Path, id: &str) -> PathBuf {
    work.join(id)
}
