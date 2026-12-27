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
    ffmpeg::Program,
    playback,
    probe::{Audio, Tracks, Video},
    settings::Settings,
    titles::{self, TitleFile},
};

/// In microseconds, as all times of a film in here and in `keyframes.rs`.
pub const SECOND: i64 = 1_000_000;
/// How long one part is, or at least when the picture stays as it is.
pub const PART: i64 = 4 * SECOND;
/// Nobody films for longer than two days. The playlist of a file that says so would have no end.
const LONGEST: i64 = 48 * 3600 * SECOND;
/// One start of FFmpeg makes no more, because it gets the place of every cut as one argument.
const MOST_PARTS: usize = 5000;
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
/// How often a conversion looks whether its pass still works.
const LOOK_EVERY: Duration = Duration::from_secs(3);
const LONGEST_END: Duration = Duration::from_secs(1);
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
    AsIs,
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
fn size(video: &Video) -> (u64, u64) {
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
    if video.rotation % 180 != 0 {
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
    // From the first moment on, whatever the film has there: it holds the first picture until the next.
    let _ = write!(
        filters,
        "fps={pictures}/{seconds}:start_time=0,scale={width}:{height}:out_range=tv,setsar=1,"
    );
    let is_hdr = decide::is_hdr(video);
    if is_hdr || video.color_primaries.as_deref() == Some("bt2020") {
        // `zscale` refuses what isn't said, and many files leave some of it out.
        let or = |said: &Option<String>, usual: &str| {
            let known = |is: &&String| {
                [
                    "bt2020",
                    "bt2020nc",
                    "bt2020c",
                    "bt709",
                    "smpte2084",
                    "arib-std-b67",
                    "bt2020-10",
                    "bt2020-12",
                ]
                .contains(&&***is)
            };
            said.as_ref()
                .filter(known)
                .map_or(usual, String::as_str)
                .to_owned()
        };
        let _ = write!(
            filters,
            "setparams=color_primaries={}:color_trc={}:colorspace={},",
            or(&video.color_primaries, "bt2020"),
            or(&video.color_transfer, "bt2020-10"),
            or(&video.color_space, "bt2020nc"),
        );
        // After making it smaller: this is the most work of all.
        filters += if is_hdr {
            "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,"
        } else {
            "zscale=p=bt709:t=bt709:m=bt709:r=tv,"
        };
    }
    // When the picture ends before the film does, the last one stays.
    filters += "format=yuv420p,tpad=stop=-1:stop_mode=clone";
    filters
}

impl Plan {
    /// None: the file doesn't say what it takes, such as how long it is. `keyframes`: where the picture is cut when
    /// it stays as it is. `sound_length`: see `keyframes::sound_length`.
    pub fn new(
        way: Way,
        tracks: &Tracks,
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
        let sound = match tracks.audio.first() {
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
                cuts.push(length);
                (cuts, Picture::AsIs)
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

    /// The part that FFmpeg says is ready, such as `12.ts,48.000000,52.021000`: its name, and from when to when it
    /// goes. None: it says something else, or it couldn't write all of it. On a full disk it says that too.
    fn ready(&self, line: &str) -> Option<usize> {
        let mut values = line.split(',');
        let part = values.next()?.strip_suffix(".ts")?.parse().ok()?;
        let end: f64 = values.nth(1)?.parse().ok()?;
        let planned = *self.cuts.get(part + 1)?;
        // Nobody knows how long a copied picture is at the end.
        let is_open = part + 1 == self.parts() && matches!(self.picture, Picture::AsIs);
        let is_whole = is_open || (end * SECOND as f64) as i64 >= planned - SECOND / 5;
        is_whole.then_some(part)
    }

    /// The whole playlist: every part of the film, before any is made. So a player can go anywhere at once.
    pub fn playlist(&self) -> String {
        let lengths = || self.cuts.windows(2).map(|cuts| cuts[1] - cuts[0]);
        let longest = lengths().max().unwrap_or_default();
        let mut text = format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:0\n",
            up(longest, SECOND)
        );
        for (part, length) in lengths().enumerate() {
            let _ = writeln!(text, "#EXTINF:{},\n{part}.ts", seconds(length));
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
            Picture::AsIs => (start - 1000, start - 1000, SECOND / 4),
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
        let is_over = |ends: i64| ends < start + SECOND;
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
            Picture::AsIs => {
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
        let next = first + 1..self.parts().min(first + MOST_PARTS);
        let cuts: Vec<String> = next.map(|part| seconds(self.cuts[part] - zero)).collect();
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

/// Why a film can't be converted now.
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

    /// Whether a new film may be converted now. `start` asks again, because this can take a moment.
    pub async fn may_start(app: &App) -> Result<(), Refusal> {
        let conversions = app.conversions.clone();
        if conversions.open().all.len() >= conversions.most {
            return Err(Refusal::TooMany);
        }
        let room = spawn_blocking(move || conversions.room()).await;
        if room.unwrap_or_default() < ROOM {
            return Err(Refusal::DiskFull);
        }
        Ok(())
    }

    /// Starts converting from the beginning, for someone who pressed play: the player asks soon.
    pub fn start(app: &App, film: Film) -> Result<(), Refusal> {
        Self::open_one(app, film, true)
    }

    /// The conversion of this playback session, or a new one that starts with the first part that is asked for.
    /// Also above the limit: whoever paused for long goes on with a film they were watching.
    pub fn go_on(app: &App, film: Film) -> Result<(), Refusal> {
        Self::open_one(app, film, false)
    }

    fn open_one(app: &App, film: Film, is_new: bool) -> Result<(), Refusal> {
        let conversions = &app.conversions;
        let mut open = conversions.open();
        if open.is_over {
            return Err(Refusal::Stopping);
        }
        // Someone else asked in the meantime.
        if open.all.contains_key(&film.playback) {
            return Ok(());
        }
        if is_new && open.all.len() >= conversions.most {
            return Err(Refusal::TooMany);
        }
        let (send, messages) = mpsc::unbounded_channel();
        let (gone, is_gone) = watch::channel(());
        let plan = Arc::new(film.plan);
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
            .map(|conversion| conversion.plan.playlist())
    }

    /// The number of a request that has just come in. Checking its pass takes a moment, and so an older one, from
    /// before a jump, can get to the conversion after a newer one.
    pub fn new_request(&self) -> u64 {
        self.requests.fetch_add(1, SeqCst)
    }

    /// Waits until a part is ready, for as long as that takes.
    pub async fn part(&self, playback: &str, part: usize, request: u64) -> Part {
        let Some(conversion) = self.find(playback) else {
            return Part::NoConversion;
        };
        if part >= conversion.plan.parts() {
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
    is_waiting: bool,
}

impl Run {
    /// Stops it or lets it go on. It holds its place without using the processor.
    fn wait(&mut self, wait: bool) {
        if self.is_waiting == wait {
            return;
        }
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

    /// Whether anyone still needs this, and may have it.
    async fn look(&mut self) -> Result<(), End> {
        self.waiting.retain(|wanted| !wanted.answer.is_closed());
        let is_unused = (self.app.clock.now() - self.asked_at).abs() >= UNUSED;
        if is_unused && self.waiting.is_empty()
            || !playback::still_works(&self.app, &self.playback).await
        {
            return Err(End::Unneeded);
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
        let opened = titles::open_path(&self.app, &self.file.library_id, &self.file.path).await;
        // Its disk can come back, so this isn't the end of the playback session.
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
            is_waiting: false,
        })
    }

    /// FFmpeg says that a part is ready.
    async fn keep(&mut self, line: &str) -> Result<(), End> {
        let (Some(run), Some(part)) = (&mut self.run, self.plan.ready(line)) else {
            return Ok(());
        };
        run.next = part + 1;
        let had_places_to = run.first + MOST_PARTS;
        let path = run.folder.join(format!("{part}.ts"));
        self.has_failed = false;
        if let Some(old) = self.parts.insert(part, path.clone()) {
            remove(vec![old]).await;
        }
        for wanted in self.waiting.extract_if(.., |wanted| wanted.part == part) {
            let _ = wanted.answer.send(Some(path.clone()));
        }
        if part + 1 == had_places_to && part + 1 < self.plan.parts() {
            // This one would never cut again.
            return self.start(part + 1).await;
        }
        Ok(())
    }

    /// Everything is made, or FFmpeg failed. Then it gets one new start for each part.
    async fn run_ended(&mut self) -> Result<(), End> {
        let next = self.run.as_ref().map_or(0, |run| run.next);
        self.end_run().await;
        if next >= self.plan.parts() {
            return Ok(());
        }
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
        let ahead = self.plan.cuts[run.next.min(self.plan.parts())] - self.plan.cuts[self.viewer];
        if ahead >= FAR_AHEAD {
            run.wait(true);
        } else if ahead <= AHEAD {
            run.wait(false);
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
    use std::{collections::BTreeSet, net::SocketAddr, panic::Location};

    use axum::{
        body::{Body, Bytes, to_bytes},
        extract::ConnectInfo,
        http::{HeaderMap, Request},
    };
    use serde_json::{Value, json};
    use tokio::time::sleep;
    use tower::ServiceExt;

    use super::*;
    use crate::testing::{
        self, Answer, TestServer, ffmpeg, look_into, run_ffmpeg, with_low_priority,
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
        /// The codecs and what else the file needs.
        how: &'a [&'a str],
    }

    impl Default for Clip<'_> {
        fn default() -> Self {
            Self {
                name: "film.mkv",
                size: "320x180",
                rate: "24",
                seconds: 25.4,
                video: "null",
                sound: Some((0.0, f64::MAX)),
                how: &[],
            }
        }
    }

    impl Clip<'_> {
        fn make(&self, folder: &Path) -> PathBuf {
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
            let sound = format!(
                "aevalsrc=if(lt(mod(t+{from}\\,1)\\,0.05)\\,0.5*sin(2*PI*1000*t)):s=48000:d={length}"
            );
            let mut args = vec!["-f", "lavfi", "-i", &picture];
            if self.sound.is_some() {
                args.extend(["-itsoffset", &later, "-f", "lavfi", "-i", &sound]);
            }
            args.extend(self.how);
            args.push(path.to_str().unwrap());
            run_ffmpeg(&args);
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

    /// The tests that convert take turns, because others beside them measure how long something takes.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// `robin`, who plays the film.
    struct Player {
        server: TestServer,
        admin: String,
        robin: String,
        /// Robin's account.
        account: String,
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
            let server = TestServer::with_ffmpeg().await;
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Films").await;
            let account = server.add(&admin, "robin", "regular").await;
            let rights = json!({"libraries": [library]});
            server.change(&admin, &account, rights).await;
            let robin = server.sign_in("robin", testing::PASSWORD).await;
            let bytes = fs::read(film).unwrap();
            let about = look_into(film);
            server.add_film(&library, "film", None, &bytes, about).await;
            let mut player = Self {
                server,
                admin,
                robin,
                account,
                id: String::new(),
                address: String::new(),
                started: Value::Null,
            };
            let started = player.press_play().await;
            assert_eq!(started.status, 201, "{}", started.body);
            player.watch(started.body);
            player
        }

        async fn press_play(&self) -> Answer {
            let film = json!({"title_id": "film"});
            let play = self.server.ask(&self.robin, "POST /v1/me/playback", film);
            play.await
        }

        fn watch(&mut self, started: Value) {
            let text = |name: &str| started[name].as_str().unwrap().to_owned();
            (self.id, self.address) = (text("id"), text("address"));
            self.started = started;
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
            let what = format!("GET /v1/me/playback/{}", self.id);
            self.server.ask(&self.robin, &what, Value::Null).await.body["ended"].clone()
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

    /// Far longer than it ever takes, so that a test that hangs says where.
    #[track_caller]
    fn until(mut is_so: impl AsyncFnMut() -> bool) -> impl Future<Output = ()> {
        let place = Location::caller();
        async move {
            let looks = async {
                while !is_so().await {
                    sleep(Duration::from_millis(20)).await;
                }
            };
            let in_time = timeout(Duration::from_secs(120), looks).await;
            assert!(in_time.is_ok(), "it never got there: {place}");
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

    fn see(part: &[u8]) -> Seen {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("part.ts");
        fs::write(&path, part).unwrap();
        let path = path.to_str().unwrap();
        // A short one is too little to guess the format from.
        let probe = |args: &[&str]| -> Value {
            let args = [args, &["-of", "json", "-f", "mpegts", path]].concat();
            let said = output(ffmpeg().with_file_name("ffprobe"), &args);
            serde_json::from_slice(&said).unwrap()
        };
        let times = |of: &Value| -> Vec<f64> {
            let all = of.as_array().unwrap().iter();
            let times =
                all.map(|one| one["pts_time"].as_str().unwrap().parse::<f64>().unwrap() - OFFSET);
            times.collect()
        };
        let said = probe(&[
            "-select_streams",
            "v",
            "-show_entries",
            "frame=pts_time,width,height,key_frame",
        ]);
        let shown = times(&said["frames"]);
        let frames = said["frames"].as_array().unwrap().iter();
        let keyframes = frames.filter(|frame| frame["key_frame"] == 1).count();
        let first = &said["frames"][0];
        let size = (
            first["width"].as_u64().unwrap(),
            first["height"].as_u64().unwrap(),
        );
        let sound = probe(&["-select_streams", "a", "-show_entries", "packet=pts_time"]);

        // One row of the fields, and one number for each.
        let small = format!("crop=iw:ih/8:0:ih/8,scale={BITS}:1:flags=area,format=gray");
        #[rustfmt::skip]
        let pixels = output(ffmpeg(), &[
            "-f", "mpegts", "-i", path, "-map", "0:v", "-vf", &small, "-fps_mode", "passthrough", "-f", "rawvideo", "-",
        ]);
        let numbers = pixels.chunks(BITS).map(|fields| {
            let bits = fields.iter().enumerate();
            bits.map(|(bit, light)| usize::from(*light > 128) << bit)
                .sum::<usize>()
        });
        let pictures: Vec<_> = shown.into_iter().zip(numbers).collect();
        assert!(!pictures.is_empty());

        #[rustfmt::skip]
        let samples = output(ffmpeg(), &[
            "-copyts", "-f", "mpegts", "-i", path, "-map", "0:a?", "-af", "aresample=48000:async=1:first_pts=0", "-ac", "1",
            "-f", "s16le", "-",
        ]);
        let mut beeps = Vec::new();
        let mut last_loud = None;
        for (at, sample) in samples.chunks(2).enumerate() {
            if i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > 1500 {
                if last_loud.is_none_or(|last| at - last > 24_000) {
                    beeps.push(at as f64 / 48_000.0 - OFFSET);
                }
                last_loud = Some(at);
            }
        }
        Seen {
            pictures,
            beeps,
            sound: times(&sound["packets"]),
            size,
            keyframes,
        }
    }

    /// Plays all parts in this order, and checks each by its clock and its beeps.
    struct Check<'a> {
        clip: Clip<'a>,
        way: &'a str,
        size: (u64, u64),
        /// How far the number on a picture can be from its time, in pictures of the film. For those without a
        /// steady rate, or with another one after converting.
        apart: f64,
    }

    impl Check<'_> {
        async fn run(self) {
            let folder = tempfile::tempdir().unwrap();
            let film = self.clip.make(folder.path());
            let player = Player::new(&film).await;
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
                let name = format!("{name}, part {part}");
                self.check(&name, &see(&whole[part]), place(part));
            }
            // From the last to the first, so that no other start has made them.
            for part in (1..parts).rev() {
                let bytes = player.jump_to(part).await;
                let name = format!("{name}, a jump to part {part}");
                self.check(&name, &see(&bytes), place(part));
                // It goes on where another FFmpeg has stopped.
                let joined = see(&[&whole[part - 1][..], &bytes[..]].concat());
                // Of a copied picture nobody knows how much sooner it begins, so the sound can come twice.
                let longest = if self.way == "sound" { 0.25 } else { 0.022 };
                for pair in joined.sound.windows(2) {
                    let step = pair[1] - pair[0];
                    let fits = (-longest..0.035).contains(&step);
                    assert!(fits, "{name}: the sound has a hole at {pair:?}");
                }
            }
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
                (first - start).abs() < 0.002,
                "{name} starts at {first} and not {start}"
            );
            let last = seen.pictures[seen.pictures.len() - 1].0;
            assert!(
                (0.01..0.1).contains(&(end - last)),
                "{name} ends at {last}, not {end}"
            );
            // When the sound is longer, the last picture stays.
            let last = (self.clip.seconds * rate).ceil() as usize - 1;
            for (shown, number) in seen.pictures.iter().filter(|(_, number)| *number < last) {
                let apart = shown - *number as f64 / rate;
                let most = self.apart / rate + 0.002;
                assert!(
                    apart.abs() <= most,
                    "{name}: picture {number} comes at {shown}"
                );
            }
            // Those at the edge can be cut in two.
            let (from, to) = self.clip.sound.unwrap_or_default();
            let (from, to) = (from.max(start), to.min(end));
            let expected: Vec<i32> = (0..100)
                .filter(|second| (from + 0.1..to - 0.1).contains(&f64::from(*second)))
                .collect();
            for second in &expected {
                let is_it = |beep: &&f64| (**beep - f64::from(*second)).abs() < 0.02;
                assert!(
                    seen.beeps.iter().any(|beep| is_it(&beep)),
                    "{name}: no beep at {second}: {:?}",
                    seen.beeps
                );
            }
            let is_extra = |beep: &&f64| {
                (from + 0.1..to - 0.1).contains(*beep) && (**beep - beep.round()).abs() > 0.02
            };
            assert_eq!(seen.beeps.iter().find(is_extra), None, "{name}");
        }
    }

    impl Default for Check<'_> {
        fn default() -> Self {
            Self {
                clip: Clip::default(),
                way: "both",
                size: (320, 180),
                apart: 0.0,
            }
        }
    }

    #[tokio::test]
    async fn a_picture_that_stays_is_cut_at_its_keyframes() {
        let _turn = TURN.lock().await;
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
                sound: Some((0.0, 9.5)),
                ..copied.clip.clone()
            },
            way: "sound",
            ..Check::default()
        };
        let clip = Clip {
            name: "silent.mkv",
            seconds: 22.5,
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
        tokio::join!(mp4.run(), copied.run(), short.run(), silent.run());
    }

    #[tokio::test]
    async fn a_converted_picture_and_its_sound_keep_the_films_time() {
        let _turn = TURN.lock().await;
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
            seconds: 54.0,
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
            // Half a second more than six parts.
            seconds: 24.5,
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
            sound: Some((0.0, 9.5)),
            how: &how,
            ..Clip::default()
        };
        let short = Check {
            clip,
            apart: 1.0,
            ..Check::default()
        };

        tokio::join!(hevc.run(), old.run(), vp9.run(), av1.run(), short.run());
    }

    #[tokio::test]
    async fn odd_pictures_come_out_right() {
        let _turn = TURN.lock().await;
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
        let sideways = clip.make(folder.path());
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
        for part in 0..4 {
            let seen = see(&player.jump_to(part).await);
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
            let film = clip.make(folder.path());
            let player = Player::new(&film).await;
            let codes: Vec<&str> = player.started["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|is| is["code"].as_str().unwrap())
                .collect();
            assert!(codes.contains(&"hdr"), "{codes:?}");
            let check = Check {
                clip,
                ..Check::default()
            };
            let cuts = player.cuts().await;
            for part in [2, 1] {
                let bytes = player.jump_to(part).await;
                check.check(name, &see(&bytes), (cuts[part], cuts[part + 1]));
                let path = folder.path().join("part.ts");
                fs::write(&path, bytes).unwrap();
                let video = look_into(&path).tracks.video.unwrap();
                assert_eq!(video.color_transfer.as_deref(), Some("bt709"), "{name}");
                assert_eq!(video.color_primaries.as_deref(), Some("bt709"), "{name}");
                assert_eq!(video.pixel_format.as_deref(), Some("yuv420p"), "{name}");
            }
        }
    }

    /// Ten minutes that are quick to make, and take many seconds to convert: a busy machine has to have the time to
    /// stop FFmpeg on the way.
    fn long_film(folder: &Path, sound_ends: f64) -> PathBuf {
        let path = folder.join("long.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=480x270:r=24:d=600", "-f", "lavfi", "-i",
            &format!("sine=d={sound_ends}"), "-c:v", "mpeg4", "-q:v", "9", "-c:a", "aac",
            path.to_str().unwrap(),
        ]);
        path
    }

    #[tokio::test]
    async fn it_knows_where_the_sound_ends() {
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        for sound_ends in [600.0, 279.0] {
            let player = Player::new(&long_film(folder.path(), sound_ends)).await;
            let length: i64 = sqlx::query_scalar("SELECT sound_ms FROM files")
                .fetch_one(&player.server.app.db)
                .await
                .unwrap();
            let apart = length as f64 / 1000.0 - sound_ends;
            assert!(apart.abs() < 0.1, "{length}");
            assert!(!see(&player.part(120).await).sound.is_empty());
        }
    }

    #[tokio::test]
    async fn it_stays_near_the_viewer() {
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        let player = Player::new(&long_film(folder.path(), 600.0)).await;
        until(async || player.is_waiting()).await;
        let made = player.parts();
        assert!(made.len() <= 17, "{made:?}");
        assert_eq!(player.part(8).await, player.part(8).await);
        // 40 seconds in, less than 30 are left.
        player.part(10).await;
        until(async || player.parts().contains(&24)).await;
        until(async || player.is_waiting()).await;
        // Behind by more than a minute, and then far ahead.
        player.part(24).await;
        until(async || !player.parts().contains(&8)).await;
        assert!(player.parts().contains(&9));
        player.part(120).await;
        until(async || player.is_waiting()).await;
        let made = player.parts();
        assert!(
            made.iter().all(|part| (120..=137).contains(part)),
            "{made:?}"
        );
        // One that was made and then removed.
        player.part(24).await;
        // Someone who drags along the bar: only the place that was asked for last counts, also when the request for
        // it gets through first.
        let (first, last) = tokio::join!(player.status(60), player.status(140));
        assert!([200, 503].contains(&first), "{first}");
        assert_eq!(last, 200);
        let conversions = &player.server.app.conversions;
        let (old, new) = (conversions.new_request(), conversions.new_request());
        assert!(matches!(
            conversions.part(&player.id, 90, new).await,
            Part::Ready(_)
        ));
        assert!(matches!(
            conversions.part(&player.id, 20, old).await,
            Part::NotNow
        ));
        player.part(91).await;
        assert_eq!(player.programs().len(), 1);
    }

    #[tokio::test]
    async fn nothing_is_left_of_it_however_it_ends() {
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        let film = long_film(folder.path(), 600.0);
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
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        let film = long_film(folder.path(), 600.0);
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
    async fn two_can_watch_and_a_third_has_to_wait() {
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        let mut player = Player::new(&long_film(folder.path(), 600.0)).await;
        let first = player.started.clone();
        let second = player.press_play().await;
        assert_eq!(second.status, 201);
        let refused = player.press_play().await;
        assert_eq!(
            (refused.status, &refused.body["error"]),
            (409, &json!("too_many_conversions"))
        );
        // Each has its own place in the film.
        player.watch(second.body.clone());
        player.part(100).await;
        player.watch(first.clone());
        player.part(50).await;
        assert_eq!(player.programs().len(), 2);

        // The first pauses for long, and someone else takes the place. Then it goes on all the same.
        let clock = player.server.app.clock.clone();
        clock.move_on(Duration::from_secs(60));
        player.watch(second.body);
        player.part(101).await;
        clock.move_on(Duration::from_secs(40));
        until(async || player.programs().len() == 1).await;
        // Its place is free once its files are gone too.
        until(async || player.press_play().await.status == 201).await;
        player.watch(first);
        player.part(51).await;
        assert_eq!(player.programs().len(), 3);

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
    async fn a_part_is_whole_when_ffmpeg_says_that_it_is_ready() {
        let _turn = TURN.lock().await;
        let folder = tempfile::tempdir().unwrap();
        let how = [&X264[..], &["-g", "10", "-c:a", "aac"]].concat();
        let film = Clip {
            size: "64x36",
            rate: "10",
            seconds: 600.0,
            how: &how,
            ..Clip::default()
        };
        let film = film.make(folder.path());
        let server = TestServer::with_ffmpeg().await;
        // Copied, because that is so fast that the first look comes in time.
        let keyframes = (0..150).map(|part| part * PART).collect();
        let about = look_into(&film);
        let plan = Plan::new(
            Way::Sound,
            &about.tracks,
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
        assert_eq!(sizes.len(), 150);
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
            ("0.ts,0.000000,3.461800", None),
            ("0.ts,0.000000,4.021333", Some(0)),
            ("4.ts,16.000000,19.500000", None),
            ("4.ts,16.000000,20.010667", Some(4)),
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
