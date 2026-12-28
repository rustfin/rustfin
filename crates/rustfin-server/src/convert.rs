//! Converting films while they are watched: where each is cut in parts, how FFmpeg is asked for them, and the life
//! of each conversion.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    convert::Infallible,
    ffi::OsString,
    fmt::Write,
    fs::{self, DirBuilder},
    io, mem,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    thread,
    time::Duration,
};

use futures_util::future::join_all;
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    process::{Child, ChildStdout},
    sync::{mpsc, oneshot, watch},
    task::spawn_blocking,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{
    api::App,
    clock,
    db::random_id,
    decide::{self, Way},
    ffmpeg::{Program, normal_colors},
    keyframes, playback,
    probe::{Audio, Tracks, Video},
    settings::Settings,
    titles::{self, TitleFile},
};

/// In microseconds, as all times of a film in here and in `keyframes.rs`.
pub const SECOND: i64 = 1_000_000;
/// How long one part is, or at least when the picture stays as it is.
pub const PART: i64 = 4 * SECOND;
/// Nobody films for longer than two days. The playlist of a file that says so would have no end.
pub const LONGEST: i64 = 48 * 3600 * SECOND;
/// One start of FFmpeg makes no more, because it gets the place of every cut as one argument.
const MOST_PARTS: usize = if cfg!(test) { 40 } else { 5000 };
/// What AAC is made of: so many samples in a piece, at so many a second.
const PIECE: i64 = 1024;
const SAMPLES: i64 = 48_000;

/// How far FFmpeg goes on before it waits for the viewer, and when it goes on again.
const FAR_AHEAD: i64 = 60 * SECOND;
const AHEAD: i64 = 30 * SECOND;
/// Parts that the viewer has left so far behind are removed.
const BEHIND: i64 = 60 * SECOND;
/// A part so few after the one FFmpeg makes is waited for. For any other, it starts again there.
const NEAR: usize = 3;
/// Nobody has asked for a part for so long: the viewer paused, or is gone. The next request starts it again.
const UNUSED: i64 = 90 * clock::SECOND;
/// How often a conversion looks whether its pass still works. Tests wait for it by the real clock.
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 3000 });
/// Someone waits, and FFmpeg has made nothing for so long: it hangs, or this computer is far too slow for the film.
const STUCK: i64 = 60 * clock::SECOND;
/// How long FFmpeg gets to end after it was killed, and by itself after the last it said.
const LONGEST_END: Duration = Duration::from_secs(1);
const LONGEST_GOODBYE: Duration = Duration::from_secs(10);
/// To start converting there has to be room for a few films at once, and for all else that is on the disk.
const ROOM: u64 = 2 * 1024 * 1024 * 1024;
/// With less, it was the disk when FFmpeg failed.
const NO_ROOM: u64 = 64 * 1024 * 1024;
/// Inside the transcode folder, which can have files of others.
const FOLDER: &str = "playing";

/// How a film is cut in parts and converted. It is the same for each start of FFmpeg, so that parts from two of
/// them fit together.
pub struct Plan {
    /// Where each part starts, and where the last one ends.
    cuts: Vec<i64>,
    picture: Picture,
    sound: Sound,
    video: u32,
}

enum Picture {
    AsIs {
        /// When the first one is shown. In many files that is a moment after the start.
        begins: i64,
    },
    Convert {
        rate: Rate,
        /// How many pictures the whole film has at that rate.
        pictures: i64,
        filters: String,
        /// The file has no index. FFmpeg looks for a place in it, and can end up behind it.
        is_searched: bool,
    },
}

enum Sound {
    None,
    AsIs(u32),
    Convert {
        stream: u32,
        /// When it ends, if that is long before the film does.
        ends: Option<i64>,
    },
}

/// Pictures a second, as a fraction: `(24000, 1001)`.
type Rate = (i64, i64);

/// Divided and rounded up. Not for numbers below 0.
fn up(number: i64, by: i64) -> i64 {
    number
        .cast_unsigned()
        .div_ceil(by.cast_unsigned())
        .cast_signed()
}

/// The first picture of a part.
fn first_picture(part: i64, (pictures, seconds): Rate) -> i64 {
    up(part * pictures * (PART / SECOND), seconds)
}

/// When a picture is shown.
fn time_of(picture: i64, (pictures, seconds): Rate) -> i64 {
    (picture * seconds * SECOND + pictures / 2) / pictures
}

/// The usual rate that is the same, or the next faster one. At most 60: above that it is halved.
///
/// The result always has a steady rate, also when the film doesn't: only then does each part have the pictures that
/// the playlist says.
fn rate(film: Option<f64>) -> Rate {
    const USUAL: [Rate; 8] = [
        (24000, 1001),
        (24, 1),
        (25, 1),
        (30000, 1001),
        (30, 1),
        (50, 1),
        (60000, 1001),
        (60, 1),
    ];
    // Some files say something like 90000, which is how fine their clock is.
    let mut film = film
        .filter(|film| (1.0..=480.0).contains(film))
        .unwrap_or(30.0);
    while film > 60.01 {
        film /= 2.0;
    }
    let is_enough = |(pictures, seconds): &Rate| *pictures as f64 / *seconds as f64 > film - 0.01;
    let slow = Some((film.round() as i64, 1))
        .filter(|(whole, _)| film < 23.0 && (*whole as f64 - film).abs() < 0.01);
    slow.or_else(|| USUAL.into_iter().find(is_enough))
        .unwrap_or((60, 1))
}

/// The size to show, with square pixels and upright: at most 1920x1080 or 1080x1920, and never larger than it is.
pub fn size(video: &Video) -> (u64, u64) {
    let (mut width, mut height) = (
        f64::from(video.width.max(2)),
        f64::from(video.height.max(2)),
    );
    if !decide::has_square_pixels(video)
        && let Some((wide, high)) = video.pixel_shape.as_deref().and_then(|shape| shape.split_once(':'))
        && let (Ok(wide), Ok(high)) = (wide.parse::<f64>(), high.parse::<f64>())
        // Anything else is a mistake in the file.
        && (0.1..=10.0).contains(&(wide / high))
    {
        width *= wide / high;
    }
    if !video.rotation.is_multiple_of(180) {
        mem::swap(&mut width, &mut height);
    }
    let smaller = (1920.0 / width.max(height))
        .min(1080.0 / width.min(height))
        .min(1.0);
    let even = |length: f64| ((length * smaller / 2.0).round() as u64).max(1) * 2;
    (even(width), even(height))
}

/// Everything between decoding and encoding, except the moves in time.
fn filters(video: &Video, (pictures, seconds): Rate) -> String {
    let mut filters = String::new();
    if video.is_interlaced {
        filters += "bwdif=mode=send_frame,";
    }
    let (width, height) = size(video);
    // When the picture ends before the film does, the last one stays. Before anything is left out: someone can start
    // after that end, and then it is one from before the start.
    let _ = write!(
        filters,
        "fps={pictures}/{seconds},tpad=stop=-1:stop_mode=clone,"
    );
    // From the first moment on, whatever the film has there: it holds the first picture until the next.
    let _ = write!(
        filters,
        "fps={pictures}/{seconds}:start_time=0,scale={width}:{height}:out_range=tv,setsar=1,"
    );
    // After making it smaller: this is the most work of all.
    filters += &normal_colors(video);
    filters += "format=yuv420p";
    filters
}

impl Plan {
    /// None: the file doesn't say what it takes, such as how long it is. `sound`: the one that is heard.
    /// `keyframes`: where the picture is cut when it stays as it is, see `keyframes::cuts`. `sound_length`: see
    /// `keyframes::sound_length`.
    pub fn new(
        way: Way,
        tracks: &Tracks,
        sound: Option<&Audio>,
        container: &str,
        duration_ms: Option<i64>,
        keyframes: Option<Vec<i64>>,
        sound_length: i64,
    ) -> Option<Self> {
        let video = tracks.video.as_ref()?;
        let length = duration_ms?.checked_mul(1000)?;
        if !(1..=LONGEST).contains(&length) {
            return None;
        }
        let as_is = |sound: &Audio| decide::plays(sound) && sound.channels <= 6;
        let sound = match sound {
            None => Sound::None,
            Some(sound) if way == Way::Sound && as_is(sound) && sound_length >= length => {
                Sound::AsIs(sound.index)
            }
            Some(sound) => Sound::Convert {
                stream: sound.index,
                ends: Some(sound_length).filter(|ends| *ends < length),
            },
        };
        let (mut cuts, picture) = match way {
            Way::AsIs => return None,
            Way::Sound => {
                let mut cuts = keyframes?;
                let begins = mem::take(cuts.first_mut()?);
                cuts.push(length);
                (cuts, Picture::AsIs { begins })
            }
            Way::Both => {
                let rate = rate(video.frames_per_second);
                let all = up(length * rate.0, rate.1 * SECOND);
                let starts = (0..).map(|part| first_picture(part, rate));
                let starts = starts.take_while(|picture| *picture < all).chain([all]);
                let picture = Picture::Convert {
                    rate,
                    pictures: all,
                    filters: filters(video, rate),
                    is_searched: ["mpeg", "mpegts"].contains(&container),
                };
                (
                    starts.map(|picture| time_of(picture, rate)).collect(),
                    picture,
                )
            }
        };
        // Not a last part of a moment, such as when the sound is a bit longer: with one picture in it, Safari's engine
        // never gets to the end.
        if let [.., _, start, end] = cuts[..]
            && end - start < SECOND
        {
            cuts.remove(cuts.len() - 2);
        }
        Some(Self {
            cuts,
            picture,
            sound,
            video: video.index,
        })
    }

    fn parts(&self) -> usize {
        self.cuts.len() - 1
    }

    /// The part that FFmpeg says it has ended, such as `12.ts,48.000000,52.021000`: its name, and from when to when
    /// it goes. And whether that is up to the next one. If not, only what FFmpeg does next shows whether the part is
    /// whole. On a full disk it says the same of one that is cut off. But it counts up to the end of the last
    /// picture, and a copied one can stay long after that, or end before the sound does.
    fn ready(&self, line: &str) -> Option<(usize, bool)> {
        let mut values = line.split(',');
        let part = values.next()?.strip_suffix(".ts")?.parse().ok()?;
        let end: f64 = values.nth(1)?.parse().ok()?;
        let planned = *self.cuts.get(part + 1)?;
        Some((part, (end * SECOND as f64) as i64 >= planned - SECOND / 5))
    }

