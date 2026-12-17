// Makes the trial's test videos and WebVTT with FFmpeg: test patterns only, never real media.
use std::path::{Path, PathBuf};
use std::process::Command;

/// The three test files: the id used in URLs and the file it maps to.
/// h264 plays as-is in every browser; hevc10 and ac3 force a conversion.
pub const VIDEOS: [(&str, &str); 3] = [
    ("h264", "h264.mp4"),
    ("hevc10", "hevc10.mp4"),
    ("ac3", "ac3.mkv"),
];

pub fn video_path(media_dir: &Path, id: &str) -> Option<PathBuf> {
    VIDEOS
        .iter()
        .find(|(v, _)| *v == id)
        .map(|(_, f)| media_dir.join(f))
}

/// The picture every test file shares. Pixel checks in the browser tests rely on this layout:
/// - y 0..150: black band with a big running timecode;
/// - y 470..680: flat dark grey band where the subtitles sit, so subtitle colours are easy to find;
/// - y 700..720: a red bar whose length is (time / duration) of the width, so a test can read
///   which moment the shown frame belongs to without OCR.
fn picture_filter(duration: u32) -> String {
    format!(
        "[0:v]drawbox=x=0:y=0:w=iw:h=150:color=black:t=fill,\
         drawbox=x=0:y=470:w=iw:h=210:color=0x202020:t=fill,\
         drawbox=x=0:y=700:w=iw:h=20:color=black:t=fill,\
         drawtext=font=monospace:text='%{{pts\\:hms}}':fontsize=110:fontcolor=white:x=(w-tw)/2:y=20[bg];\
         [bg][2:v]overlay=x='-W+W*t/{duration}':y=700[v]"
    )
}

fn generate(out: &Path, duration: u32, codec_args: &[&str]) -> std::io::Result<()> {
    let d = duration.to_string();
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size=1280x720:rate=30:duration={d}"),
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate=48000:duration={d}"),
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            &format!("color=c=red:size=1280x20:rate=30:duration={d}"),
        ])
        .args(["-filter_complex", &picture_filter(duration)])
        .args(["-map", "[v]", "-map", "1:a", "-t", &d])
        .args(codec_args)
        .arg(out);
    let status = cmd.status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "ffmpeg failed making {}",
            out.display()
        )));
    }
    Ok(())
}

/// Makes any missing test file. A file is only reused when it exists, so delete the folder to
/// change the duration.
pub fn ensure_videos(media_dir: &Path, duration: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(media_dir)?;
    for (id, file) in VIDEOS {
        let out = media_dir.join(file);
        if out.exists() {
            continue;
        }
        let tmp = media_dir.join(format!("tmp-{file}"));
        let args: &[&str] = match id {
            "h264" => &[
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "23",
                "-g",
                "60",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-movflags",
                "+faststart",
            ],
            "hevc10" => &[
                "-c:v",
                "libx265",
                "-preset",
                "fast",
                "-crf",
                "26",
                "-pix_fmt",
                "yuv420p10le",
                "-tag:v",
                "hvc1",
                "-x265-params",
                "log-level=error",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
            ],
            // AC-3 5.1 audio, which most browsers can't play: forces the audio conversion path.
            _ => &[
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-g", "60", "-pix_fmt",
                "yuv420p", "-c:a", "ac3", "-ac", "6", "-b:a", "384k",
            ],
        };
        generate(&tmp, duration, args)?;
        std::fs::rename(&tmp, &out)?;
    }
    Ok(())
}

/// Converts a plain .srt to WebVTT with FFmpeg, the same tool the real server would use.
pub fn srt_to_vtt(srt: &Path, vtt: &Path) -> std::io::Result<()> {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(srt)
        .args(["-f", "webvtt"])
        .arg(vtt)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("ffmpeg failed converting srt"));
    }
    Ok(())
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
