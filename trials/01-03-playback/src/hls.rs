// On-demand HLS: one FFmpeg per playback session, restarted at the asked-for segment on a far seek.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::{Child, Command};

/// Segment length in seconds. Short segments make a seek start faster; 4 s is a common middle.
pub const SEG: f64 = 4.0;
/// A request this many segments past FFmpeg's current output waits for it instead of restarting:
/// FFmpeg runs faster than real time, so a near-ahead segment is only moments away.
const LOOKAHEAD: u32 = 3;
const WAIT_LIMIT: Duration = Duration::from_secs(30);

pub fn segment_count(duration: f64) -> u32 {
    (duration / SEG).ceil() as u32
}

/// The full VOD playlist, written before any segment exists, so the player sees the whole
/// timeline and can seek anywhere. Segment URLs are relative, so they keep the video pass that
/// sits in the playlist's own path.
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

#[derive(Clone, Serialize)]
pub struct SeekEvent {
    pub video: String,
    pub burn: bool,
    /// "start" for the first FFmpeg of a session, "seek" for a restart at a far segment.
    pub kind: &'static str,
    pub segment: u32,
    /// From the restart to the asked-for segment being ready on disk.
    pub ms: u128,
}

struct Job {
    start: u32,
    child: Child,
    started: Instant,
    kind: &'static str,
    reported: bool,
}

pub struct Transcoder {
    pub video: String,
    input: PathBuf,
    dir: PathBuf,
    duration: f64,
    /// (subtitle file, fonts folder) when subtitles are burned into the picture.
    burn: Option<(PathBuf, PathBuf)>,
    job: tokio::sync::Mutex<Option<Job>>,
    events: Arc<Mutex<Vec<SeekEvent>>>,
}

#[derive(Debug)]
pub enum SegError {
    NotFound,
    /// The viewer seeked away while this request waited; the player has moved on.
    Superseded,
    Ffmpeg(String),
}

impl Transcoder {
    pub fn new(
        video: &str,
        input: PathBuf,
        dir: PathBuf,
        duration: f64,
        burn: Option<(PathBuf, PathBuf)>,
        events: Arc<Mutex<Vec<SeekEvent>>>,
    ) -> Self {
        Self {
            video: video.to_string(),
            input,
            dir,
            duration,
            burn,
            job: tokio::sync::Mutex::new(None),
            events,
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
                let kind = if job.is_some() { "seek" } else { "start" };
                if let Some(mut old) = job.take() {
                    let _ = old.child.kill().await;
                }
                *job = Some(self.spawn(n, kind)?);
            }
        }
        let deadline = Instant::now() + WAIT_LIMIT;
        loop {
            if path.exists() {
                self.report(n).await;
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

    /// Records how long the first segment of a (re)start took.
    async fn report(&self, n: u32) {
        let mut job = self.job.lock().await;
        if let Some(j) = job.as_mut()
            && j.start == n
            && !j.reported
        {
            j.reported = true;
            self.events.lock().unwrap().push(SeekEvent {
                video: self.video.clone(),
                burn: self.burn.is_some(),
                kind: j.kind,
                segment: n,
                ms: j.started.elapsed().as_millis(),
            });
        }
    }

    fn spawn(&self, n: u32, kind: &'static str) -> Result<Job, SegError> {
        let start = n as f64 * SEG;
        let mut cmd = Command::new("ffmpeg");
        // -ss before -i seeks the input fast; -copyts keeps the source's own timestamps, so a
        // segment made after a restart lines up with one made from the start, and the burn-in
        // filter sees the real time of each frame.
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(["-ss", &format!("{start:.3}"), "-copyts", "-i"])
            .arg(&self.input)
            .args(["-map", "0:v:0", "-map", "0:a:0"]);
        if let Some((subs, fonts)) = &self.burn {
            cmd.args([
                "-vf",
                &format!(
                    "ass=filename='{}':fontsdir='{}'",
                    subs.display(),
                    fonts.display()
                ),
            ]);
        }
        cmd.args([
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-profile:v",
            "high",
            "-level",
            "4.0",
            // A keyframe every SEG seconds. `t` here counts from where this run started (even
            // with -copyts), and every run starts on a segment boundary, so segments from
            // different restarts all cut at the same places.
            "-force_key_frames",
            &format!("expr:gte(t,n_forced*{SEG})"),
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-ac",
            "2",
            "-f",
            "hls",
            "-hls_time",
            &SEG.to_string(),
            "-hls_list_size",
            "0",
            "-hls_segment_type",
            "mpegts",
            "-start_number",
            &n.to_string(),
            // temp_file: a segment only appears under its real name once it is complete.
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
        Ok(Job {
            start: n,
            child,
            started: Instant::now(),
            kind,
            reported: false,
        })
    }

    /// The running FFmpeg's process id, if any (tests use it to prove FFmpeg was stopped).
    pub async fn pid(&self) -> Option<u32> {
        let mut job = self.job.lock().await;
        let j = job.as_mut()?;
        match j.child.try_wait() {
            Ok(None) => j.child.id(),
            _ => None,
        }
    }

    /// Stops FFmpeg and deletes this session's segments.
    pub async fn stop(&self) {
        if let Some(mut j) = self.job.lock().await.take() {
            let _ = j.child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn dir_for(work: &Path, session: &str) -> PathBuf {
    work.join(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_covers_whole_file_with_short_last_segment() {
        let p = playlist(10.0);
        assert!(p.contains("#EXTINF:4.000,\n0.ts\n"));
        assert!(p.contains("#EXTINF:2.000,\n2.ts\n"));
        assert!(!p.contains("3.ts"));
        assert!(p.ends_with("#EXT-X-ENDLIST\n"));
    }
}