    /// The whole playlist: every part of the film, before any is made. So a player can go anywhere at once.
    /// The addresses in it are only for this version of the film: another one is cut at other places, and a player can
    /// still have parts of the one before.
    pub fn playlist(&self, version: &str) -> String {
        let lengths = || self.cuts.windows(2).map(|cuts| cuts[1] - cuts[0]);
        let longest = lengths().max().unwrap_or_default();
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n",
            up(longest, SECOND)
        );
        for (part, length) in lengths().enumerate() {
            let _ = writeln!(text, "#EXTINF:{},\n{part}.ts?v={version}", seconds(length));
        }
        text + "#EXT-X-ENDLIST\n"
    }

    /// What FFmpeg gets to make the parts from `first` on in `folder`: what comes before the film, and after it. It
    /// says the name of each part that is ready on its standard output.
    fn arguments(&self, first: usize, folder: &Path, threads: u32) -> (Vec<String>, Vec<OsString>) {
        // Twice as many to read the film: after a jump it has to go through up to 10 seconds that nobody sees, and
        // later it waits for the encoder anyway.
        let (reading, threads) = ((2 * threads).to_string(), threads.to_string());
        let start = self.cuts[first];
        // `from` is where FFmpeg goes in the film, and `zero` what is 0 for everything after the filters.
        let (from, zero, sound_before) = match &self.picture {
            _ if first == 0 => (0, 0, 0),
            // The sound begins a little sooner, because a player gets the pictures sooner than they are shown.
            // Right before the keyframe. That would also do for the one before it, so the option below leaves out
            // what comes too early.
            Picture::AsIs { .. } => (start - 1000, start - 1000, SECOND / 4),
            Picture::Convert {
                rate: (pictures, seconds),
                is_searched,
                ..
            } => {
                let picture = seconds * SECOND / pictures;
                // The time of a picture in the file is often rounded, so half of one before.
                let early = picture / 2 + if *is_searched { 5 * SECOND } else { 0 };
                // x264 puts each part's first two pictures in order, and so begins the part that much sooner.
                ((start - early).max(0), start, 2 * picture)
            }
        };
        let mut before = vec!["-threads".to_owned(), reading];
        if from > 0 {
            // The filters take what is too early out, because they also know what was still on the screen.
            before.extend([
                "-noaccurate_seek".to_owned(),
                "-ss".to_owned(),
                seconds(from),
            ]);
        }

        let mut after: Vec<OsString> = Vec::new();
        // Up to the last moment, also when only a few pieces are left: whatever is missing after them gets filled up.
        let is_over = |ends: i64| ends <= start;
        let is_silent =
            matches!(self.sound, Sound::Convert { ends: Some(ends), .. } if is_over(ends));
        if is_silent {
            // Another input beside the film.
            let silence = format!("anullsrc=r={SAMPLES}:cl=stereo");
            after.extend(["-f", "lavfi", "-i", &silence].map(OsString::from));
        }
        let mut add = |arguments: &[&str]| after.extend(arguments.iter().map(OsString::from));
        // Nothing from inside the film goes along, such as its title.
        add(&[
            "-v",
            "quiet",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-filter_threads",
            &threads,
        ]);
        add(&["-map", &format!("0:{}", self.video)]);
        let later = seconds(zero - from);
        match &self.picture {
            Picture::AsIs { .. } => {
                add(&["-c:v", "copy", "-copypriorss:v", "0"]);
            }
            Picture::Convert {
                rate,
                pictures,
                filters,
                ..
            } => {
                add(&["-vf", &format!("setpts=PTS-{later}/TB,{filters}")]);
                // `subq`: a quarter less work than the preset's own 2, and measured as no worse to look at.
                add(&[
                    "-c:v", "libx264", "-preset", "veryfast", "-subq", "1", "-crf", "21",
                ]);
                add(&[
                    "-maxrate",
                    "8M",
                    "-bufsize",
                    "16M",
                    "-profile:v",
                    "high",
                    "-threads",
                    &threads,
                ]);
                // A keyframe where a part begins, and nowhere else. `n` counts from where this FFmpeg started, and
                // not from the start of the film.
                let (part, skipped) = (first as i64, first_picture(first as i64, *rate));
                let (in_part, of) = (rate.0 * (PART / SECOND), rate.1);
                add(&[
                    "-g",
                    "1000000",
                    "-sc_threshold",
                    "0",
                    "-forced-idr",
                    "1",
                    "-force_key_frames",
                ]);
                add(&[&format!(
                    "expr:gte(n,ceil((n_forced+{part})*{in_part}/{of})-{skipped})*lt(n_forced+{part},{})",
                    self.parts()
                )]);
                add(&["-frames:v", &(pictures - skipped).to_string()]);
            }
        }
        match self.sound {
            Sound::None => {}
            Sound::AsIs(stream) => {
                add(&["-map", &format!("0:{stream}"), "-c:a", "copy"]);
                if first > 0 {
                    let from = seconds(-sound_before);
                    add(&["-bsf:a", &format!("noise=drop=lt(pts*tb\\,{from})")]);
                }
            }
            Sound::Convert { stream, ends } => {
                // All starts of FFmpeg cut the sound in the same pieces, so that parts from two of them fit.
                let piece = up((start - sound_before).max(0) * SAMPLES, PIECE * SECOND);
                let begins = piece * PIECE - zero * SAMPLES / SECOND;
                let length = self.cuts[self.parts()] - piece * PIECE * SECOND / SAMPLES;
                // FFmpeg only sees that a sound has ended when the film has, and would add the silence below too late.
                let ends = ends.filter(|_| !is_silent);
                let ends = ends.map(|ends| format!(",atrim=end={}", seconds(ends - zero - 1000)));
                let ends = ends.unwrap_or_default();
                let filters = format!(
                    // Voices are in the middle, which is lost behind the rest otherwise. Silence where there is no
                    // sound, up to the end: a browser waits for sound that isn't there.
                    "asetpts=PTS-{later}/TB,aresample={SAMPLES}:async=1:first_pts={begins}:ochl=stereo:clev=1:slev=0.5:lfe_mix_level=0{ends},apad,atrim=duration={}",
                    seconds(length)
                );
                let from = if is_silent {
                    "1:0".to_owned()
                } else {
                    format!("0:{stream}")
                };
                add(&["-map", &from, "-af", &filters]);
                add(&["-c:a", "aac", "-b:a", "192k"]);
                // Pictures wait for their sound, however long. Otherwise a copied picture runs ahead where the film has
                // no sound to read, and the silence comes parts too late.
                add(&["-max_interleave_delta", "0"]);
            }
        }
        // One more than it makes, because the next one shows that a part is whole.
        let next = first + 1..self.parts().min(first + MOST_PARTS + 2);
        // FFmpeg counts these from the first picture it gets. After a jump that is at the start.
        let begins = match self.picture {
            Picture::AsIs { begins } if first == 0 => begins,
            _ => 0,
        };
        let next = next.map(|part| seconds(self.cuts[part] - zero - begins));
        let cuts: Vec<String> = next.collect();
        add(&[
            "-output_ts_offset",
            &seconds(zero),
            // Once for all parts together and once for each, or everything moves when something begins below 0.
            "-avoid_negative_ts",
            "disabled",
            "-segment_format_options",
            "avoid_negative_ts=disabled",
        ]);
        // It says that a part is ready before the last of it is on the disk, unless nothing is held back.
        add(&[
            "-fflags",
            "+flush_packets",
            "-f",
            "segment",
            "-segment_format",
            "mpegts",
        ]);
        add(&[
            "-individual_header_trailer",
            "0",
            "-segment_time_delta",
            "0.005",
        ]);
        // Without any, it cuts every 2 seconds.
        let cuts = if cuts.is_empty() {
            seconds(2 * LONGEST)
        } else {
            cuts.join(",")
        };
        add(&[
            "-segment_times",
            &cuts,
            "-segment_start_number",
            &first.to_string(),
        ]);
        add(&["-segment_list_type", "csv", "-segment_list", "pipe:1"]);
        // A `%` in the folder's name would be a place for the number too.
        let folder = folder.as_os_str().as_bytes();
        let folder = folder
            .split(|byte| *byte == b'%')
            .collect::<Vec<_>>()
            .join(&b"%%"[..]);
        let mut parts = OsString::from("file:");
        parts.push(std::ffi::OsStr::from_bytes(&folder));
        parts.push("/%d.ts");
        after.push(parts);
        (before, after)
    }
}

/// As FFmpeg and a playlist take it.
fn seconds(time: i64) -> String {
    let sign = if time < 0 { "-" } else { "" };
    let time = time.unsigned_abs();
    let second = SECOND as u64;
    format!("{sign}{}.{:06}", time / second, time % second)
}

/// Every film that is converted right now. In `App`.
pub struct Conversions {
    folder: PathBuf,
    most: usize,
    threads: u32,
    open: Mutex<Open>,
    /// Counts the requests for parts.
    requests: AtomicU64,
    pub index_turns: keyframes::Turns,
    pub sound_lengths: keyframes::SoundLengths,
    /// As if the disk had no room.
    #[cfg(test)]
    pub is_disk_full: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct Open {
    /// The server stops, so nothing new starts.
    is_over: bool,
    /// By the ID of the playback session.
    all: HashMap<String, Conversion>,
}

/// One film that is converted, for one playback session.
#[derive(Clone)]
struct Conversion {
    plan: Arc<Plan>,
    /// Of its file.
    version: String,
    send: mpsc::UnboundedSender<Message>,
    /// Closed once nothing of it is left: no FFmpeg, and no file.
    is_gone: watch::Receiver<()>,
}

enum Message {
    Part(Wanted),
    End,
}

struct Wanted {
    part: usize,
    /// From `Conversions::new_request`.
    request: u64,
    answer: oneshot::Sender<Option<PathBuf>>,
}

/// What comes of asking for a part.
pub enum Part {
    /// It is here.
    Ready(PathBuf),
    /// The film doesn't have so many.
    Never,
    /// The player asked for another place in the meantime.
    NotNow,
    /// Nothing is converted for this playback session, or not any more.
    NoConversion,
}

/// Why a film can't be converted now. All of these can pass by themselves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    TooMany,
    DiskFull,
    Stopping,
}

/// What to convert, and for which playback session.
pub struct Film {
    pub playback: String,
    pub file: TitleFile,
    pub plan: Plan,
}

impl Conversions {
    pub fn new(settings: &Settings) -> Self {
        let processors = thread::available_parallelism().map_or(4, usize::from);
        let most = settings.playback.conversions.map(|most| most as usize);
        Self {
            folder: settings.folders.transcode.join(FOLDER),
            most: most.unwrap_or(processors / 4).max(1),
            threads: settings.playback.threads,
            open: Mutex::default(),
            requests: AtomicU64::default(),
            index_turns: keyframes::Turns::default(),
            sound_lengths: Mutex::default(),
            #[cfg(test)]
            is_disk_full: false.into(),
        }
    }

    fn open(&self) -> std::sync::MutexGuard<'_, Open> {
        self.open.lock().expect("no panic while locked")
    }

    /// Removes the files of all of them. At a start, for a server before this one that couldn't.
    pub fn clean_up(&self) {
        if let Err(error) = fs::remove_dir_all(&self.folder)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "can't remove old parts of converted films (folders.transcode)");
        }
    }

    /// The free bytes on the disk that converted films go to. Not on an async thread: it can take any time.
    fn room(&self) -> u64 {
        #[cfg(test)]
        if self.is_disk_full.load(SeqCst) {
            return 0;
        }
        // Ours is only there once there is something in it.
        let folder = self.folder.parent().unwrap_or(&self.folder);
        let Ok(folder) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
            return 0;
        };
        // SAFETY: all zeros is a valid value, and both are there during the call.
        let (done, about) = unsafe {
            let mut about: libc::statvfs = mem::zeroed();
            (libc::statvfs(folder.as_ptr(), &mut about), about)
        };
        // The types differ between processors.
        #[allow(clippy::unnecessary_cast)]
        let free = about.f_bavail as u64 * about.f_frsize as u64;
        if done == 0 { free } else { 0 }
    }

    /// Whether a new film may be converted now. `start` asks again, because this can take a moment. `is_change`: it
    /// takes the place of another one, which ends right after it has begun. So it may go above the limit, but only as
    /// far as `go_on` does.
    pub async fn may_start(app: &App, is_change: bool) -> Result<(), Refusal> {
        Self::has_place(app, app.conversions.most_new(is_change), None).await
    }

    fn most_new(&self, is_change: bool) -> usize {
        self.most * if is_change { 2 } else { 1 }
    }

    /// The playback sessions of the films that are converted right now, or end just now.
    pub fn open_ones(&self) -> Vec<String> {
        self.open().all.keys().cloned().collect()
    }

    /// Whether this playback session gets the next parts when it asks for them now.
    pub async fn may_go_on(app: &App, playback: &str) -> Result<(), Refusal> {
        Self::has_place(app, 2 * app.conversions.most, Some(playback)).await
    }

    async fn has_place(app: &App, most: usize, playback: Option<&str>) -> Result<(), Refusal> {
        let conversions = app.conversions.clone();
        {
            // Both at once: another request can begin the same one in between, and it would count itself.
            let all = &conversions.open().all;
            if playback.is_some_and(|playback| all.contains_key(playback)) {
                return Ok(());
            }
            if all.len() >= most {
                return Err(Refusal::TooMany);
            }
        }
        let room = spawn_blocking(move || conversions.room()).await;
        if room.unwrap_or_default() < ROOM {
            return Err(Refusal::DiskFull);
        }
        Ok(())
    }

    /// Starts converting from the beginning, for someone who pressed play: the player asks soon.
    pub fn start(app: &App, film: Film, is_change: bool) -> Result<(), Refusal> {
        Self::open_one(app, film, true, app.conversions.most_new(is_change))
    }

    /// The conversion of this playback session, or a new one that starts with the first part that is asked for.
    /// Also above the limit, because whoever paused for long goes on with a film they were watching. But only up to
    /// twice as many, or one person with many paused films could take the whole computer. And only with room on the
    /// disk: a full one would also stop everyone else who is watching.
    pub async fn go_on(app: &App, film: Film) -> Result<(), Refusal> {
        Self::may_go_on(app, &film.playback).await?;
        Self::open_one(app, film, false, 2 * app.conversions.most)
    }

    fn open_one(app: &App, film: Film, is_new: bool, most: usize) -> Result<(), Refusal> {
        let conversions = &app.conversions;
        let mut open = conversions.open();
        if open.is_over {
            return Err(Refusal::Stopping);
        }
        // Someone else asked in the meantime.
        if open.all.contains_key(&film.playback) {
            return Ok(());
        }
        if open.all.len() >= most {
            return Err(Refusal::TooMany);
        }
        let (send, messages) = mpsc::unbounded_channel();
        let (gone, is_gone) = watch::channel(());
        let plan = Arc::new(film.plan);
        let version = film.file.version();
        let work = Work {
            app: app.clone(),
            // Not the session's: the next conversion for that can begin while this one's files go.
            folder: conversions.folder.join(random_id()),
            playback: film.playback.clone(),
            file: film.file,
            plan: plan.clone(),
            parts: BTreeMap::new(),
            run: None,
            runs: 0,
            has_failed: false,
            waiting: Vec::new(),
            viewer: 0,
            last_request: 0,
            asked_at: app.clock.now(),
        };
        let conversion = Conversion {
            plan,
            version,
            send,
            is_gone,
        };
        open.all.insert(film.playback, conversion);
        tokio::spawn(work.go(messages, is_new, gone));
        Ok(())
    }

    fn find(&self, playback: &str) -> Option<Conversion> {
        self.open().all.get(playback).cloned()
    }

    /// The playlist of a film that is converted right now.
    pub fn playlist(&self, playback: &str) -> Option<String> {
        self.find(playback)
            .map(|conversion| conversion.plan.playlist(&conversion.version))
    }

    /// The number of a request that has just come in. Checking its pass takes a moment, and so an older one, from
    /// before a jump, can get to the conversion after a newer one.
    pub fn new_request(&self) -> u64 {
        self.requests.fetch_add(1, SeqCst)
    }

    /// Waits until a part is ready, for as long as that takes. `version`: of the film, as the playlist said it.
    pub async fn part(
        &self,
        playback: &str,
        version: Option<&str>,
        part: usize,
        request: u64,
    ) -> Part {
        let Some(conversion) = self.find(playback) else {
            return Part::NoConversion;
        };
        let is_other = version.is_some_and(|version| version != conversion.version);
        if is_other || part >= conversion.plan.parts() {
            return Part::Never;
        }
        let (answer, comes) = oneshot::channel();
        let wanted = Message::Part(Wanted {
            part,
            request,
            answer,
        });
        if conversion.send.send(wanted).is_err() {
            return Part::NoConversion;
        }
        match comes.await {
            Ok(Some(path)) => Part::Ready(path),
            Ok(None) => Part::NotNow,
            Err(_) => Part::NoConversion,
        }
    }

    /// Ends the conversion of a playback session, if it has one, and waits until nothing of it is left.
    pub async fn end(&self, playback: &str) {
        let conversion = self.find(playback);
        if let Some(mut conversion) = conversion {
            let _ = conversion.send.send(Message::End);
            // An error is what it waits for.
            while conversion.is_gone.changed().await.is_ok() {}
        }
    }

    /// Ends all of them and removes what they left, for a stop of the server. No other starts after it.
    pub async fn stop(self: Arc<Self>) {
        let all: Vec<String> = {
            let mut open = self.open();
            open.is_over = true;
            open.all.keys().cloned().collect()
        };
        join_all(all.iter().map(|one| self.end(one))).await;
        let _ = spawn_blocking(move || self.clean_up()).await;
    }
}

