// Makes the one test video with FFmpeg: testsrc2 picture, a big timecode and a sine tone. Never real media.
use std::path::{Path, PathBuf};
use std::process::Command;

/// Makes `test.mp4` in `dir` if it is missing and returns its path. The timecode makes a pause,
/// resume or restart easy to read off a TV across the room.
pub fn ensure_video(dir: &Path, secs: u32) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let out = dir.join(format!("test-{secs}s.mp4"));
    if out.exists() {
        return Ok(out);
    }
    let tmp = dir.join(format!("tmp-test-{secs}s.mp4"));
    let d = secs.to_string();
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args(["-f", "lavfi", "-i", &format!("testsrc2=size=1280x720:rate=30:duration={d}")])
        .args(["-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate=48000:duration={d}")])
        .args([
            "-vf",
            "drawbox=x=0:y=0:w=iw:h=150:color=black:t=fill,\
             drawtext=font=monospace:text='%{pts\\:hms}':fontsize=110:fontcolor=white:x=(w-tw)/2:y=20",
        ])
        .args(["-t", &d, "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-g", "60"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
        .arg(&tmp)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("ffmpeg failed making the test video"));
    }
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Length of a file in seconds, from ffprobe.
pub fn probe_duration(path: &Path) -> std::io::Result<f64> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| std::io::Error::other(format!("no duration for {}", path.display())))
}
