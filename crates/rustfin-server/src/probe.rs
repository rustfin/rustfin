//! What is in a video file: asking ffprobe, and keeping what the server needs of its answer.

use std::{fs::File, process::Stdio, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::{io::AsyncReadExt, time::timeout};

use crate::{
    ffmpeg::{Ffmpeg, Program},
    languages,
};

/// How long one file may take. Then it is broken, and the next one gets its turn.
pub const LONGEST: Duration = Duration::from_secs(30);
/// A 4K film needs less than a quarter of it.
const MEMORY: u64 = 256 * 1024 * 1024;
/// How much of an answer is read. That of a film is a few thousand bytes.
const MOST_SAID: u64 = 4 * 1024 * 1024;
/// More than any film has, of each kind. They are read again for every list the film is in.
const MOST_TRACKS: usize = 200;
const LONGEST_TEXT: usize = 200;
const WANTED: &str = "format=format_name,duration\
    :stream=index,codec_type,codec_name,profile,level,width,height,pix_fmt,field_order,avg_frame_rate,\
r_frame_rate,sample_aspect_ratio,color_transfer,color_primaries,color_space,channels\
    :stream_disposition=default,forced,attached_pic,comment,hearing_impaired,visual_impaired\
    :stream_tags=language,title,name\
    :stream_side_data=rotation,dv_profile";

/// What was found in a file.
pub struct Inside {
    pub container: String,
    pub duration_ms: Option<i64>,
    pub tracks: Box<Tracks>,
}

/// Why a file can't be played, for `files.broken`. Never rename one: old rows have it.
#[derive(Clone, Copy, Debug, PartialEq, sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
pub enum Broken {
    /// The server may not read it.
    NoAccess,
    /// It is no film, or only a part of one.
    Unreadable,
    /// Looking into it doesn't end.
    TooSlow,
}

/// Looks into a film from `titles::open_path`. None: ffprobe is missing or doesn't start, which says nothing
/// about the film.
pub async fn look_into(
    ffmpeg: &Ffmpeg,
    film: File,
    longest: Duration,
) -> Option<Result<Inside, Broken>> {
    let mut command = ffmpeg.command(Program::Ffprobe, film, MEMORY, &[]).ok()?;
    command
        .args(["-v", "quiet", "-print_format", "json=compact=1"])
        .args(["-show_entries", WANTED])
        .stdout(Stdio::piped());
    // Ends it too, also when this is dropped.
    let mut ffprobe = command.spawn().ok()?;
    drop(command);
    let mut said = Vec::new();
    let answer = async {
        let output = ffprobe.stdout.take()?;
        output.take(MOST_SAID).read_to_end(&mut said).await.ok()?;
        // When it said more, it can't get rid of that, and fails.
        ffprobe.wait().await.ok().filter(|status| status.success())
    };
    let Ok(answer) = timeout(longest, answer).await else {
        return Some(Err(Broken::TooSlow));
    };
    let inside = answer.and_then(|_| read(&said));
    Some(inside.ok_or(Broken::Unreadable))
}

#[derive(Deserialize)]
struct Said {
    format: Format,
    #[serde(default)]
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    duration: Option<String>,
}

/// Of a picture, sound or subtitles, whatever each has.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    index: u32,
    codec_type: String,
    codec_name: Option<String>,
    profile: Option<String>,
    level: Option<i32>,
    width: u32,
    height: u32,
    pix_fmt: Option<String>,
    field_order: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    sample_aspect_ratio: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    color_space: Option<String>,
    channels: u32,
    disposition: Disposition,
    tags: Tags,
    side_data_list: Vec<SideData>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Disposition {
    default: u8,
    forced: u8,
    attached_pic: u8,
    comment: u8,
    hearing_impaired: u8,
    visual_impaired: u8,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tags {
    language: Option<String>,
    title: Option<String>,
    /// The title in an MP4.
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SideData {
    rotation: Option<i32>,
    dv_profile: Option<u8>,
}

/// None: there is nothing in it to see or hear.
fn read(said: &[u8]) -> Option<Inside> {
    let said: Said = serde_json::from_slice(said).ok()?;
    let mut tracks = Tracks::default();
    let mut best = (false, false);
    for stream in said.streams {
        let is_default = stream.disposition.default == 1;
        let codec = short(stream.codec_name).unwrap_or_else(|| "unknown".to_owned());
        let language = short(stream.tags.language).filter(|language| language != "und");
        let title = short(stream.tags.title.or(stream.tags.name));
        // A cover doesn't always say that it is one. Only when there is nothing else, it can be an old camera's film.
        let is_moving = !["mjpeg", "png", "bmp", "gif", "webp"].contains(&&*codec);
        let rank = (is_moving, is_default);
        match &*stream.codec_type {
            // The first, or the first that the file itself prefers.
            "video"
                if stream.disposition.attached_pic == 0
                    && (tracks.video.is_none() || rank > best) =>
            {
                best = rank;
                let find = |what: fn(&SideData) -> Option<i32>| {
                    stream.side_data_list.iter().find_map(what)
                };
                // ffprobe counts the other way round.
                let turned = -find(|data| data.rotation).unwrap_or(0).clamp(-360, 360);
                let quarters = (f64::from(turned.rem_euclid(360)) / 90.0).round() as u16 % 4;
                tracks.video = Some(Video {
                    index: stream.index,
                    codec,
                    profile: short(stream.profile),
                    level: stream.level.filter(|level| *level > 0),
                    width: stream.width,
                    height: stream.height,
                    pixel_format: short(stream.pix_fmt),
                    is_interlaced: matches!(
                        stream.field_order.as_deref(),
                        Some("tt" | "bb" | "tb" | "bt")
                    ),
                    frames_per_second: rate(stream.avg_frame_rate.as_deref())
                        .or_else(|| rate(stream.r_frame_rate.as_deref())),
                    rotation: quarters * 90,
                    pixel_shape: short(stream.sample_aspect_ratio),
                    color_transfer: short(stream.color_transfer),
                    color_primaries: short(stream.color_primaries),
                    color_space: short(stream.color_space),
                    dolby_vision_profile: find(|data| data.dv_profile.map(i32::from))
                        .and_then(|profile| u8::try_from(profile).ok()),
                });
            }
            "audio" if tracks.audio.len() < MOST_TRACKS => tracks.audio.push(Audio {
                index: stream.index,
                codec,
                profile: short(stream.profile),
                channels: stream.channels,
                language,
                title,
                is_default,
                is_commentary: stream.disposition.comment == 1,
                is_description: stream.disposition.visual_impaired == 1,
            }),
            "subtitle" if tracks.subtitles.len() < MOST_TRACKS => {
                tracks.subtitles.push(Subtitles {
                    index: stream.index,
                    codec,
                    language,
                    title,
                    is_default,
                    is_forced: stream.disposition.forced == 1,
                    is_for_deaf: stream.disposition.hearing_impaired == 1,
                });
            }
            _ => {}
        }
    }
    if tracks.video.is_none() && tracks.audio.is_empty() {
        return None;
    }
    let seconds: Option<f64> = said.format.duration.and_then(|text| text.parse().ok());
    let duration_ms = seconds.map(|seconds| (seconds * 1000.0).round() as i64);
    Some(Inside {
        container: short(Some(said.format.format_name))?,
        duration_ms: duration_ms.filter(|duration| *duration > 0),
        tracks: tracks.into(),
    })
}

/// The file can say anything here.
fn short(text: Option<String>) -> Option<String> {
    let text: String = text?.chars().take(LONGEST_TEXT).collect();
    Some(text).filter(|text| !text.is_empty())
}

/// From `24000/1001`. None: `0/0`.
fn rate(text: Option<&str>) -> Option<f64> {
    let (count, seconds) = text?.split_once('/')?;
    let rate = count.parse::<f64>().ok()? / seconds.parse::<f64>().ok()?;
    Some(rate).filter(|rate| rate.is_finite() && *rate > 0.0)
}

/// What `files.tracks` holds, as JSON. Never remove or rename a field: old rows have it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tracks {
    /// The film itself, not a cover picture. None: only sound.
    pub video: Option<Video>,
    /// In the order of the file.
    pub audio: Vec<Audio>,
    pub subtitles: Vec<Subtitles>,
}

impl Tracks {
    /// From `files.tracks`. Without any when that has nothing, or something else.
    pub fn read(tracks: Option<&str>) -> Self {
        let tracks = tracks.and_then(|tracks| serde_json::from_str(tracks).ok());
        tracks.unwrap_or_default()
    }

    /// The main one: the first that the file itself prefers, or else the first. `files.sound_ms` is about it. Which
    /// one is heard is said by `playbacks.sound`.
    pub fn sound(&self) -> Option<&Audio> {
        let preferred = self.audio.iter().find(|sound| sound.is_default);
        preferred.or(self.audio.first())
    }

    pub fn is_main(&self, index: u32) -> bool {
        self.sound().is_some_and(|main| main.index == index)
    }

    /// The one that is heard when a playback session has this number: the main one, if there is no such number since
    /// the file was replaced by another version.
    pub fn heard(&self, index: Option<u32>) -> Option<&Audio> {
        self.numbered(index?).or(self.sound())
    }

    /// The sound with this number in the file.
    pub fn numbered(&self, index: u32) -> Option<&Audio> {
        self.audio.iter().find(|sound| sound.index == index)
    }
}

/// Names and numbers as ffprobe gives them, except where it says otherwise.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Video {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `h264` or `hevc`.
    pub codec: String,
    /// Such as `High` or `Main 10`.
    pub profile: Option<String>,
    /// H.264 level 4.1 is 41. HEVC level 4.1 is 123.
    pub level: Option<i32>,
    pub width: u32,
    pub height: u32,
    /// Such as `yuv420p` or `yuv420p10le`.
    pub pixel_format: Option<String>,
    pub is_interlaced: bool,
    pub frames_per_second: Option<f64>,
    /// How far to turn it clockwise to see it upright: 0, 90, 180 or 270.
    pub rotation: u16,
    /// The shape of one pixel, such as `1:1` or `64:45`.
    pub pixel_shape: Option<String>,
    /// `color_transfer`, such as `bt709`, `smpte2084` or `arib-std-b67`. The last two are HDR.
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub color_space: Option<String>,
    pub dolby_vision_profile: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Audio {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `aac`, `mp3`, `ac3` or `dts`.
    pub codec: String,
    pub profile: Option<String>,
    pub channels: u32,
    /// Such as `eng`.
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    /// The file marks it as one. Its title can say so too: ask `is_commentary()`.
    pub is_commentary: bool,
    /// The same for one that also says what is to be seen, for people who can't see it: ask `is_extra()`.
    pub is_description: bool,
}

impl Audio {
    /// As `Intl.DisplayNames` in a browser takes it. None: unknown.
    pub fn language(&self) -> Option<String> {
        self.language.as_deref().and_then(languages::read)
    }

    /// People talk about the film in it.
    pub fn is_commentary(&self) -> bool {
        self.is_commentary || says(self.title.as_deref(), "commentary")
    }

    /// Only for those who ask for it: a commentary, or a description for people who can't see the film.
    pub fn is_extra(&self) -> bool {
        let title = self.title.as_deref();
        self.is_commentary()
            || self.is_description
            || says(title, "audio description")
            || says(title, "descriptive")
            // In small letters it is a word.
            || words(title).any(|word| word == "AD")
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Subtitles {
    /// The number of the stream in the file.
    pub index: u32,
    /// Such as `subrip`, `ass` or `hdmv_pgs_subtitle`.
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_default: bool,
    /// The file marks them so. Their title can say so too: ask `is_forced()`.
    pub is_forced: bool,
    /// The same: ask `is_for_deaf()`.
    pub is_for_deaf: bool,
}

impl Subtitles {
    /// Only for what someone who understands the sound can't.
    pub fn is_forced(&self) -> bool {
        let mut before = "";
        self.is_forced
            || words(self.title.as_deref()).any(|word| {
                // "Non-forced" are all the others.
                let is_not = ["non", "not"]
                    .iter()
                    .any(|no| before.eq_ignore_ascii_case(no));
                before = word;
                !is_not && word.eq_ignore_ascii_case("forced")
            })
    }

    /// They also say what else is to be heard, for the hard of hearing.
    pub fn is_for_deaf(&self) -> bool {
        let title = self.title.as_deref();
        self.is_for_deaf
            || words(title).any(|word| ["cc", "sdh"].contains(&&*word.to_ascii_lowercase()))
    }
}

/// Of a title, without what is between them, so that "cc" is in "English [CC]" and not in "Accents".
fn words(title: Option<&str>) -> impl Iterator<Item = &str> {
    let title = title.unwrap_or_default();
    title.split(|c: char| !c.is_alphanumeric())
}

fn says(title: Option<&str>, word: &str) -> bool {
    title.is_some_and(|title| title.to_lowercase().contains(word))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use serde_json::json;

    use super::*;
    use crate::{
        settings::Http,
        testing::{self, run_ffmpeg},
    };

    async fn found(folder: &Path, ffmpeg: &Path) -> Ffmpeg {
        let mut settings = testing::settings(folder, &Http::default());
        settings.ffmpeg_path = Some(ffmpeg.to_owned());
        let ffmpeg = Ffmpeg::find(&settings).await;
        assert_eq!(ffmpeg.problem(), None);
        ffmpeg
    }

    #[tokio::test]
    #[rustfmt::skip]
    async fn the_tracks_of_a_film_are_what_was_put_in_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
        let ffmpeg = found(folder.path(), &testing::ffmpeg()).await;
        fs::write(path("words.srt"), "1\n00:00:00,000 --> 00:00:01,000\nHello\n").unwrap();
        run_ffmpeg(&["-f", "lavfi", "-i", "color=red:s=64x64", "-frames:v", "1", &path("cover.jpg")]);
        // The cover comes first.
        run_ffmpeg(&[
            "-i", &path("cover.jpg"), "-f", "lavfi", "-i", "testsrc2=s=720x576:r=25:d=2",
            "-f", "lavfi", "-i", "sine=d=2", "-i", &path("words.srt"),
            "-map", "0", "-map", "1", "-map", "2", "-map", "2", "-map", "3",
            "-c:v:0", "copy", "-disposition:v:0", "attached_pic",
            "-filter:v:1", "setfield=tff,setsar=64/45", "-c:v:1", "libx264", "-preset", "ultrafast", "-flags:v:1", "+ildct+ilme",
            "-profile:v:1", "main", "-level:v:1", "4.1", "-pix_fmt:v:1", "yuv420p",
            "-c:a:0", "aac", "-ac:a:0", "2", "-c:a:1", "ac3", "-ac:a:1", "6", "-c:s", "mov_text",
            "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=deu", "-metadata:s:a:1", "title=Ton",
            "-disposition:a:0", "0", "-disposition:a:1", "default", "-disposition:s:0", "forced", &path("film.mp4"),
        ]);
        let look = async |name: &str| {
            let film = File::open(path(name)).unwrap();
            look_into(&ffmpeg, film, LONGEST).await.unwrap()
        };
        let film = look("film.mp4").await.ok().unwrap();
        assert_eq!(film.container, "mov,mp4,m4a,3gp,3g2,mj2");
        assert_eq!(film.duration_ms, Some(2000));
        let video = film.tracks.video.unwrap();
        assert_eq!((video.codec.as_str(), video.profile.as_deref(), video.level), ("h264", Some("Main"), Some(41)));
        assert_eq!((video.width, video.height, video.is_interlaced), (720, 576, true));
        assert_eq!((video.pixel_shape.as_deref(), video.frames_per_second), (Some("64:45"), Some(25.0)));
        assert_eq!((video.pixel_format.as_deref(), video.rotation), (Some("yuv420p"), 0));
        let audio: Vec<_> = film.tracks.audio.iter()
            .map(|is| (&*is.codec, is.channels, is.language.as_deref(), is.title.as_deref(), is.is_default)).collect();
        assert_eq!(audio, [
            ("aac", 2, Some("eng"), None, false), ("ac3", 6, Some("deu"), Some("Ton"), true),
        ]);
        let subtitles = &film.tracks.subtitles[0];
        assert_eq!((&*subtitles.codec, subtitles.is_forced), ("mov_text", true));

        // Held upright: a quarter to the left in the file has to be turned a quarter to the left.
        run_ffmpeg(&["-display_rotation", "90", "-i", &path("film.mp4"), "-map", "0:V", "-c", "copy", &path("phone.mp4")]);
        assert_eq!(look("phone.mp4").await.ok().unwrap().tracks.video.unwrap().rotation, 270);
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24000/1001:d=1,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc", "-f", "lavfi", "-i", "sine=d=1",
            "-metadata:s:a:0", "title=\"Ton\" {1}\\", "-c:v", "libx265", "-x265-params", "log-level=none",
            "-pix_fmt", "yuv420p10le", &path("hdr.mkv"),
        ]);
        let hdr = look("hdr.mkv").await.ok().unwrap();
        assert_eq!(hdr.container, "matroska,webm");
        assert_eq!(hdr.tracks.audio[0].title.as_deref(), Some("\"Ton\" {1}\\"));
        let video = hdr.tracks.video.unwrap();
        assert_eq!((&*video.codec, video.profile.as_deref(), video.pixel_format.as_deref()), ("hevc", Some("Main 10"), Some("yuv420p10le")));
        assert_eq!((video.color_transfer.as_deref(), video.color_primaries.as_deref(), video.color_space.as_deref()),
            (Some("smpte2084"), Some("bt2020"), Some("bt2020nc")));
        assert!((video.frames_per_second.unwrap() - 23.976).abs() < 0.001);
        run_ffmpeg(&[
            "-i", &path("film.mp4"), "-map", "0:a", "-map", "0:a:0", "-map", "0:a:0", "-map", "0:s", "-map", "0:s", "-map", "0:s", "-map", "0:s",
            "-map", "0:s", "-c:a", "copy", "-c:s", "srt",
            "-disposition:a:1", "comment", "-metadata:s:a:2", "title=The Director's COMMENTARY",
            "-disposition:a:3", "visual_impaired",
            "-disposition:s:0", "forced", "-disposition:s:1", "hearing_impaired",
            "-disposition:s:2", "0", "-metadata:s:s:2", "title=English (Forced)",
            "-disposition:s:3", "0", "-metadata:s:s:3", "title=Accents, Non-Forced",
            "-disposition:s:4", "0", "-metadata:s:s:4", "title=English [CC]", &path("marks.mkv"),
        ]);
        let marks = look("marks.mkv").await.ok().unwrap().tracks;
        let is_commentary: Vec<_> = marks.audio.iter().map(Audio::is_commentary).collect();
        let is_for_deaf: Vec<_> = marks.subtitles.iter().map(Subtitles::is_for_deaf).collect();
        assert_eq!(is_commentary, [false, true, true, false]);
        assert_eq!(is_for_deaf, [false, true, false, false, true]);
        let is_forced: Vec<_> = marks.subtitles.iter().map(Subtitles::is_forced).collect();
        assert_eq!(is_forced, [true, false, true, false, false]);
        let is_extra: Vec<_> = marks.audio.iter().map(Audio::is_extra).collect();
        assert_eq!(is_extra, [false, true, true, true]);
        run_ffmpeg(&["-i", &path("film.mp4"), "-map", "0:a:0", "-c", "copy", &path("sound.m4v")]);
        let sound = look("sound.m4v").await.ok().unwrap().tracks;
        assert_eq!((sound.video.is_none(), sound.audio.len()), (true, 1));

        // Cut off, text, a playlist that names a film, and nothing at all.
        let whole = fs::read(path("film.mp4")).unwrap();
        for (name, bytes) in [
            ("cut.mp4", &whole[..whole.len() / 2]), ("text.mkv", b"no film"),
            ("list.mp4", b"ffconcat version 1.0\nfile film.mp4\n"), ("empty.mkv", b""),
        ] {
            fs::write(path(name), bytes).unwrap();
            assert_eq!(look(name).await.err(), Some(Broken::Unreadable), "{name}");
        }
    }

    /// As with a film that ffprobe can't get through: this one says anything for ever, or nothing.
    #[tokio::test]
    async fn one_that_never_ends_is_ended() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let real = testing::ffmpeg();
        std::os::unix::fs::symlink(&real, path("ffmpeg")).unwrap();
        fs::write(path("film"), "film").unwrap();
        let real = real.with_file_name("ffprobe");
        let answer = |script: &str| {
            let script = format!(
                "#!/bin/sh\n[ \"$1\" != -version ] || exec {} -version\n{script}\n",
                real.display()
            );
            fs::write(path("ffprobe"), script).unwrap();
            let all = fs::Permissions::from_mode(0o755);
            fs::set_permissions(path("ffprobe"), all).unwrap();
        };
        answer("");
        let ffmpeg = found(folder.path(), &path("ffmpeg")).await;
        let look = async |longest| {
            let film = File::open(path("film")).unwrap();
            look_into(&ffmpeg, film, longest).await.map(Result::err)
        };
        answer(&format!(
            "echo $$ >{}\nexec /bin/sleep 1000",
            path("id").display()
        ));
        // More than once only if the machine is so busy that it hasn't even begun.
        while !path("id").exists() {
            assert_eq!(
                look(Duration::from_secs(1)).await,
                Some(Some(Broken::TooSlow))
            );
        }
        let id = fs::read_to_string(path("id")).unwrap();
        // It is gone, and not only forgotten. A test that hangs here has failed.
        while Path::new("/proc").join(id.trim()).exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // If all of that were read, this would never end.
        answer(
            "while :; do echo '{\"format\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}'; done",
        );
        assert_eq!(
            look(Duration::from_secs(1000)).await,
            Some(Some(Broken::Unreadable))
        );
        // More than any film has. The format says how much memory it got, in KiB.
        let stream = |kind| json!({"codec_type": kind, "tags": {"title": "a".repeat(1000)}});
        let streams: Vec<_> = ["audio", "subtitle"]
            .into_iter()
            .flat_map(|kind| vec![stream(kind); 300])
            .collect();
        let said = json!({"format": {"format_name": "MEMORY"}, "streams": streams}).to_string();
        fs::write(path("said"), said).unwrap();
        let said = path("said").display().to_string();
        answer(&format!("/bin/sed \"s/MEMORY/$(ulimit -d)/\" {said}"));
        let film = File::open(path("film")).unwrap();
        let film = look_into(&ffmpeg, film, Duration::from_secs(1000)).await;
        let Inside {
            container, tracks, ..
        } = film.unwrap().ok().unwrap();
        assert_eq!(container, (256 * 1024).to_string());
        assert_eq!((tracks.audio.len(), tracks.subtitles.len()), (200, 200));
        assert_eq!(tracks.audio[0].title, Some("a".repeat(200)));

        // One that doesn't start says nothing about the film.
        fs::remove_file(path("ffprobe")).unwrap();
        assert_eq!(look(LONGEST).await, None);
        assert!(
            look_into(&Ffmpeg::none(), File::open(path("film")).unwrap(), LONGEST)
                .await
                .is_none()
        );
    }
}