/// What one conversion does and has. Only its own task touches it, so nothing else ever sees FFmpeg.
struct Work {
    app: App,
    playback: String,
    file: TitleFile,
    plan: Arc<Plan>,
    folder: PathBuf,
    /// The parts that are ready, and where.
    parts: BTreeMap<usize, PathBuf>,
    run: Option<Run>,
    /// How often FFmpeg was started. Each has a folder of its own, because it writes over what is there, and
    /// someone may still be reading that.
    runs: u32,
    /// It failed, and hasn't made a part since.
    has_failed: bool,
    waiting: Vec<Wanted>,
    /// The last part that was asked for, and by which request.
    viewer: usize,
    last_request: u64,
    asked_at: i64,
}

/// FFmpeg while it works.
struct Run {
    program: Child,
    /// One for each part that is ready.
    lines: Lines<BufReader<ChildStdout>>,
    folder: PathBuf,
    first: usize,
    /// The part that it makes now.
    next: usize,
    /// It has ended this part, and that is whole if it goes on: see `Plan::ready`.
    in_doubt: Option<usize>,
    /// When it last made a part, or began to.
    worked_at: i64,
    is_waiting: bool,
}

impl Run {
    /// Stops it or lets it go on. It holds its place without using the processor.
    fn wait(&mut self, wait: bool, now: i64) {
        if self.is_waiting == wait {
            return;
        }
        self.worked_at = now;
        // None once it has ended. Until then nothing else can have its number, because only `end_run` waits for it.
        if let Some(id) = self.program.id() {
            let signal = if wait { libc::SIGSTOP } else { libc::SIGCONT };
            // SAFETY: it only sends a signal to a process of ours.
            unsafe { libc::kill(id.cast_signed(), signal) };
        }
        self.is_waiting = wait;
    }
}

/// Why a conversion ends.
enum End {
    /// Nobody needs it now.
    Unneeded,
    /// It can't go on, and the player has to hear why.
    Failed,
}

impl Work {
    async fn go(
        mut self,
        mut messages: mpsc::UnboundedReceiver<Message>,
        starts_now: bool,
        gone: watch::Sender<()>,
    ) {
        let Err(why) = self.work(&mut messages, starts_now).await;
        self.end_run().await;
        if matches!(why, End::Failed) {
            // Before the waiting requests hear that nothing comes: they look why.
            self.say_that_it_failed().await;
        }
        {
            let mut open = self.app.conversions.open();
            open.all.remove(&self.playback);
        }
        // Whoever asked too late asks again, and starts a new one if they may.
        drop(messages);
        self.waiting.clear();
        let folder = self.folder.clone();
        let removed = spawn_blocking(move || fs::remove_dir_all(folder)).await;
        if let Ok(Err(error)) = removed
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "can't remove the parts of a converted film (folders.transcode)");
        }
        drop(gone);
    }

    async fn work(
        &mut self,
        messages: &mut mpsc::UnboundedReceiver<Message>,
        starts_now: bool,
    ) -> Result<Infallible, End> {
        if starts_now {
            self.start(0).await?;
        }
        let mut looks = interval(LOOK_EVERY);
        looks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        looks.tick().await;
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    Some(Message::Part(wanted)) => self.give(wanted).await?,
                    _ => return Err(End::Unneeded),
                },
                line = next_line(&mut self.run) => match line {
                    Some(line) => self.keep(&line).await?,
                    None => self.run_ended().await?,
                },
                _ = looks.tick() => self.look().await?,
            }
            self.wait_for_viewer();
        }
    }

    /// Whether anyone still needs this, and may have it. And whether FFmpeg gets anywhere.
    async fn look(&mut self) -> Result<(), End> {
        self.waiting.retain(|wanted| !wanted.answer.is_closed());
        let is_unused = (self.app.clock.now() - self.asked_at).abs() >= UNUSED;
        if is_unused && self.waiting.is_empty()
            || !playback::still_works(&self.app, &self.playback).await
        {
            return Err(End::Unneeded);
        }
        let now = self.app.clock.now();
        let is_stuck = |run: &Run| (now - run.worked_at).abs() >= STUCK;
        if !self.waiting.is_empty() && self.run.as_ref().is_some_and(is_stuck) {
            return self.run_failed().await;
        }
        Ok(())
    }

    /// Answers with a part, or once it is ready.
    async fn give(&mut self, wanted: Wanted) -> Result<(), End> {
        self.asked_at = self.app.clock.now();
        // From before the player went where it is now.
        let is_old = wanted.request < self.last_request;
        if !is_old {
            (self.viewer, self.last_request) = (wanted.part, wanted.request);
            self.forget_far().await;
        }
        if let Some(path) = self.parts.get(&wanted.part) {
            let _ = wanted.answer.send(Some(path.clone()));
            return Ok(());
        }
        let part = wanted.part;
        let comes_soon = |run: &Run| (run.next..=run.next + NEAR).contains(&part);
        if self.run.as_ref().is_some_and(comes_soon) {
            self.waiting.push(wanted);
            return Ok(());
        }
        if is_old {
            let _ = wanted.answer.send(None);
            return Ok(());
        }
        self.waiting.push(wanted);
        // The player went elsewhere, so what it asked for before isn't needed now.
        for wanted in mem::take(&mut self.waiting) {
            if (part..=part + NEAR).contains(&wanted.part) {
                self.waiting.push(wanted);
            } else {
                let _ = wanted.answer.send(None);
            }
        }
        self.start(part).await
    }

    /// Ends FFmpeg, and removes the part that it was making.
    async fn end_run(&mut self) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        // Also one that waits. The error is that it has ended already.
        let _ = run.program.start_kill();
        // A program that reads from a dead disk can't even be killed. It ends once the disk answers.
        let _ = timeout(LONGEST_END, run.program.wait()).await;
        let ready: HashSet<PathBuf> = self.parts.values().cloned().collect();
        let tidy = move || {
            for file in fs::read_dir(run.folder)?.flatten() {
                if !ready.contains(&file.path()) {
                    fs::remove_file(file.path())?;
                }
            }
            io::Result::Ok(())
        };
        // One that stays goes with the folder in the end.
        let _ = spawn_blocking(tidy).await;
    }

    /// Starts FFmpeg at a part, in the place of the one that works now.
    async fn start(&mut self, part: usize) -> Result<(), End> {
        self.end_run().await;
        let title = &self.file.title_id;
        // By now its path can lead to a film that this person may not see.
        let opened = titles::open_again(&self.app, &self.file).await;
        // Its disk can come back, and a request after this finds out what the title has now. So this isn't the end
        // of the playback session.
        let film = opened
            .map_err(io::Error::other)
            .flatten()
            .map_err(|error| {
                tracing::warn!(%error, title, "can't open the file of a title");
                End::Unneeded
            })?;
        self.runs += 1;
        let folder = self.folder.join(self.runs.to_string());
        let run = self.start_in(part, folder, film).await.map_err(|error| {
            tracing::warn!(%error, title, "can't start converting a title");
            End::Failed
        })?;
        self.run = Some(run);
        Ok(())
    }

    async fn start_in(&self, part: usize, folder: PathBuf, film: fs::File) -> io::Result<Run> {
        let made = folder.clone();
        let make = move || DirBuilder::new().recursive(true).mode(0o700).create(made);
        spawn_blocking(make).await.map_err(io::Error::other)??;
        let threads = self.app.conversions.threads;
        let (before, after) = self.plan.arguments(part, &folder, threads);
        let before: Vec<&str> = before.iter().map(String::as_str).collect();
        let memory = (512 + 256 * u64::from(threads)) * 1024 * 1024;
        let command = self
            .app
            .ffmpeg
            .command(Program::Ffmpeg, film, memory, &before);
        let mut command = command.map_err(|problem| io::Error::other(problem.message()))?;
        command.args(after).stdout(Stdio::piped());
        ends_with_us(&mut command);
        let mut program = command.spawn()?;
        let output = program.stdout.take().expect("it was asked for");
        Ok(Run {
            program,
            lines: BufReader::new(output).lines(),
            folder,
            first: part,
            next: part,
            in_doubt: None,
            worked_at: self.app.clock.now(),
            is_waiting: false,
        })
    }

    /// FFmpeg says that it has ended a part. Then the one before is whole in any case.
    async fn keep(&mut self, line: &str) -> Result<(), End> {
        let (Some(run), Some((part, is_whole))) = (&mut self.run, self.plan.ready(line)) else {
            return Ok(());
        };
        run.worked_at = self.app.clock.now();
        let before = run.in_doubt.take();
        run.in_doubt = (!is_whole).then_some(part);
        let had_places_to = run.first + MOST_PARTS;
        let whole = before.into_iter().chain(is_whole.then_some(part));
        let mut next = 0;
        for part in whole {
            self.hand_out(part).await;
            next = part + 1;
        }
        if next >= had_places_to && next < self.plan.parts() {
            // This one would soon never cut again.
            return self.start(next).await;
        }
        Ok(())
    }

    /// A part is ready.
    async fn hand_out(&mut self, part: usize) {
        let Some(run) = &mut self.run else {
            return;
        };
        run.next = part + 1;
        let path = run.folder.join(format!("{part}.ts"));
        self.has_failed = false;
        for wanted in self.waiting.extract_if(.., |wanted| wanted.part == part) {
            let _ = wanted.answer.send(Some(path.clone()));
        }
        if let Some(old) = self.parts.insert(part, path) {
            remove(vec![old]).await;
        }
    }

    /// Everything is made, or FFmpeg failed.
    async fn run_ended(&mut self) -> Result<(), End> {
        let Some(run) = &mut self.run else {
            return Ok(());
        };
        let status = timeout(LONGEST_GOODBYE, run.program.wait()).await;
        let is_good = matches!(status, Ok(Ok(status)) if status.success());
        if let Some(part) = run.in_doubt.take().filter(|_| is_good) {
            self.hand_out(part).await;
        }
        if self
            .run
            .as_ref()
            .is_some_and(|run| run.next >= self.plan.parts())
        {
            self.end_run().await;
            return Ok(());
        }
        self.run_failed().await
    }

    /// FFmpeg can't make the next part. It gets one new start for each.
    async fn run_failed(&mut self) -> Result<(), End> {
        let next = self.run.as_ref().map_or(0, |run| run.next);
        let title = &self.file.title_id;
        let is_over = mem::replace(&mut self.has_failed, true);
        tracing::warn!(
            title,
            part = next,
            is_over,
            "FFmpeg failed while it converted a title"
        );
        if is_over {
            return Err(End::Failed);
        }
        self.start(next).await
    }

    async fn say_that_it_failed(&self) {
        let conversions = self.app.conversions.clone();
        let room = spawn_blocking(move || conversions.room()).await;
        let is_full = room.is_ok_and(|room| room < NO_ROOM);
        playback::conversion_failed(&self.app, &self.playback, is_full).await;
    }

    /// Lets FFmpeg wait when it is far ahead of the viewer. Otherwise a film would need as much room as it is long.
    fn wait_for_viewer(&mut self) {
        let Some(run) = &mut self.run else {
            return;
        };
        let now = self.app.clock.now();
        let ahead = self.plan.cuts[run.next.min(self.plan.parts())] - self.plan.cuts[self.viewer];
        if ahead >= FAR_AHEAD {
            run.wait(true, now);
        } else if ahead <= AHEAD {
            run.wait(false, now);
        }
    }

    /// Removes the parts far from the viewer: those long ago, and those from before a jump.
    async fn forget_far(&mut self) {
        let here = self.plan.cuts[self.viewer];
        let near = here - BEHIND..=here + FAR_AHEAD + BEHIND;
        let is_far = |part: &usize| !near.contains(&self.plan.cuts[*part]);
        let far: Vec<usize> = self.parts.keys().copied().filter(is_far).collect();
        let far: Vec<PathBuf> = far
            .iter()
            .filter_map(|part| self.parts.remove(part))
            .collect();
        if !far.is_empty() {
            remove(far).await;
        }
    }
}

/// Never without FFmpeg. None: it has ended, or said something that isn't text.
async fn next_line(run: &mut Option<Run>) -> Option<String> {
    match run {
        Some(run) => run.lines.next_line().await.ok().flatten(),
        None => std::future::pending().await,
    }
}

async fn remove(files: Vec<PathBuf>) {
    // One that stays goes with the folder in the end.
    let _ = spawn_blocking(move || {
        files
            .iter()
            .map(fs::remove_file)
            .filter(Result::is_err)
            .count()
    })
    .await;
}

/// The system also ends it when this server is killed and can't do it. It goes by the thread that starts it, so
/// only an async one may do that: those are there as long as the server.
fn ends_with_us(command: &mut tokio::process::Command) {
    let us = std::process::id();
    let ask = move || {
        // SAFETY: both only make a call to the kernel.
        let (asked, parent) = unsafe {
            let asked = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            (asked, libc::getppid())
        };
        // The server can have ended before it was asked.
        if asked != 0 || parent.cast_unsigned() != us {
            return Err(io::Error::other("the server has ended"));
        }
        Ok(())
    };
    // SAFETY: as above, and without an error it takes no memory.
    unsafe { command.pre_exec(ask) };
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        net::SocketAddr,
        os::unix::fs::{PermissionsExt, symlink},
    };

    use axum::{
        body::{Body, Bytes, to_bytes},
        extract::ConnectInfo,
        http::{HeaderMap, Request},
        response::IntoResponse,
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        scan,
        testing::{
            self, Answer, TestServer, ffmpeg, look_into, run_ffmpeg, until, with_low_priority,
        },
    };

    /// How many black or white fields say the number of a picture.
    const BITS: usize = 12;
    /// The clock of the parts starts this much later than the film.
    const OFFSET: f64 = 1.4;

    /// A film whose pictures show their number in black and white, as many a second as `rate` says, with a beep at
    /// every full second. `video`: more filters.
    #[derive(Clone)]
    struct Clip<'a> {
        name: &'a str,
        size: &'a str,
        rate: &'a str,
        seconds: f64,
        video: &'a str,
        /// From when to when it has sound. None: never.
        sound: Option<(f64, f64)>,
        /// How long after every full second it beeps.
        beep: f64,
        /// The codecs and what else the file needs.
        how: &'a [&'a str],
    }

    impl Default for Clip<'_> {
        fn default() -> Self {
            Self {
                name: "film.mkv",
                size: "320x180",
                rate: "24",
                seconds: 13.4,
                video: "null",
                sound: Some((0.0, f64::MAX)),
                beep: 0.0,
                how: &[],
            }
        }
    }

    impl Clip<'_> {
        async fn make(&self, folder: &Path) -> PathBuf {
            let path = folder.join(self.name);
            let (size, rate, seconds) = (self.size, self.rate, self.seconds);
            let mut picture = format!("color=c=0x303030:s={size}:r={rate}:d={seconds}");
            for bit in 0..BITS {
                picture += &format!(
                    ",drawbox=x=iw*{bit}/{BITS}:y=0:w=iw/{BITS}:h=ih/2:c=white:t=fill:enable=bitand(n\\,{})",
                    1 << bit
                );
            }
            picture += &format!(",{}", self.video);
            let (from, to) = self.sound.unwrap_or_default();
            let (later, length) = (from.to_string(), to.min(seconds) - from);
            let phase = from + 1.0 - self.beep;
            let sound = format!(
                "aevalsrc=if(lt(mod(t+{phase}\\,1)\\,0.05)\\,0.5*sin(2*PI*1000*t)):s=48000:d={length}"
            );
            let mut args = vec!["-f", "lavfi", "-i", &picture];
            if self.sound.is_some() {
                args.extend(["-itsoffset", &later, "-f", "lavfi", "-i", &sound]);
            }
            args.extend(self.how);
            args.push(path.to_str().unwrap());
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            let make = move || run_ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>());
            spawn_blocking(make).await.unwrap();
            path
        }
    }

    const X264: [&str; 4] = ["-c:v", "libx264", "-preset", "veryfast"];
    const X265: [&str; 6] = [
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-x265-params",
        "log-level=none",
    ];

    /// Its sound ends less than a second after a part begins, and beeps once in that time.
    const LAST_SOUND: Clip = Clip {
        name: "last.mkv",
        size: "320x180",
        rate: "24",
        seconds: 19.4,
        video: "null",
        sound: Some((0.0, 12.8)),
        beep: 0.5,
        how: &[],
    };

    /// `robin`, who plays the film.
    struct Player {
        server: TestServer,
        admin: String,
        robin: String,
        /// Robin's account.
        account: String,
        library: String,
        /// The title that they play.
        title: String,
        id: String,
        /// Of its playlist.
        address: String,
        started: Value,
    }

    async fn get(server: &TestServer, address: &str) -> (u16, HeaderMap, Bytes) {
        let peer = SocketAddr::from(([203, 0, 113, 9], 40000));
        let request = Request::get(address).extension(ConnectInfo(peer));
        let request = request.body(Body::empty()).unwrap();
        let answer = server.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = answer.into_parts();
        let body = to_bytes(body, 100_000_000).await.unwrap();
        (parts.status.as_u16(), parts.headers, body)
    }

    impl Player {
        async fn new(film: &Path) -> Self {
            Self::on(TestServer::with_ffmpeg().await, film).await
        }

        async fn on(server: TestServer, film: &Path) -> Self {
            let mut player = Self::with_nothing(server).await;
            let bytes = fs::read(film).unwrap();
            let about = look_into(film).await;
            let add = player
                .server
                .add_film(&player.library, "film", None, &bytes, about);
            add.await;
            player.play("film").await;
            player
        }

        /// With an empty library.
        async fn with_nothing(server: TestServer) -> Self {
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Films").await;
            let account = server.add(&admin, "robin", "regular").await;
            let rights = json!({"libraries": [library]});
            server.change(&admin, &account, rights).await;
            let robin = server.sign_in("robin", testing::PASSWORD).await;
            Self {
                server,
                admin,
                robin,
                account,
                library,
                title: String::new(),
                id: String::new(),
                address: String::new(),
                started: Value::Null,
            }
        }

        async fn play(&mut self, title: &str) {
            title.clone_into(&mut self.title);
            let started = self.press_play().await;
            assert_eq!(started.status, 201, "{}", started.body);
            self.watch(started.body);
        }

        async fn press_play(&self) -> Answer {
            self.ask_for(Value::Null).await
        }

        async fn ask_for(&self, sound: Value) -> Answer {
            let film = json!({"title_id": self.title, "sound": sound});
            let play = self.server.ask(&self.robin, "POST /v1/me/playback", film);
            play.await
        }

        /// Another sound of the same film, as an app does it.
        async fn pick(&mut self, sound: usize) {
            let started = self.ask_for(json!(sound)).await;
            assert_eq!(started.status, 201, "{}", started.body);
            assert_eq!(started.body["sound"], sound);
            let stop = format!("DELETE /v1/me/playback/{}", self.id);
            let stopped = self.server.ask(&self.robin, &stop, Value::Null).await;
            assert_eq!(stopped.status, 204);
            self.watch(started.body);
        }

        fn watch(&mut self, started: Value) {
            let text = |name: &str| started[name].as_str().unwrap().to_owned();
            (self.id, self.address) = (text("id"), text("address"));
            self.started = started;
        }

        /// Why it is converted.
        fn codes(&self) -> Vec<&str> {
            let reasons = self.started["reasons"].as_array().unwrap().iter();
            reasons.map(|is| is["code"].as_str().unwrap()).collect()
        }

        fn address_of(&self, part: usize) -> String {
            self.address.replace("index.m3u8", &format!("{part}.ts"))
        }

        async fn status(&self, part: usize) -> u16 {
            get(&self.server, &self.address_of(part)).await.0
        }

        async fn part(&self, part: usize) -> Bytes {
            let (status, headers, body) = get(&self.server, &self.address_of(part)).await;
            assert_eq!(status, 200, "part {part}");
            let has_title = body.windows(7).any(|seven| seven == b"Private");
            assert!(!has_title, "nothing from inside the film goes along");
            assert_eq!(headers["content-type"], "video/mp2t");
            body
        }

        /// From an FFmpeg that starts there, and not from what is ready already.
        async fn jump_to(&self, part: usize) -> Bytes {
            self.server.app.conversions.end(&self.id).await;
            self.part(part).await
        }

        /// Where each part starts and the last one ends, in seconds, as the playlist says.
        async fn cuts(&self) -> Vec<f64> {
            let (status, headers, body) = get(&self.server, &self.address).await;
            assert_eq!(status, 200);
            assert_eq!(headers["content-type"], "application/vnd.apple.mpegurl");
            let text = String::from_utf8(body.to_vec()).unwrap();
            assert!(text.ends_with("#EXT-X-ENDLIST\n"));
            let lengths = text
                .lines()
                .filter_map(|line| line.strip_prefix("#EXTINF:"));
            let lengths = lengths.map(|line| line.trim_end_matches(',').parse::<f64>().unwrap());
            let mut cuts = vec![0.0];
            cuts.extend(lengths.scan(0.0, |sum, length| {
                *sum += length;
                Some(*sum)
            }));
            cuts
        }

        async fn ended(&self) -> Value {
            self.about().await["ended"].clone()
        }

        /// What `getPlayback` says.
        async fn about(&self) -> Value {
            let what = format!("GET /v1/me/playback/{}", self.id);
            self.server.ask(&self.robin, &what, Value::Null).await.body
        }

        fn folder(&self) -> PathBuf {
            self.server.app.conversions.folder.clone()
        }

        /// The FFmpegs of this server, by its folder in what they were started with.
        fn programs(&self) -> Vec<i32> {
            let folder = self.folder();
            let folder = folder.to_str().unwrap();
            let all = fs::read_dir("/proc").unwrap().filter_map(|entry| {
                let entry = entry.ok()?;
                let id = entry.file_name().to_str()?.parse().ok()?;
                let said = fs::read(entry.path().join("cmdline")).ok()?;
                String::from_utf8_lossy(&said)
                    .contains(folder)
                    .then_some(id)
            });
            all.collect()
        }

        /// `T`: it waits.
        fn is_waiting(&self) -> bool {
            let states = self.programs().into_iter().map(|id| {
                let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
                stat.rsplit_once(") ")
                    .is_some_and(|(_, rest)| rest.starts_with('T'))
            });
            let states: Vec<bool> = states.collect();
            !states.is_empty() && states.iter().all(|waits| *waits)
        }

        /// The numbers of the parts on the disk.
        fn parts(&self) -> BTreeSet<usize> {
            let list = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten();
            let films = list(self.folder()).flat_map(|film| list(film.path()));
            let parts = films.flat_map(|run| list(run.path()));
            let name = |part: fs::DirEntry| part.file_name().into_string().unwrap();
            let parts = parts
                .map(name)
                .filter_map(|name| name.strip_suffix(".ts")?.parse().ok());
            parts.collect()
        }

        fn is_gone(&self) -> bool {
            let is_empty =
                |folder: PathBuf| fs::read_dir(folder).map_or(true, |mut all| all.next().is_none());
            self.programs().is_empty() && is_empty(self.folder())
        }
    }

    /// What is in one part, or several one after another.
    struct Seen {
        /// When each picture is shown, and the number on it.
        pictures: Vec<(f64, usize)>,
        /// When each beep begins.
        beeps: Vec<f64>,
        /// When each piece of sound begins, and how many there are.
        sound: Vec<f64>,
        size: (u64, u64),
        keyframes: usize,
    }

    fn output(program: PathBuf, args: &[&str]) -> Vec<u8> {
        let output = with_low_priority(&program)
            .args(["-v", "error"])
            .args(args)
            .output()
            .unwrap();
        output.stdout
    }

    /// What ffprobe says about each piece in some parts, by the time of the film. The picture is always first.
    fn list(path: &str, show: &str) -> Vec<(f64, Value)> {
        // A short one is too little to guess the format from.
        let args = ["-show_entries", show, "-of", "json", "-f", "mpegts", path];
        let said = output(ffmpeg().with_file_name("ffprobe"), &args);
        let said: Value = serde_json::from_slice(&said).unwrap();
        let all = said.as_object().unwrap().values().find_map(Value::as_array);
        let time = |one: &Value| one["pts_time"].as_str()?.parse::<f64>().ok();
        let all = all.unwrap().iter();
        all.map(|one| (time(one).unwrap() - OFFSET, one.clone()))
            .collect()
    }

    /// Beside each other, because most of a test is this.
    async fn see(parts: &[u8]) -> Seen {
        let parts = parts.to_owned();
        spawn_blocking(move || see_now(&parts)).await.unwrap()
    }

    fn see_now(parts: &[u8]) -> Seen {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
        let (film, loud) = (path("part.ts"), path("sound"));
        fs::write(&film, parts).unwrap();
        let show = "frame=media_type,pts_time,width,height,key_frame:packet=codec_type,pts_time";
        let (mut shown, mut sound, mut keyframes, mut size) = (Vec::new(), Vec::new(), 0, (0, 0));
        for (time, one) in list(&film, show) {
            if one["codec_type"] == "audio" {
                sound.push(time);
            } else if one["media_type"] == "video" {
                shown.push(time);
                keyframes += one["key_frame"].as_u64().unwrap() as usize;
                let side = |name: &str| one[name].as_u64().unwrap();
                size = (side("width"), side("height"));
            }
        }

        // One row of the fields, and one number for each.
        let small = format!("crop=iw:ih/8:0:ih/8,scale={BITS}:1:flags=area,format=gray");
        #[rustfmt::skip]
        let mut args = vec![
            "-copyts", "-f", "mpegts", "-i", &film, "-map", "0:v", "-vf", &small, "-fps_mode", "passthrough", "-f",
            "rawvideo", "-",
        ];
        // From a full second by the clock of the parts, a little before the first of it.
        let from = (sound.first().map_or(0.0, |first| first + OFFSET) - 0.5)
            .max(0.0)
            .floor();
        let filters = format!("aresample=48000:async=1:first_pts={}", from * 48_000.0);
        if !sound.is_empty() {
            #[rustfmt::skip]
            args.extend(["-map", "0:a", "-af", &filters, "-ac", "1", "-f", "s16le", &loud]);
        }
        let pixels = output(ffmpeg(), &args);
        let numbers = pixels.chunks(BITS).map(|fields| {
            let bits = fields.iter().enumerate();
            bits.map(|(bit, light)| usize::from(*light > 128) << bit)
                .sum::<usize>()
        });
        let pictures: Vec<_> = shown.into_iter().zip(numbers).collect();
        assert!(!pictures.is_empty());

        let mut beeps = Vec::new();
        let mut last_loud = None;
        let samples = fs::read(loud).unwrap_or_default();
        for (at, sample) in samples.chunks(2).enumerate() {
            if i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > 1500 {
                if last_loud.is_none_or(|last| at - last > 24_000) {
                    beeps.push(from + at as f64 / 48_000.0 - OFFSET);
                }
                last_loud = Some(at);
            }
        }
        Seen {
            pictures,
            beeps,
            sound,
            size,
            keyframes,
        }
    }

    /// When each piece of sound begins, in two parts one after another.
    async fn sound_in(first: &[u8], second: &[u8]) -> Vec<f64> {
        let joined = [first, second].concat();
        let find = move || {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            io::Write::write_all(&mut file, &joined).unwrap();
            let all = list(file.path().to_str().unwrap(), "packet=codec_type,pts_time");
            let sound = all
                .into_iter()
                .filter(|(_, one)| one["codec_type"] == "audio");
            sound.map(|(time, _)| time).collect()
        };
        spawn_blocking(find).await.unwrap()
    }

    /// Plays all parts in this order, and checks each by its clock and its beeps.
    struct Check<'a> {
        clip: Clip<'a>,
        /// The number of the sound that they pick. None: whatever the server picks.
        picks: Option<usize>,
        /// How many channels are left of it. None: nobody looks.
        channels: Option<u32>,
        way: &'a str,
        size: (u64, u64),
        /// How far the number on a picture can be from its time, in pictures of the film. For those without a
        /// steady rate, or with another one after converting.
        apart: f64,
        /// When its first picture comes.
        begins: f64,
        /// How long a picture can stay before the next part.
        stays: f64,
        /// When it has no more pictures. The last one stays until the end of the film.
        ends: f64,
    }

    impl Check<'_> {
        async fn run(self) {
            let folder = tempfile::tempdir().unwrap();
            let film = self.clip.make(folder.path()).await;
            let mut player = Player::new(&film).await;
            if let Some(sound) = self.picks {
                player.pick(sound).await;
            }
            let name = self.clip.name;
            assert_eq!(
                player.started["way"], self.way,
                "{name}: {}",
                player.started
            );
            let cuts = player.cuts().await;
            let parts = cuts.len() - 1;
            assert!(
                (cuts[parts] - self.clip.seconds).abs() < 0.2,
                "{name}: {cuts:?}"
            );
            let last = cuts[parts] - cuts[parts - 1];
            assert!(last > 1.0, "{name}: a short one at the end: {cuts:?}");

            let place = |part: usize| (cuts[part], cuts[part + 1]);
            let mut whole = Vec::new();
            for part in 0..parts {
                whole.push(player.part(part).await);
            }
            if let Some(channels) = self.channels {
                let path = folder.path().join("part.ts");
                fs::write(&path, &whole[0]).unwrap();
                let sound = &look_into(&path).await.tracks.audio[0];
                assert_eq!(sound.channels, channels, "{name}");
            }
            // The ones in the middle of a long film are like the others.
            let looks = (0..parts).filter(|part| *part < 2 || part + 3 > parts);
            let looks: Vec<usize> = looks.collect();
            join_all(looks.iter().map(async |&part| {
                let name = format!("{name}, part {part}");
                self.check(&name, &see(&whole[part]).await, place(part));
            }))
            .await;
            // From the last to the first, so that no other start has made them.
            let mut jumps = Vec::new();
            for &part in looks.iter().rev().filter(|part| **part > 0) {
                jumps.push((part, player.jump_to(part).await));
            }
            join_all(jumps.iter().map(async |(part, bytes)| {
                let name = format!("{name}, a jump to part {part}");
                self.check(&name, &see(bytes).await, place(*part));
                // It goes on where another FFmpeg has stopped.
                let sound = sound_in(&whole[part - 1], bytes).await;
                // Of a copied picture nobody knows how much sooner it begins, so the sound can come twice, or miss a
                // moment after a picture that stays.
                let longest = if self.way == "sound" { 0.25 } else { 0.022 };
                for pair in sound.windows(2) {
                    let step = pair[1] - pair[0];
                    let fits = (-longest..0.035 + self.stays).contains(&step);
                    assert!(fits, "{name}: the sound has a hole at {pair:?}");
                }
            }))
            .await;
            assert_eq!(get(&player.server, &player.address_of(parts)).await.0, 404);
        }

        fn check(&self, name: &str, seen: &Seen, (start, end): (f64, f64)) {
            let rate = self.clip.rate.split_once('/').map_or_else(
                || self.clip.rate.parse::<f64>().unwrap(),
                |(a, b)| a.parse::<f64>().unwrap() / b.parse::<f64>().unwrap(),
            );
            assert_eq!(seen.size, self.size, "{name}");
            // Safari's engine never shows a part with another one at its very end.
            assert!(
                self.way == "sound" || seen.keyframes == 1,
                "{name}: {}",
                seen.keyframes
            );
            let first = seen.pictures[0].0;
            assert!(
                (first - start.max(self.begins)).abs() < 0.002,
                "{name} starts at {first} and not {start}"
            );
            // Browsers never start when the first part has none, and wait for ever at a later one.
            assert!(
                self.clip.sound.is_none() || !seen.sound.is_empty(),
                "{name} has no sound, not even silence"
            );
            let last = seen.pictures[seen.pictures.len() - 1].0;
            assert!(
                (0.01..0.1 + self.stays).contains(&(end - last)),
                "{name} ends at {last}, not {end}"
            );
            // When the sound is longer, the last picture stays.
            let last = (self.clip.seconds.min(self.ends) * rate).ceil() as usize - 1;
            for (shown, number) in seen.pictures.iter().filter(|(_, number)| *number < last) {
                // They count from 0 again in a long film.
                let round = f64::from(1 << BITS) / rate;
                let apart = shown - *number as f64 / rate;
                let apart = apart - (apart / round).round() * round;
                let most = self.apart / rate + 0.002;
                assert!(
                    apart.abs() <= most,
                    "{name}: picture {number} comes at {shown}"
                );
            }
            // Those at the edge can be cut in two.
            let (from, to) = self.clip.sound.unwrap_or_default();
            let (from, to) = (from.max(start), to.min(end));
            let expected: Vec<f64> = (0..10_000)
                .map(|second| f64::from(second) + self.clip.beep)
                .filter(|time| (from + 0.1..to - 0.1).contains(time))
                .collect();
            let most = 0.02 + self.apart.min(1.0) / rate;
            for time in &expected {
                let is_it = |beep: &&f64| (**beep - time).abs() < most;
                assert!(
                    seen.beeps.iter().any(|beep| is_it(&beep)),
                    "{name}: no beep at {time}: {:?}",
                    seen.beeps
                );
            }
            let is_extra = |beep: &&f64| {
                let is_at_its_time = expected.iter().any(|time| (**beep - time).abs() <= most);
                (from + 0.1..to - 0.1).contains(*beep) && !is_at_its_time
            };
            assert_eq!(seen.beeps.iter().find(is_extra), None, "{name}");
        }
    }

    impl Default for Check<'_> {
        fn default() -> Self {
            Self {
                clip: Clip::default(),
                picks: None,
                channels: None,
                way: "both",
                size: (320, 180),
                apart: 0.0,
                begins: 0.0,
                stays: 0.0,
                ends: f64::MAX,
            }
        }
    }

    #[tokio::test]
    async fn a_picture_that_stays_is_cut_at_its_keyframes() {
        // Three pictures in a row that need later ones, in an MP4 whose index is at the end.
        let how = [&X264[..], &["-g", "50", "-bf", "3", "-c:a", "ac3"]].concat();
        let clip = Clip {
            name: "film.mp4",
            how: &how,
            ..Clip::default()
        };
        let mp4 = Check {
            clip,
            way: "sound",
            ..Check::default()
        };
        let how = [&X264[..], &["-g", "60", "-c:a", "aac"]].concat();
        let clip = Clip {
            how: &how,
            rate: "24000/1001",
            ..Clip::default()
        };
        let copied = Check {
            clip,
            way: "sound",
            ..Check::default()
        };
        // Without its sound, which could stay as it is, from the middle on.
        let short = Check {
            clip: Clip {
                name: "short.mkv",
                seconds: 17.4,
                sound: Some((0.0, 5.5)),
                ..copied.clip.clone()
            },
            way: "sound",
            ..Check::default()
        };
        let clip = Clip {
            name: "silent.mkv",
            how: &X264,
            rate: "25",
            sound: None,
            ..Clip::default()
        };
        let how = [&X264[..], &["-g", "25"]].concat();
        let clip = Clip { how: &how, ..clip };
        let silent = Check {
            clip,
            way: "sound",
            ..Check::default()
        };
        // Nothing changes for a while right before a keyframe, as before a cut in a film without a steady rate. The
        // picture ends before the sound. And it begins two pictures late, as one with pictures out of order can.
        let every_5 = "expr:gte(t,n_forced*5)";
        #[rustfmt::skip]
        let how = [&X264[..], &[
            "-fps_mode", "vfr", "-g", "250", "-sc_threshold", "0", "-force_key_frames", every_5,
        ]].concat();
        let with_sound = [&how[..], &["-c:a", "ac3", "-metadata", "title=Private"]].concat();
        let odd = |name, video, begins, stays| Check {
            clip: Clip {
                name,
                rate: "25",
                seconds: 17.4,
                video,
                how: &with_sound,
                ..Clip::default()
            },
            way: "sound",
            begins,
            stays,
            ..Check::default()
        };
        let held = odd("held.mkv", "select=lt(mod(n\\,125)\\,118)", 0.0, 0.3);
        let mut long_held = odd("long.mkv", "select=lt(mod(n\\,125)\\,100)", 0.0, 1.0);
        (long_held.clip.sound, long_held.clip.how) = (None, &how);
        let ends = odd("ends.mkv", "trim=end=12", 0.0, 5.4);
        let mut late = odd("late.mkv", "select=gte(n\\,2)", 0.08, 0.0);
        // Or FFmpeg moves it back to the start.
        let as_it_is = [&with_sound[..], &["-copyts"]].concat();
        late.clip.how = &as_it_is;
        let how = [
            &X264[..],
            &["-g", "48", "-sc_threshold", "0", "-c:a", "ac3"],
        ]
        .concat();
        let last_sound = Check {
            clip: Clip {
                how: &how,
                ..LAST_SOUND
            },
            way: "sound",
            ..Check::default()
        };
        tokio::join!(mp4.run(), copied.run(), short.run(), silent.run());
        last_sound.run().await;
        tokio::join!(held.run(), long_held.run(), ends.run(), late.run());
    }

    #[tokio::test]
    async fn a_converted_picture_and_its_sound_keep_the_films_time() {
        // 10 bits, 23.976 pictures a second and 5.1 sound, which most films have.
        let how = [
            &X265[..],
            &["-pix_fmt", "yuv420p10le", "-c:a", "ac3", "-ac", "6"],
        ]
        .concat();
        // Long enough that a part begins at another picture than 96 times its number.
        let clip = Clip {
            how: &how,
            rate: "24000/1001",
            seconds: 50.0,
            ..Clip::default()
        };
        let hevc = Check {
            clip,
            ..Check::default()
        };

        // Old TV: two half pictures in one, wide pixels, and a clock that starts anywhere. No index.
        let how = [
            "-c:v",
            "mpeg2video",
            "-q:v",
            "3",
            "-bf",
            "2",
            "-flags",
            "+ildct+ilme",
            "-c:a",
            "mp2",
            "-output_ts_offset",
            "5000",
        ];
        let clip = Clip {
            name: "film.ts",
            size: "720x576",
            rate: "25",
            video: "setfield=tff,setsar=64/45",
            how: &how,
            ..Clip::default()
        };
        let old = Check {
            clip,
            size: (1024, 576),
            ..Check::default()
        };

        let how = [
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-b:v",
            "1M",
            "-c:a",
            "libopus",
            "-ac",
            "8",
        ];
        let clip = Clip {
            name: "film.webm",
            rate: "60",
            how: &how,
            ..Clip::default()
        };
        let vp9 = Check {
            clip,
            ..Check::default()
        };

        // The sound begins later than the picture, and the last part is a longer one.
        let how = [
            "-c:v",
            "libsvtav1",
            "-preset",
            "12",
            "-svtav1-params",
            "log-level=0",
            "-c:a",
            "flac",
        ];
        let clip = Clip {
            // Half a second more than three parts.
            seconds: 12.5,
            rate: "25",
            sound: Some((2.5, f64::MAX)),
            how: &how,
            ..Clip::default()
        };
        let av1 = Check {
            clip,
            ..Check::default()
        };

        // It ends sooner, and twice as many pictures as anyone needs.
        let how = [&X265[..], &["-c:a", "aac"]].concat();
        let clip = Clip {
            name: "film.mp4",
            rate: "100",
            seconds: 17.4,
            sound: Some((0.0, 5.5)),
            how: &how,
            ..Clip::default()
        };
        let short = Check {
            clip,
            apart: 1.0,
            ..Check::default()
        };

        // The picture ends sooner, so a jump can go to where the film has none.
        let clip = Clip {
            name: "ends.mkv",
            seconds: 21.4,
            video: "trim=end=9",
            how: &how,
            ..Clip::default()
        };
        let ends = Check {
            clip,
            ends: 9.0,
            ..Check::default()
        };

        tokio::join!(hevc.run(), old.run(), vp9.run(), av1.run());
        let last_sound = Check {
            clip: Clip {
                how: &how,
                ..LAST_SOUND
            },
            ..Check::default()
        };
        tokio::join!(short.run(), ends.run(), last_sound.run());
    }

    /// The second of two, and another in everything. The first is a tone that never stops, so it has no beeps.
    #[tokio::test]
    async fn another_sound_keeps_the_films_time_too() {
        // `tone`: how long it goes on.
        let two = |tone: f64, how: &str| {
            let tone = format!("-f lavfi -i sine=d={tone} -map 0 -map 2 -map 1 ");
            let how = tone + how;
            how.split(' ').map(str::to_owned).collect::<Vec<_>>()
        };
        let x264 = "-c:v libx264 -preset veryfast -g 48 -sc_threshold 0";
        let x265 = "-c:v libx265 -preset ultrafast -x265-params log-level=none";
        let old = "-c:v mpeg2video -q:v 3 -c:a:0 mp2 -c:a:1 ac3 -ac:a:1 6 -output_ts_offset 5000";
        let whole = (0.0, f64::MAX);
        #[rustfmt::skip]
        let films = [
            // It stays as it is, to the end: that the first one ends sooner says nothing about it.
            ("whole.mkv", "sound", whole, two(5.5, &format!("{x264} -c:a:0 ac3 -c:a:1 aac -ac:a:1 6"))),
            // And the other way round.
            ("short.mp4", "sound", (0.0, 5.5), two(17.4, &format!("{x264} -c:a:0 aac -c:a:1 ac3 -ac:a:1 1"))),
            ("late.mkv", "sound", (2.5, f64::MAX), two(17.4, &format!("{x264} -c:a:0 aac -ac:a:0 6 -c:a:1 flac"))),
            // It could stay as it is, but then the first part would have no sound at all.
            ("later.mkv", "sound", (7.0, f64::MAX), two(17.4, &format!("{x264} -c:a aac"))),
            ("late.mp4", "both", (6.5, 12.8), two(17.4, &format!("{x265} -c:a:0 aac -c:a:1 eac3 -ac:a:1 6"))),
            ("last.mkv", "both", whole, two(5.5, &format!("{x265} -c:a:0 ac3 -ac:a:0 6 -c:a:1 libopus"))),
            ("film.ts", "both", whole, two(17.4, old)),
        ];
        let checks = films.each_ref().map(|(name, way, sound, how)| {
            let how: Vec<&str> = how.iter().map(String::as_str).collect();
            (*name, *way, *sound, how)
        });
        let checks = checks.each_ref().map(|(name, way, sound, how)| {
            let clip = Clip {
                name,
                seconds: 17.4,
                rate: "25",
                sound: Some(*sound),
                how,
                ..Clip::default()
            };
            let check = Check {
                clip,
                picks: Some(2),
                // Converting would leave two.
                channels: (*name == "whole.mkv").then_some(6),
                way,
                ..Check::default()
            };
            check.run()
        });
        join_all(checks).await;
    }

    #[tokio::test]
    async fn people_hear_their_language_or_what_they_pick() {
        let folder = tempfile::tempdir().unwrap();
        let how = "-f lavfi -i sine=d=9.4 -map 0 -map 1 -map 2 -map 1 -map 2 -c:v libx264 -preset veryfast -g 48 -c:a aac \
             -c:a:2 ac3 -disposition:a:0 0 -disposition:a:3 default+comment -metadata:s:a:0 language=eng \
             -metadata:s:a:1 language=ger -metadata:s:a:2 language=fre -metadata:s:a:3 language=eng";
        let clip = Clip {
            name: "film.mp4",
            seconds: 9.4,
            how: &how.split_whitespace().collect::<Vec<_>>(),
            ..Clip::default()
        };
        let film = look_into(&clip.make(folder.path()).await).await;
        let bytes = fs::read(folder.path().join("film.mp4")).unwrap();
        let mut player = Player::with_nothing(TestServer::with_ffmpeg().await).await;
        let add = player
            .server
            .add_film(&player.library, "film", None, &bytes, film);
        add.await;
        let speaks = async |player: &Player, language: Value| {
            let settings = json!({"playback.sound_language": language});
            let save = player
                .server
                .ask(&player.robin, "PATCH /v1/me/settings", settings);
            assert_eq!(save.await.status, 200);
        };
        let why = |started: &Value| {
            let reasons = started["reasons"].as_array().unwrap().iter();
            let reasons = reasons.map(|is| is["message"].as_str().unwrap().to_owned());
            reasons.collect::<Vec<_>>().join(" ")
        };
        let several = "The file has more than one sound track, and not every browser would play the right one.";
        let dolby = "Not every browser plays Dolby Digital sound, which the picked track has.";
        for (language, sound, way, reason) in [
            (Value::Null, 1, "sound", several),
            (json!("de"), 2, "sound", several),
            (json!("fr"), 3, "sound", dolby),
            (json!("en"), 1, "sound", several),
            (json!("es"), 1, "sound", several),
        ] {
            speaks(&player, language).await;
            player.play("film").await;
            let started = &player.started;
            assert_eq!(
                (&started["sound"], &started["way"]),
                (&json!(sound), &json!(way))
            );
            assert_eq!(why(started), reason);
            player.server.app.conversions.end(&player.id).await;
        }
        let is_commentary = |sound: &Value| sound["is_commentary"].as_bool().unwrap();
        let sounds = player.started["sounds"].as_array().unwrap().iter();
        let commentaries: Vec<bool> = sounds.map(is_commentary).collect();
        assert_eq!(commentaries, [false, false, false, true]);
        // What they pick counts more, also the commentary, and also with a new pass.
        speaks(&player, json!("de")).await;
        for sound in [1, 4] {
            player.pick(sound).await;
            assert_eq!(player.started["way"], "sound");
        }
        let day = Duration::from_secs(24 * 60 * 60);
        player.server.app.clock.move_on(day);
        let what = format!("POST /v1/me/playback/{}/pass", player.id);
        let renewed = player.server.ask(&player.robin, &what, Value::Null).await;
        assert_eq!(renewed.body["sound"], 4);
        player.watch(renewed.body);
        player.pick(2).await;

        // It goes on for sure, see `two_can_watch_and_a_third_has_to_wait`.
        player.part(0).await;
        // As many as the server may convert. Another device has to wait.
        let one = player.server.app.conversions.find(&player.id).unwrap();
        let conversions = player.server.app.conversions.clone();
        let is_open = |id: &str, one: Conversion| {
            conversions.open().all.insert(id.to_owned(), one);
        };
        is_open("1", one.clone());
        let elsewhere = player.server.sign_in("robin", testing::PASSWORD).await;
        let film = json!({"title_id": "film"});
        let refused = player.server.ask(&elsewhere, "POST /v1/me/playback", film);
        assert_eq!(refused.await.body["error"], "too_many_conversions");
        // On this one it only takes the place of the one before,
        player.pick(3).await;
        // also when the conversion of that has ended by itself, in a pause,
        conversions.end(&player.id).await;
        is_open("2", one.clone());
        player.pick(2).await;
        conversions.open().all.remove("2");
        // and when it was stopped a moment ago and still ends.
        let ending = player.id.clone();
        conversions.end(&ending).await;
        let stopped = sqlx::query("UPDATE playbacks SET ended = 'stopped'");
        stopped.execute(&player.server.app.db).await.unwrap();
        is_open(&ending, one.clone());
        player.play("film").await;
        conversions.open().all.remove(&ending);
        // But never more than twice as many.
        for id in ["2", "3"] {
            is_open(id, one.clone());
        }
        let refused = player.ask_for(json!(2)).await;
        assert_eq!(refused.body["error"], "too_many_conversions");
        for id in ["1", "2", "3"] {
            conversions.open().all.remove(id);
        }
    }

    #[tokio::test]
    async fn odd_pictures_come_out_right() {
        // A phone: no steady rate, with whole seconds that stay the same, and held upright.
        let how = [&X265[..], &["-fps_mode", "vfr", "-c:a", "aac"]].concat();
        let clip = Clip {
            name: "sideways.mp4",
            size: "180x320",
            rate: "30",
            video: "select=not(between(mod(n\\,200)\\,70\\,130))*gt(mod(n+3\\,7)\\,0),transpose=2",
            how: &how,
            ..Clip::default()
        };
        let folder = tempfile::tempdir().unwrap();
        let sideways = clip.make(folder.path()).await;
        let turned = folder.path().join("film.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-display_rotation", "-90", "-i", sideways.to_str().unwrap(), "-c", "copy", turned.to_str().unwrap(),
        ]);
        let player = Player::new(&turned).await;
        let cuts = player.cuts().await;
        let check = Check {
            clip,
            size: (180, 320),
            apart: 62.0,
            ..Check::default()
        };
        for part in 0..3 {
            let seen = see(&player.jump_to(part).await).await;
            check.check(
                &format!("upright, part {part}"),
                &seen,
                (cuts[part], cuts[part + 1]),
            );
            // It holds a picture until the next, and never shows one too early.
            for (shown, number) in seen.pictures {
                assert!(shown > number as f64 / 30.0 - 0.022, "{number} at {shown}");
            }
        }

        for (name, transfer) in [("hdr10.mkv", "smpte2084"), ("hlg.mkv", "arib-std-b67")] {
            let colors = format!(
                "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc={transfer}:colorspace=bt2020nc"
            );
            let clip = Clip {
                name,
                video: &colors,
                how: &X265,
                seconds: 13.4,
                sound: None,
                ..Clip::default()
            };
            let film = clip.make(folder.path()).await;
            let player = Player::new(&film).await;
            let codes = player.codes();
            assert!(codes.contains(&"hdr"), "{codes:?}");
            let check = Check {
                clip,
                ..Check::default()
            };
            let cuts = player.cuts().await;
            for part in [2, 1] {
                let bytes = player.jump_to(part).await;
                check.check(name, &see(&bytes).await, (cuts[part], cuts[part + 1]));
                let path = folder.path().join("part.ts");
                fs::write(&path, bytes).unwrap();
                let video = look_into(&path).await.tracks.video.unwrap();
                assert_eq!(video.color_transfer.as_deref(), Some("bt709"), "{name}");
                assert_eq!(video.color_primaries.as_deref(), Some("bt709"), "{name}");
                assert_eq!(video.pixel_format.as_deref(), Some("yuv420p"), "{name}");
            }
        }
    }

    /// In all the forms that people have films in, from the look through the library to the last part.
    #[tokio::test]
    async fn the_films_that_people_have_all_play() {
        let mut player = Player::with_nothing(TestServer::with_ffmpeg().await).await;
        let folder = player.server.folder_of(&player.library).await;
        let extras = tempfile::tempdir().unwrap();
        let extra = |name: &str| extras.path().join(name).to_str().unwrap().to_owned();
        let (cover, words, chapters) = (extra("cover.jpg"), extra("words.srt"), extra("chapters"));
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "color=red:s=600x900",
            "-frames:v",
            "1",
            &cover,
        ]);
        fs::write(&words, "1\n00:00:00,000 --> 00:00:09,000\nHello\n").unwrap();
        let two =
            "[CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=5\n[CHAPTER]\nTIMEBASE=1/1\nSTART=5\nEND=9\n";
        fs::write(&chapters, format!(";FFMETADATA1\n{two}")).unwrap();

        let x264 = "-c:v libx264 -preset ultrafast -pix_fmt yuv420p -g 48";
        let x265 = "-c:v libx265 -preset ultrafast -x265-params log-level=none";
        // First a cover, and a sound track that isn't the film's own choice.
        let more = format!(
            "-i {cover} -i {words} -i {chapters} -f lavfi -i sine=d=9.4 -map 2 -map 0 -map 5 -map 1{} -map_chapters 4 \
             {} -c:v:0 copy -disposition:a:0 0 -disposition:a:1 default",
            " -map 3".repeat(20),
            x264.replace(":v", ":v:1"),
        );
        let (small, sound, both) = ((320, 180), "sound", "both");
        const MKV: &str = "container";
        #[rustfmt::skip]
        let films = [
            ("Ten bits.mkv", format!("{x265} -pix_fmt yuv420p10le -c:a aac -ac 6"), both, &["picture_format", MKV][..]),
            ("Small.mp4", format!("{x265} -tag:v hvc1 -c:a aac"), both, &["picture_format"]),
            ("Dolby.mkv", format!("{x264} -c:a ac3 -ac 6"), sound, &["sound_format", MKV]),
            ("Dolby Plus.mkv", format!("{x264} -c:a eac3 -ac 6"), sound, &["sound_format", MKV]),
            ("Cinema.mkv", format!("{x264} -c:a dca -strict -2 -ac 6"), sound, &["sound_format", MKV]),
            ("Lossless.mkv", format!("{x264} -c:a flac"), sound, &["sound_format", MKV]),
            ("Free.mkv", format!("{x264} -c:a libopus"), sound, &["sound_format", MKV]),
            ("New.mkv", "-c:v libsvtav1 -preset 12 -svtav1-params log-level=0 -c:a libopus".into(), both,
                &["picture_format", "sound_format", MKV]),
            ("Old.avi", "-c:v mpeg4 -vtag XVID -bf 2 -q:v 4 -c:a libmp3lame".into(), both, &["picture_format", MKV]),
            ("Windows.wmv", "-c:v wmv2 -q:v 4 -c:a wmav2".into(), both, &["picture_format", "sound_format", MKV]),
            ("Tracks.mkv", format!("{more} -c:a ac3 -c:s srt -attach {words} -metadata:s:t mimetype=font/ttf"), sound,
                &["sound_format", MKV]),
            ("More Tracks.mp4", format!("{more} -c:a aac -c:s mov_text -disposition:v:0 attached_pic"), sound, &["sound_format"]),
            ("Wide pixels.mkv", format!("-vf setsar=64/45 {x264} -c:a ac3"), both, &["sound_format", MKV, "picture_format"]),
            ("Wide.mkv", format!("{x264} -c:a ac3"), sound, &["sound_format", MKV]),
            ("Large.mkv", format!("{x264} -c:a aac"), both, &["picture_size", MKV]),
        ];
        let films = films.map(|(name, how, way, codes)| {
            let (from, to) = match name {
                "Wide pixels.mkv" => ("720x576", (1024, 576)),
                "Wide.mkv" => ("1920x804", (1920, 804)),
                "Large.mkv" => ("4096x1716", (1920, 804)),
                _ => ("320x180", small),
            };
            (name, how, way, codes, from, to)
        });
        let hows = films
            .each_ref()
            .map(|film| film.1.split(' ').collect::<Vec<_>>());
        let mut checks = Vec::new();
        for ((name, _, way, codes, from, to), how) in films.iter().zip(&hows) {
            let clip = Clip {
                name,
                size: from,
                // The large ones take long to make.
                seconds: if to.0 == 1920 { 5.4 } else { 9.4 },
                how,
                ..Clip::default()
            };
            let check = Check {
                clip,
                way,
                size: *to,
                // FFmpeg writes these a moment late.
                apart: match *name {
                    "Windows.wmv" => 1.2,
                    "Old.avi" => 1.0,
                    _ => 0.0,
                },
                ..Check::default()
            };
            checks.push((check, *codes));
        }
        join_all(checks.iter().map(|(check, _)| check.clip.make(&folder))).await;

        // Two hours, whose pictures count from 0 again every 4096.
        let (short, beeps, long) = (
            extra("short.mkv"),
            extra("beeps.ac3"),
            folder.join("Long.mkv"),
        );
        let clip = Clip {
            name: "short.mkv",
            size: "96x54",
            rate: "24000/1001",
            seconds: 4096.0 * 1001.0 / 24000.0,
            sound: None,
            how: &[
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p10le",
            ],
            ..Clip::default()
        };
        clip.make(extras.path()).await;
        let beep = "aevalsrc=if(lt(mod(t\\,1)\\,0.05)\\,0.5*sin(2*PI*1000*t)):s=48000";
        // 125 pieces, with a little silence before the first: exactly 4 seconds.
        run_ffmpeg(&[
            "-f", "lavfi", "-i", beep, "-c:a", "ac3", "-t", "3.99", &beeps,
        ]);
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-stream_loop", "41", "-i", &short, "-stream_loop", "-1", "-i", &beeps, "-map", "0", "-map", "1", "-c",
            "copy", "-shortest", long.to_str().unwrap(),
        ]);
        let clip = Clip {
            name: "Long.mkv",
            seconds: 42.0 * clip.seconds,
            sound: Some((0.0, f64::MAX)),
            ..clip
        };
        let long = Check {
            clip,
            size: (96, 54),
            apart: 1.0,
            ..Check::default()
        };
        checks.push((long, &["picture_format", "sound_format", MKV]));

        scan::look_through_all(player.server.app.clone())
            .await
            .unwrap();
        let mut seen = Vec::new();
        for (check, codes) in &checks {
            let name = check.clip.name;
            let find = sqlx::query_scalar("SELECT title_id FROM files WHERE path LIKE '%/' || ?");
            let title: String = find
                .bind(name)
                .fetch_one(&player.server.app.db)
                .await
                .unwrap();
            player.play(&title).await;
            assert_eq!(
                player.started["way"], check.way,
                "{name}: {}",
                player.started
            );
            assert_eq!(player.codes(), *codes, "{name}");
            let cuts = player.cuts().await;
            let last = cuts.len() - 2;
            assert!(
                (cuts[last + 1] - check.clip.seconds).abs() < 0.2,
                "{name}: {cuts:?}"
            );
            // The first and the last one, and one a minute before the end.
            for part in BTreeSet::from([0, last.saturating_sub(15), last]) {
                let what = format!("{name}, part {part}");
                seen.push((
                    check,
                    what,
                    player.jump_to(part).await,
                    (cuts[part], cuts[part + 1]),
                ));
            }
            player.server.app.conversions.end(&player.id).await;
        }
        join_all(seen.iter().map(async |(check, what, bytes, place)| {
            check.check(what, &see(bytes).await, *place);
        }))
        .await;
    }

    /// Ten minutes that are quick to make, and take many seconds to convert: a busy machine has to have the time to
    /// stop FFmpeg on the way.
    fn long_film(folder: &Path) -> PathBuf {
        let (short, long) = (folder.join("short.mp4"), folder.join("long.mp4"));
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=480x270:r=24:d=10", "-f", "lavfi", "-i", "sine=d=10", "-c:v", "mpeg4",
            "-q:v", "9", "-c:a", "aac", short.to_str().unwrap(),
        ]);
        let short = short.to_str().unwrap();
        #[rustfmt::skip]
        run_ffmpeg(&["-stream_loop", "59", "-i", short, "-t", "600", "-c", "copy", long.to_str().unwrap()]);
        long
    }

    #[tokio::test]
    async fn it_knows_where_the_sound_ends() {
        let folder = tempfile::tempdir().unwrap();
        let whole = long_film(folder.path());
        let short = folder.path().join("short.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-i", whole.to_str().unwrap(), "-t", "279", "-i", whole.to_str().unwrap(), "-map", "0:v", "-map", "1:a",
            "-c", "copy", short.to_str().unwrap(),
        ]);
        for (film, sound_ends) in [(whole, 600.0), (short, 279.0)] {
            let player = Player::new(&film).await;
            let length: i64 = sqlx::query_scalar("SELECT sound_ms FROM files")
                .fetch_one(&player.server.app.db)
                .await
                .unwrap();
            let apart = length as f64 / 1000.0 - sound_ends;
            assert!(apart.abs() < 0.1, "{length}");
            assert!(!see(&player.part(120).await).await.sound.is_empty());
        }
        // Its last piece is nearly a second long.
        let pieces = folder.path().join("pieces.mkv");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=64x36:r=10:d=15", "-f", "lavfi", "-i",
            "sine=r=48000:d=12.8,asetnsamples=n=48000:p=0", "-c:v", "mpeg4", "-c:a", "pcm_s16le",
            pieces.to_str().unwrap(),
        ]);
        let player = Player::new(&pieces).await;
        let length: i64 = sqlx::query_scalar("SELECT sound_ms FROM files")
            .fetch_one(&player.server.app.db)
            .await
            .unwrap();
        assert_eq!(length, 12_800);
    }

    #[tokio::test]
    async fn it_stays_near_the_viewer() {
        let folder = tempfile::tempdir().unwrap();
        let player = Player::new(&long_film(folder.path())).await;
        // About 15 parts, and some more on a machine that is too busy to stop FFmpeg at once. Not the whole film.
        let assert_near = |first: usize| {
            let made = player.parts();
            let is_near = made.iter().all(|part| (first..first + 40).contains(part));
            assert!(is_near, "{made:?}");
        };
        until(async || player.is_waiting()).await;
        assert_near(0);
        for folder in fs::read_dir(player.folder()).unwrap() {
            let rights = folder.unwrap().metadata().unwrap().permissions().mode();
            assert_eq!(
                rights & 0o777,
                0o700,
                "others on this machine can't see what anyone watches"
            );
        }
        assert_eq!(player.part(8).await, player.part(8).await);
        // Less than 30 seconds are left.
        let last = *player.parts().last().unwrap();
        player.part(last - 5).await;
        until(async || player.parts().contains(&(last + 5))).await;
        until(async || player.is_waiting()).await;
        // Behind by more than a minute, and then far ahead.
        player.part(last + 5).await;
        until(async || !player.parts().contains(&(last - 11))).await;
        assert!(player.parts().contains(&(last - 9)));
        player.part(100).await;
        until(async || player.is_waiting()).await;
        assert_near(100);
        // One that was made and then removed.
        player.part(1).await;
        // Someone who drags along the bar: only the place that was asked for last counts, also when the request for
        // it gets through first.
        let (first, last) = tokio::join!(player.status(60), player.status(140));
        assert!([200, 503].contains(&first), "{first}");
        assert_eq!(last, 200);
        let conversions = &player.server.app.conversions;
        let (old, new) = (conversions.new_request(), conversions.new_request());
        assert!(matches!(
            conversions.part(&player.id, None, 90, new).await,
            Part::Ready(_)
        ));
        assert!(matches!(
            conversions.part(&player.id, None, 20, old).await,
            Part::NotNow
        ));
        player.part(91).await;
        assert_eq!(player.programs().len(), 1);
        // One request hears that its part is ready, and before it opens that, another one goes far away.
        let ready = conversions.part(&player.id, None, 91, conversions.new_request());
        let Part::Ready(path) = ready.await else {
            panic!("it was there a moment ago");
        };
        player.part(20).await;
        assert!(!path.exists());
        let (app, request) = (player.server.app.clone(), Request::new(Body::empty()));
        let sent = playback::send_part(app, [0; 32], 0, path, request).await;
        let status = sent.unwrap_or_else(IntoResponse::into_response).status();
        assert_eq!(status, 503, "the player asks again");
    }

    #[tokio::test]
    async fn nothing_is_left_of_it_however_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let film = long_film(folder.path());
        for how in ["stop", "stop as admin", "access", "unused", "server"] {
            let player = Player::new(&film).await;
            // The harder case: killing alone does nothing to one that waits, unless it is the right signal.
            until(async || player.is_waiting()).await;
            let server = &player.server;
            let conversions = server.app.conversions.clone();
            match how {
                "stop" => {
                    let what = format!("DELETE /v1/me/playback/{}", player.id);
                    assert_eq!(
                        server.ask(&player.robin, &what, Value::Null).await.status,
                        204
                    );
                    assert!(player.is_gone(), "it is gone before the answer");
                }
                "stop as admin" => {
                    let what = format!("DELETE /v1/playback/{}", player.id);
                    assert_eq!(
                        server.ask(&player.admin, &what, Value::Null).await.status,
                        204
                    );
                    assert!(player.is_gone(), "it is gone before the answer");
                }
                "access" => {
                    let nothing = json!({"libraries": []});
                    server.change(&player.admin, &player.account, nothing).await;
                    let start = server.app.clock.now();
                    until(async || player.is_gone()).await;
                    // And long before the time after which it would end without anyone asking for it.
                    assert!(server.app.clock.now() - start < UNUSED / 2);
                    // The film was cut off, so getting the access back doesn't start it again.
                    let library = json!({"libraries": [player.library]});
                    server.change(&player.admin, &player.account, library).await;
                    assert_eq!(player.status(100).await, 404);
                    assert_eq!(player.ended().await, "access_lost");
                }
                "unused" => server.app.clock.move_on(Duration::from_secs(90)),
                _ => {
                    conversions.stop().await;
                    assert!(player.is_gone(), "it is gone before the server is");
                    assert!(!player.folder().exists());
                }
            }
            until(async || player.is_gone()).await;
            let status = player.status(100).await;
            let expected = match how {
                "unused" => 200,
                "server" => 503,
                _ => 404,
            };
            assert_eq!(status, expected, "{how}");
            if expected == 404 {
                // Like one that never was, for the playlist too.
                let made_up = get(&player.server, "/s/rf_v_made-up/index.m3u8").await;
                assert_eq!(get(&player.server, &player.address).await, made_up);
                assert_eq!(made_up.1["access-control-allow-origin"], "*");
            }
        }
    }

    #[tokio::test]
    async fn one_that_fails_starts_again_once_and_then_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let film = long_film(folder.path());
        let kill = |player: &Player| {
            for id in player.programs() {
                // SAFETY: it only sends a signal, to a program that this test started.
                unsafe { libc::kill(id, libc::SIGKILL) };
            }
        };
        let player = Player::new(&film).await;
        until(async || player.is_waiting()).await;
        for _ in 0..3 {
            let last = *player.parts().last().unwrap();
            kill(&player);
            player.part(last + 2).await;
            assert_eq!(player.ended().await, Value::Null);
        }

        for (is_full, expected) in [(false, "conversion_failed"), (true, "disk_full")] {
            let player = Player::new(&film).await;
            until(async || player.is_waiting()).await;
            // From now on nobody can read the film.
            let path: String = sqlx::query_scalar("SELECT path FROM files")
                .fetch_one(&player.server.app.db)
                .await
                .unwrap();
            fs::write(folder.path().join("nonsense"), "nonsense").unwrap();
            fs::rename(folder.path().join("nonsense"), path).unwrap();
            player
                .server
                .app
                .conversions
                .is_disk_full
                .store(is_full, SeqCst);
            kill(&player);
            assert_eq!(player.status(40).await, 404);
            assert_eq!(player.ended().await, expected);
            until(async || player.is_gone()).await;
            assert_eq!(
                player.press_play().await.status,
                if is_full { 409 } else { 201 }
            );
        }
    }

    #[tokio::test]
    async fn when_no_part_ever_comes_the_player_hears_that_it_is_over() {
        let folder = tempfile::tempdir().unwrap();
        let film = long_film(folder.path());
        for how in ["hangs", "makes nothing", "is cut off"] {
            let place = folder.path().join(how);
            fs::create_dir(&place).unwrap();
            let real = ffmpeg();
            let script = format!(
                "#!/bin/sh\ncd '{}'\ncase \"$*\" in *segment_list*)\n[ -e hangs ] && printf 1 >>hangs && exec /bin/sleep 1000\n\
                 [ -e 'makes nothing' ] && exit 0\n\
                 [ -e 'is cut off' ] && {{ echo '100.ts,400.000000,401.000000'; exit 1; }}\nesac\nexec '{}' \"$@\"\n",
                place.display(),
                real.display(),
            );
            fs::write(place.join("ffmpeg"), script).unwrap();
            fs::set_permissions(place.join("ffmpeg"), fs::Permissions::from_mode(0o755)).unwrap();
            symlink(real.with_file_name("ffprobe"), place.join("ffprobe")).unwrap();
            let mut server = TestServer::with_ffmpeg().await;
            server.use_ffmpeg(place.join("ffmpeg")).await;
            let player = Player::on(server, &film).await;
            player.part(0).await;
            fs::write(place.join(how), "").unwrap();
            let time = async {
                // It gets two starts, and only one that hangs needs the time to go on. Not a moment more: the pass
                // ends too, after 2 hours.
                for starts in 1..=2 {
                    if how == "hangs" {
                        until(async || fs::read(place.join(how)).unwrap().len() == starts).await;
                        player.server.app.clock.move_on(Duration::from_secs(60));
                    }
                }
            };
            let (status, ()) = tokio::join!(player.status(100), time);
            assert_eq!(status, 404, "{how}");
            assert_eq!(player.ended().await, "conversion_failed", "{how}");
            until(async || player.is_gone()).await;
        }
    }

    #[tokio::test]
    async fn two_can_watch_and_a_third_has_to_wait() {
        let folder = tempfile::tempdir().unwrap();
        let mut player = Player::new(&long_film(folder.path())).await;
        let first = player.started.clone();
        let second = player.press_play().await;
        assert_eq!(second.status, 201);
        // Each has its own place in the film. And both go on for sure: a new one ends when it looks for its playback
        // session before that is saved, and the first request for a part starts it again.
        player.watch(second.body.clone());
        player.part(100).await;
        player.watch(first.clone());
        player.part(50).await;
        let elsewhere = player.server.sign_in("robin", testing::PASSWORD).await;
        let play = async |player: &Player| {
            let film = json!({"title_id": "film"});
            let ask = player.server.ask(&elsewhere, "POST /v1/me/playback", film);
            ask.await
        };
        let refused = play(&player).await;
        assert_eq!(
            (refused.status, &refused.body["error"]),
            (409, &json!("too_many_conversions"))
        );
        until(async || player.programs().len() == 2).await;

        // The first pauses for long, and someone else takes the place. Then it goes on all the same.
        let clock = player.server.app.clock.clone();
        clock.move_on(Duration::from_secs(60));
        player.watch(second.body);
        player.part(101).await;
        clock.move_on(Duration::from_secs(40));
        until(async || player.programs().len() == 1).await;
        // Its place is free once its files are gone too.
        let mut third = Value::Null;
        until(async || {
            let answer = play(&player).await;
            third = answer.body;
            answer.status == 201
        })
        .await;
        player.watch(third);
        player.part(0).await;
        player.watch(first);
        player.part(51).await;
        until(async || player.programs().len() == 3).await;

        // But not without end: at most twice as many. These only wait for a first request.
        let mut db = player.server.app.db.acquire().await.unwrap();
        let file = titles::files_of(&mut db, &["film"])
            .await
            .unwrap()
            .remove(0);
        drop(db);
        let film = |playback: &str| Film {
            playback: playback.to_owned(),
            file: file.clone(),
            plan: Plan::new(
                Way::Both,
                &file.tracks(),
                file.tracks().sound(),
                "",
                file.duration_ms,
                None,
                i64::MAX,
            )
            .unwrap(),
        };
        let app = &player.server.app;
        // Two that press play at the same moment have both heard that there was room.
        assert_eq!(
            Conversions::start(app, film("start"), false),
            Err(Refusal::TooMany)
        );
        // One that stays, because the server looks for the playback session of every other all the time.
        let one = app.conversions.find(&player.id).unwrap();
        app.conversions.open().all.insert("fourth".to_owned(), one);
        assert_eq!(
            Conversions::go_on(app, film("fifth")).await,
            Err(Refusal::TooMany)
        );
        app.conversions.open().all.remove("fourth");
        assert_eq!(Conversions::go_on(app, film("fifth")).await, Ok(()));

        // Too old, and with a new pass.
        clock.move_on(Duration::from_secs(24 * 3600));
        assert_eq!(player.status(51).await, 404);
        until(async || player.is_gone()).await;
        let what = format!("POST /v1/me/playback/{}/pass", player.id);
        let renewed = player.server.ask(&player.robin, &what, Value::Null).await;
        assert_eq!(renewed.status, 200, "{}", renewed.body);
        let old = player.address.clone();
        player.watch(renewed.body);
        player.part(52).await;
        assert_eq!(get(&player.server, &old).await.0, 404);

        player
            .server
            .app
            .conversions
            .is_disk_full
            .store(true, SeqCst);
        let refused = player.press_play().await;
        assert_eq!(
            (refused.status, &refused.body["error"]),
            (409, &json!("disk_full"))
        );
    }

    #[tokio::test]
    async fn going_on_after_a_pause_can_be_refused_for_now_and_not_for_good() {
        let folder = tempfile::tempdir().unwrap();
        let player = Player::new(&long_film(folder.path())).await;
        let app = player.server.app.clone();
        let refused = async |player: &Player| {
            let (status, _, body) = get(&player.server, &player.address_of(100)).await;
            let part: Value = serde_json::from_slice(&body).unwrap_or_default();
            let about = player.about().await;
            assert_eq!(about["ended"], Value::Null);
            assert_eq!(
                part["error"], about["refused"],
                "the page hears what the player did"
            );
            (status, about["refused"].clone())
        };
        let set_full = |is_full| app.conversions.is_disk_full.store(is_full, SeqCst);

        // Nothing is in the way of what is converted already.
        set_full(true);
        assert_eq!(player.about().await["refused"], Value::Null);
        app.conversions.end(&player.id).await;
        assert_eq!(refused(&player).await, (409, json!("disk_full")));
        assert!(player.is_gone(), "nothing was started");
        set_full(false);
        assert_eq!(player.about().await["refused"], Value::Null);
        player.part(100).await;

        // Four others go on: twice as many as the limit.
        let one = app.conversions.find(&player.id).unwrap();
        app.conversions.end(&player.id).await;
        for other in ["1", "2", "3", "4"] {
            app.conversions
                .open()
                .all
                .insert(other.to_owned(), one.clone());
        }
        assert_eq!(refused(&player).await, (409, json!("too_many_conversions")));
        app.conversions.open().all.remove("4");
        player.part(100).await;
        assert_eq!(player.about().await["refused"], Value::Null);
    }

    /// This person may not see everything that can be at the place where the film was when they began.
    #[tokio::test]
    async fn a_jump_never_leads_to_another_film_at_the_old_place() {
        let mut player = Player::with_nothing(TestServer::with_ffmpeg().await).await;
        let folder = player.server.folder_of(&player.library).await;
        let how = [
            &X264[..],
            &["-g", "10", "-sc_threshold", "0", "-c:a", "aac"],
        ]
        .concat();
        let mine = Clip {
            name: "Mine (1999).mkv",
            size: "64x36",
            rate: "10",
            seconds: 200.0,
            how: &how,
            ..Clip::default()
        };
        // The number on each of its pictures is another one.
        let other = Clip {
            name: "Other (2001).mkv",
            video: "negate",
            ..mine.clone()
        };
        let (mine, other) = (mine.make(&folder).await, other.make(&folder).await);
        let app = player.server.app.clone();
        let look = async || scan::look_through_all(app.clone()).await.unwrap();
        look().await;
        let title = "SELECT title_id FROM files WHERE path = ?";
        let title: String = sqlx::query_scalar(title)
            .bind(mine.to_str())
            .fetch_one(&app.db)
            .await
            .unwrap();
        player.play(&title).await;
        // So that what is asked for next is made by an FFmpeg that starts then.
        player.part(45).await;
        let first_number = async |part| see(&player.part(part).await).await.pictures[0].1;

        fs::create_dir(folder.join("Moved")).unwrap();
        fs::rename(&mine, folder.join("Moved/Mine (1999).mkv")).unwrap();
        look().await;
        fs::rename(&other, &mine).unwrap();
        assert_eq!(
            first_number(1).await,
            40,
            "the film that they play, where it is now"
        );

        // The same after its file got something else in it. It is cut at other places, so what the player knows of the
        // one before leads nowhere, and it has to ask for the playlist again.
        let named = async || {
            let text = get(&player.server, &player.address).await.2;
            let text = String::from_utf8(text.to_vec()).unwrap();
            let part = text.lines().find(|line| line.starts_with("0.ts")).unwrap();
            player.address.replace("index.m3u8", part)
        };
        let status = async |address: &str| get(&player.server, address).await.0;
        let before = named().await;
        let clip = Clip {
            name: "longer.mkv",
            size: "64x36",
            rate: "10",
            seconds: 210.0,
            video: "negate",
            how: &how,
            ..Clip::default()
        };
        let longer = clip.make(folder.parent().unwrap()).await;
        fs::rename(longer, folder.join("Moved/Mine (1999).mkv")).unwrap();
        look().await;
        // One before all that were asked for: a busy machine can have made later ones already.
        assert_eq!(status(&before).await, 404);
        assert_eq!(status(&named().await).await, 200);
        let length = *player.cuts().await.last().unwrap();
        assert!(length > 209.0, "{length}");
    }

    #[tokio::test]
    async fn a_part_is_whole_when_ffmpeg_says_that_it_is_ready() {
        let folder = tempfile::tempdir().unwrap();
        let how = [&X264[..], &["-g", "10", "-c:a", "aac"]].concat();
        let film = Clip {
            size: "64x36",
            rate: "10",
            seconds: 200.0,
            how: &how,
            ..Clip::default()
        };
        let film = film.make(folder.path()).await;
        // One start of FFmpeg doesn't make them all, and nobody notices.
        let player = Player::new(&film).await;
        let cuts = player.cuts().await;
        assert!(cuts.len() > MOST_PARTS + 5);
        for (part, start) in cuts[..cuts.len() - 1].iter().enumerate() {
            let bytes = player.part(part).await;
            if part > MOST_PARTS - 2 {
                let first = see(&bytes).await.pictures[0].0;
                assert!((first - start).abs() < 0.002, "{part}: {first}");
            }
        }

        let server = TestServer::with_ffmpeg().await;
        // Copied, because that is so fast that the first look comes in time.
        let keyframes = (0..50).map(|part| part * PART).collect();
        let about = look_into(&film).await;
        let plan = Plan::new(
            Way::Sound,
            &about.tracks,
            about.tracks.sound(),
            "",
            about.duration_ms,
            Some(keyframes),
            i64::MAX,
        );
        let parts = folder.path().join("parts");
        fs::create_dir(&parts).unwrap();
        let (before, after) = plan.unwrap().arguments(0, &parts, 4);
        let before: Vec<&str> = before.iter().map(String::as_str).collect();
        let film = fs::File::open(film).unwrap();
        let ffmpeg = &server.app.ffmpeg;
        let mut command = ffmpeg
            .command(Program::Ffmpeg, film, 1 << 30, &before)
            .unwrap();
        let mut running = command.args(after).stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(running.stdout.take().unwrap()).lines();
        let mut sizes = Vec::new();
        let size = |part: &Path| fs::metadata(part).unwrap().len();
        while let Some(line) = lines.next_line().await.unwrap() {
            let part = parts.join(line.split(',').next().unwrap());
            sizes.push((size(&part), part));
        }
        assert!(running.wait().await.unwrap().success());
        assert_eq!(sizes.len(), MOST_PARTS + 2);
        for (seen, part) in sizes {
            assert_eq!(seen, size(&part), "{part:?}");
        }
    }

    #[test]
    fn a_plan_is_never_endless_and_knows_its_parts() {
        let plan = |change: fn(&mut Tracks), duration| {
            let mut tracks = testing::Film::default().tracks;
            change(&mut tracks);
            Plan::new(
                Way::Both,
                &tracks,
                tracks.sound(),
                "matroska,webm",
                duration,
                None,
                i64::MAX,
            )
        };
        assert!(plan(|tracks| tracks.video = None, Some(1000)).is_none());
        for duration in [
            None,
            Some(0),
            Some(-5),
            Some(i64::MAX),
            Some(LONGEST / 1000 + 1),
        ] {
            assert!(plan(|_| (), duration).is_none(), "{duration:?}");
        }
        // Two days: too many cuts for one start, and what it gets still fits in an argument.
        let longest = plan(|_| (), Some(LONGEST / 1000)).unwrap();
        assert_eq!(longest.parts(), 43_200);
        let (_, after) = longest.arguments(20_000, Path::new("/films 100%"), 4);
        assert!(after.iter().all(|one| one.len() < 100_000));
        assert_eq!(after.last().unwrap(), "file:/films 100%%/%d.ts");
        // As FFmpeg said it on a full disk, and then with room.
        let five = plan(|_| (), Some(20_000)).unwrap();
        for (line, expected) in [
            ("0.ts,0.000000,3.461800", Some((0, false))),
            ("0.ts,0.000000,4.021333", Some((0, true))),
            ("4.ts,16.000000,19.500000", Some((4, false))),
            ("4.ts,16.000000,20.010667", Some((4, true))),
            ("5.ts,20.000000,24.000000", None),
            ("0.ts", None),
            ("", None),
        ] {
            assert_eq!(five.ready(line), expected, "{line}");
        }
        // No last part with only one picture.
        let little_more = plan(|_| (), Some(8_021)).unwrap();
        assert_eq!(little_more.cuts, [0, 4 * SECOND, 8_033_333]);
        // One picture.
        let one = plan(|_| (), Some(1)).unwrap();
        assert_eq!((one.parts(), one.cuts[1]), (1, 33_333));
    }

    #[test]
    fn sizes_and_rates() {
        for (width, height, shape, rotation, expected) in [
            (3840, 2160, None, 0, (1920, 1080)),
            (3840, 1600, Some("1:1"), 0, (1920, 800)),
            (1440, 1080, Some("4:3"), 0, (1920, 1080)),
            (720, 576, Some("64:45"), 0, (1024, 576)),
            (720, 480, Some("8:9"), 0, (640, 480)),
            (720, 480, Some("0:1"), 0, (720, 480)),
            (720, 480, Some("1:4000"), 0, (720, 480)),
            (3840, 2160, None, 90, (1080, 1920)),
            (1080, 1920, None, 0, (1080, 1920)),
            (853, 479, None, 0, (854, 480)),
            (100_000, 1, None, 0, (1920, 2)),
            (0, 0, None, 0, (2, 2)),
        ] {
            let video = Video {
                width,
                height,
                pixel_shape: shape.map(str::to_owned),
                rotation,
                ..Video::default()
            };
            assert_eq!(
                size(&video),
                expected,
                "{width}x{height} {shape:?} {rotation}"
            );
        }
        for (film, expected) in [
            (Some(23.976), (24000, 1001)),
            (Some(24.0), (24, 1)),
            (Some(25.0), (25, 1)),
            (Some(29.87), (30000, 1001)),
            (Some(59.94), (60000, 1001)),
            (Some(100.0), (50, 1)),
            (Some(119.88), (60000, 1001)),
            (Some(12.0), (12, 1)),
            (Some(17.3), (24000, 1001)),
            (Some(90_000.0), (30, 1)),
            (Some(f64::NAN), (30, 1)),
            (None, (30, 1)),
        ] {
            assert_eq!(rate(film), expected, "{film:?}");
        }
        // Every part begins with the first picture that isn't before it, however far.
        for part in 0..100_000 {
            let start = time_of(first_picture(part, (24000, 1001)), (24000, 1001)) - part * PART;
            assert!((0..41_709).contains(&start), "{part}: {start}");
        }
    }
}
