//! Where the picture of a film can be cut as it is: at its keyframes. From the index in the file, because reading
//! all of a large one takes minutes. Also when its sound ends, which a conversion has to know too.
//!
//! Our own reader: of the crates, `re_mp4` panics or takes any amount of memory with a made-up file, and
//! `matroska-demuxer` keeps the index to itself. This one reads a few tables, never more than `LARGEST_INDEX` of a
//! file, lists at most `MOST_KEYFRAMES`, and believes nothing before ffprobe has found the same ones.

use std::{
    cell::Cell,
    collections::{HashSet, VecDeque},
    fs::File,
    io,
    os::unix::fs::FileExt,
    process::Stdio,
    time::Duration,
};

use data_encoding::HEXLOWER;
use sqlx::types;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, BufReader},
    task::spawn_blocking,
    time::timeout,
};

use crate::{
    api::App,
    convert::{PART, SECOND},
    ffmpeg::Program,
    titles::{self, TitleFile},
};

/// Of a day in an MP4, it is less than half of this.
const LARGEST_INDEX: u64 = 64 * 1024 * 1024;
/// Of 11 hours with 24 a second, as some cameras film. Each takes 8 bytes.
const MOST_KEYFRAMES: usize = 1_000_000;
/// How many parts to skip on the way to the index.
const MOST_STEPS: usize = 10_000;
/// A player waits for a whole part, so a longer one takes too long.
const LONGEST_GAP: i64 = 12 * SECOND;
/// Some players never start when there is no picture for longer. Converting shows the first one from the start.
const LATEST_START: i64 = SECOND / 2;
const LOOK_TIME: Duration = Duration::from_secs(10);
const LOOK_MEMORY: u64 = 256 * 1024 * 1024;
/// How many keyframes ffprobe looks at beside the first, and how much of each.
const SAMPLES: usize = 7;
const MOST_DATA: usize = 64 * 1024;
/// Many files count in milliseconds, so two ways to the same moment can be so many microseconds apart.
const ROUNDING: i64 = 1_000;
/// A film that says it is there after more than 30 years says nonsense, and sums with it would not fit.
const LATEST: i64 = 1_000_000_000 * SECOND;

/// The keyframes at which a file is cut in parts, in microseconds from its start. The first part has all before the
/// second one, and the first number says when its picture begins. None: it has to be converted.
/// Found the first time that someone plays it, and then kept in `files.keyframes`.
pub async fn cuts(app: &App, file: &TitleFile) -> sqlx::Result<Option<Vec<i64>>> {
    let known: Option<Option<types::Json<Vec<i64>>>> =
        sqlx::query_scalar("SELECT keyframes FROM files WHERE id = ?")
            .bind(&file.id)
            .fetch_optional(&app.db)
            .await?;
    // It can come from a backup that anyone made.
    let end = file.duration_ms.and_then(|ms| ms.checked_mul(1000));
    let is_good = |cuts: &Vec<i64>| {
        cuts.first().is_none_or(|first| *first >= 0)
            && cuts.is_sorted_by(|a, b| a < b)
            && cuts.last().copied() < end
    };
    if let Some(Some(types::Json(cuts))) = known
        && is_good(&cuts)
    {
        return Ok(Some(cuts).filter(|cuts| !cuts.is_empty()));
    }
    let (app, file) = (app.clone(), file.clone());
    to_the_end(async move {
        let cuts = match find(&app, &file).await? {
            Ok(cuts) => cuts,
            Err(error) => {
                // It can be the disk, so nothing is kept.
                tracing::warn!(%error, title = file.title_id, "can't read the index of a title's file");
                return Ok(None);
            }
        };
        sqlx::query("UPDATE files SET keyframes = ? WHERE id = ?")
            // None at all: it was looked at, and can't be cut.
            .bind(types::Json(cuts.as_deref().unwrap_or_default()))
            .bind(&file.id)
            .execute(&app.db)
            .await?;
        Ok(cuts)
    })
    .await
}

/// Goes on when whoever asked gives up, as after the time limit of a request. The next one finds what this keeps,
/// and doesn't begin again.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = sqlx::Result<T>> + Send + 'static,
) -> sqlx::Result<T> {
    let done = tokio::spawn(work).await;
    done.map_err(|error| sqlx::Error::Io(io::Error::other(error)))?
}

async fn find(app: &App, file: &TitleFile) -> sqlx::Result<io::Result<Option<Vec<i64>>>> {
    let (Some(video), Some(duration)) = (file.tracks().video, file.duration_ms) else {
        return Ok(Ok(None));
    };
    let film = match titles::open_path(app, &file.library_id, &file.path).await? {
        Ok(film) => film,
        Err(error) => return Ok(Err(error)),
    };
    let listed = spawn_blocking(move || {
        let times = list(&film, video.index as usize)?;
        Ok((times, film))
    });
    let (times, film) = match listed.await.map_err(io::Error::other).flatten() {
        Ok((Some(times), film)) => (times, film),
        Ok((None, _)) => return Ok(Ok(None)),
        // The file ends before its index does, or the index makes no sense.
        Err(error) if is_nonsense(&error) => return Ok(Ok(None)),
        Err(error) => return Ok(Err(error)),
    };
    let checked = check(app, film, video.index, &times).await;
    Ok(checked.map(|start| {
        let start = start?;
        let times: Vec<i64> = times.iter().map(|time| time - start).collect();
        choose(&times, duration.checked_mul(1000)?)
    }))
}

/// How long the first sound of a film goes on, in microseconds. As long as the film, if it stops only a little
/// sooner. Found the first time that someone plays it, and then kept in `files.sound_ms`.
pub async fn sound_length(app: &App, file: &TitleFile, film_length: i64) -> sqlx::Result<i64> {
    let known: Option<Option<i64>> = sqlx::query_scalar("SELECT sound_ms FROM files WHERE id = ?")
        .bind(&file.id)
        .fetch_optional(&app.db)
        .await?;
    if let Some(Some(known)) = known {
        return Ok(known.saturating_mul(1000).clamp(0, film_length));
    }
    let film = titles::open_path(app, &file.library_id, &file.path).await?;
    let (Ok(film), Some(sound)) = (film, file.tracks().sound().map(|sound| sound.index)) else {
        return Ok(film_length);
    };
    let (app, file) = (app.clone(), file.clone());
    to_the_end(async move {
        let found = match find_sound_length(&app, &film, sound, film_length).await {
            Ok(found) => found,
            Err(error) => {
                // It can be the disk, so nothing is kept.
                tracing::warn!(%error, title = file.title_id, "can't find the end of the sound in a title's file");
                return Ok(film_length);
            }
        };
        sqlx::query("UPDATE files SET sound_ms = ? WHERE id = ?")
            .bind(found / 1000)
            .bind(&file.id)
            .execute(&app.db)
            .await?;
        Ok(found)
    })
    .await
}

// ponytail: it takes 2 seconds without any sound data for the end when there is none in the last 5 seconds of the
// film either. A file with such holes and an early end would lose sound. Then only reading all of it helps.
async fn find_sound_length(app: &App, film: &File, sound: u32, length: i64) -> io::Result<i64> {
    let look = async |place: String| {
        let film = film.try_clone()?;
        timeout(LOOK_TIME, last_sound(app, film, sound, &place)).await?
    };
    let start = look("%+#1".to_owned()).await?.0;
    let last = async |from: i64, long: i64| -> io::Result<Option<i64>> {
        let seconds = |time: i64| time as f64 / SECOND as f64;
        // Not `%+` and how long: that counts from the keyframe before, which can be long before.
        let (from, to) = (start + from, start + from + long);
        let place = format!("{}%{}", seconds(from), seconds(to));
        Ok(look(place).await?.1.map(|last| last - start))
    };
    const AT_THE_END: i64 = 5 * SECOND;
    let tail = (length - AT_THE_END).max(0);
    let found = last(tail, 2 * AT_THE_END).await?;
    // An MP4 also says the last piece it has when that is long before.
    if found.is_some_and(|found| found >= tail - AT_THE_END) {
        return Ok(length);
    }
    let (mut heard, mut silent) = (0, tail);
    while silent - heard > AT_THE_END {
        let middle = heard.midpoint(silent);
        let found = last(middle, 2 * SECOND).await?;
        // ffprobe begins at the keyframe before, so it can also find the end there.
        if found.is_none_or(|found| found < middle) {
            silent = middle;
        }
        heard = found.map_or(heard, |found| found.max(heard));
    }
    let end = last(heard, silent - heard + 2 * SECOND).await?;
    Ok(end.unwrap_or(heard).clamp(0, length))
}

/// When the film starts, and when the last piece of this sound begins, from one place in the film on.
async fn last_sound(
    app: &App,
    film: File,
    sound: u32,
    place: &str,
) -> io::Result<(i64, Option<i64>)> {
    let command = app.ffmpeg.command(Program::Ffprobe, film, LOOK_MEMORY, &[]);
    let mut command = command.map_err(|problem| io::Error::other(problem.message()))?;
    // For all streams: with only the sound it goes through the whole file, because the index is for the picture.
    command
        .args(["-v", "quiet", "-of", "csv", "-read_intervals", place])
        .args([
            "-show_entries",
            "packet=stream_index,pts_time:format=start_time",
        ])
        .stdout(Stdio::piped());
    let mut running = command.spawn()?;
    let output = running.stdout.take().expect("it was asked for");
    let mut lines = BufReader::new(output).lines();
    let (mut start, mut last) = (None, None);
    while let Some(line) = lines.next_line().await? {
        let mut parts = line.split(',');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("packet"), Some(stream), Some(time)) if stream.parse() == Ok(sound) => {
                last = last.max(micros(time));
            }
            (Some("format"), Some(time), _) => start = micros(time),
            _ => {}
        }
    }
    // Otherwise "nothing found" could be a sound that it never got to.
    let is_done = running.wait().await?.success();
    let start = start.filter(|_| is_done);
    Ok((
        start.ok_or_else(|| io::Error::other("ffprobe failed"))?,
        last,
    ))
}

/// From seconds, as ffprobe says them.
fn micros(text: &str) -> Option<i64> {
    let micros = (text.parse::<f64>().ok()? * SECOND as f64).round() as i64;
    Some(micros).filter(is_possible)
}

fn is_nonsense(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
    )
}

/// The first keyframe that is far enough from the cut before it, again and again. None: some are too far apart.
fn choose(times: &[i64], length: i64) -> Option<Vec<i64>> {
    let begins = (*times.first()?).max(0);
    if begins > LATEST_START {
        return None;
    }
    let mut cuts = vec![begins];
    let (mut last, mut cut) = (0, 0);
    for &time in times.iter().chain([&length]) {
        if time - last > LONGEST_GAP {
            return None;
        }
        last = last.max(time);
        if time < length && time >= cut + PART {
            cut = time;
            cuts.push(time);
        }
    }
    Some(cuts).filter(|_| begins < length)
}

/// Asks ffprobe for a few of the keyframes, from the first to the last. They have to be in the list too, with the
/// same time between them, and players have to be able to start at each. Then it is when the film starts, by the
/// clock of the list.
async fn check(app: &App, film: File, stream: u32, times: &[i64]) -> io::Result<Option<i64>> {
    let (Some(first), Some(end)) = (times.first(), times.len().checked_sub(1)) else {
        return Ok(None);
    };
    let command = app.ffmpeg.command(Program::Ffprobe, film, LOOK_MEMORY, &[]);
    let mut command = command.map_err(|problem| io::Error::other(problem.message()))?;
    // The first one is wherever the film begins.
    let mut places = String::from("%+#1");
    for sample in 1..=SAMPLES {
        let time = times[end * sample / SAMPLES] as f64 / SECOND as f64;
        places += &format!(",{time}%+#1");
    }
    command
        .args(["-v", "quiet", "-select_streams", &stream.to_string()])
        .args(["-show_entries", "packet=pts_time,data:format=start_time"])
        .args(["-show_data", "-read_intervals", &places])
        .stdout(Stdio::piped());
    let mut running = command.spawn()?;
    let output = running.stdout.take().expect("it was asked for");
    let read = async {
        let said = read_said(BufReader::new(output)).await?;
        // Without the rest of what it says, when that was enough to refuse.
        let _ = running.start_kill();
        running.wait().await?;
        io::Result::Ok(said)
    };
    let said = timeout(LOOK_TIME, read).await??;
    Ok(said.and_then(|said| start_of_film(&said, *first, times)))
}

/// What ffprobe says about the film.
struct Said {
    start: i64,
    /// Of each keyframe it was asked for.
    times: Vec<i64>,
}

/// None: it says something else than expected, or a player can't start at one of the keyframes.
async fn read_said(output: impl AsyncBufRead + Unpin) -> io::Result<Option<Said>> {
    let (mut start, mut times) = (None, Vec::new());
    let mut data = Vec::new();
    let mut lines = output.lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(time) = line.strip_prefix("pts_time=") {
            let Some(time) = micros(time) else {
                return Ok(None);
            };
            times.push(time);
        } else if let Some(time) = line.strip_prefix("start_time=") {
            start = micros(time);
        } else if line == "[/PACKET]" {
            if !stands_alone(&data) {
                return Ok(None);
            }
            data.clear();
        } else if data.len() < MOST_DATA
            && let Some((_, row)) = line.split_once(": ")
        {
            // Such as `00000000: 0000 029e 0605 ffff 9adc 45e9 bde6 d948  ..........E....H`.
            let row = row.get(..39).unwrap_or(row).replace(' ', "");
            data.extend(HEXLOWER.decode(row.as_bytes()).unwrap_or_default());
        }
    }
    Ok(start.map(|start| Said { start, times }))
}

/// Whether a player can start at this picture of H.264: it is an "IDR", and nothing after it needs what was before.
/// Some films only have such a one at the start, and then "open" ones. After a jump to those Chrome stops with an
/// error.
fn stands_alone(mut picture: &[u8]) -> bool {
    // Pieces with their length in front. The kind of each is in its first byte.
    while let Some(kind) = picture.get(4) {
        match kind & 0x1f {
            5 => return true,
            1..=4 => return false,
            _ => {}
        }
        let next = usize::try_from(number(&picture[..4])).map_or(usize::MAX, |length| length + 4);
        picture = picture.get(next..).unwrap_or_default();
    }
    false
}

fn start_of_film(said: &Said, first: i64, times: &[i64]) -> Option<i64> {
    // The two can count from another moment, such as with an edit list in an MP4.
    let apart = said.times.first()? - first;
    let is_listed = |time: &i64| {
        let at = times.partition_point(|listed| listed + apart + ROUNDING < *time);
        let listed = times.get(at);
        listed.is_some_and(|listed| (listed + apart - time).abs() <= ROUNDING)
    };
    let is_right = said.times.len() == SAMPLES + 1 && said.times.iter().all(is_listed);
    is_right.then_some(said.start - apart)
}

/// The time of each keyframe by the file's own index, in order. None: it has none that we know.
fn list(film: &File, stream: usize) -> io::Result<Option<Vec<i64>>> {
    let mut start = [0; 8];
    film.read_exact_at(&mut start, 0)?;
    let mut times = match start {
        [0x1a, 0x45, 0xdf, 0xa3, ..] => list_mkv(film, stream)?,
        _ => list_mp4(film, stream)?,
    };
    if let Some(times) = &mut times {
        if times.len() > MOST_KEYFRAMES || !times.iter().all(is_possible) {
            return Err(nonsense());
        }
        times.sort_unstable();
        times.dedup();
    }
    Ok(times)
}

fn is_possible(time: &i64) -> bool {
    (-LATEST..=LATEST).contains(time)
}

fn nonsense() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// A piece of the index, only if it can be one: the file says how large it is, and can lie.
fn read(film: &File, at: u64, length: u64) -> io::Result<Vec<u8>> {
    if length > LARGEST_INDEX {
        return Err(nonsense());
    }
    let mut bytes = vec![0; length as usize];
    film.read_exact_at(&mut bytes, at)?;
    Ok(bytes)
}

fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .take(8)
        .fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

fn to_micros(time: i64, per_second: u64) -> Option<i64> {
    let micros = i128::from(time) * i128::from(SECOND);
    let half = i128::from(per_second / 2);
    i64::try_from((micros + half).checked_div(i128::from(per_second))?).ok()
}

/// The boxes in a piece of an MP4: their names, and what is in them.
fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = usize::try_from(number(bytes.get(..4)?)).ok()?;
        let one = bytes.get(..size)?;
        bytes = &bytes[size..];
        Some((one.get(4..8)?, &one[8..]))
    })
}

fn find_box<'a>(bytes: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(bytes, |bytes, name| {
        boxes(bytes)
            .find(|(is, _)| is == name)
            .map(|(_, inside)| inside)
    })
}

/// The rows of a table, after 4 bytes with its version and 4 with their number.
fn rows<const N: usize>(table: &[u8]) -> impl Iterator<Item = &[u8; N]> {
    let count = table.get(4..8).map_or(0, number) as usize;
    let (rows, _) = table.get(8..).unwrap_or_default().as_chunks::<N>();
    rows.iter().take(count)
}

fn list_mp4(film: &File, stream: usize) -> io::Result<Option<Vec<i64>>> {
    let length = film.metadata()?.len();
    let mut at = 0;
    for _ in 0..MOST_STEPS {
        if at + 8 > length {
            return Ok(None);
        }
        let mut head = read(film, at, 16.min(length - at))?;
        head.resize(16, 0);
        let (size, before) = match number(&head[..4]) {
            // The last one.
            0 => (length - at, 8),
            1 => (number(&head[8..]), 16),
            size => (size, 8),
        };
        if size < before {
            return Err(nonsense());
        }
        if &head[4..8] == b"moov" {
            let index = read(film, at + before, size - before)?;
            return Ok(times_in_moov(&index, stream));
        }
        at = at.checked_add(size).ok_or_else(nonsense)?;
    }
    Ok(None)
}

fn times_in_moov(index: &[u8], stream: usize) -> Option<Vec<i64>> {
    let mut tracks = boxes(index).filter(|(name, _)| *name == b"trak");
    let (_, track) = tracks.nth(stream)?;
    let media = find_box(track, &[b"mdia"])?;
    let head = find_box(media, &[b"mdhd"])?;
    let per_second = match head.first()? {
        0 => number(head.get(12..16)?),
        _ => number(head.get(20..24)?),
    };
    let tables = find_box(media, &[b"minf", b"stbl"])?;
    // Without it every picture is a keyframe, or the film is in fragments and nothing is in here. Both are rare.
    let keyframes = rows::<4>(find_box(tables, &[b"stss"])?);
    let mut lengths = Runs::new(rows(find_box(tables, &[b"stts"])?));
    // How much later a picture is shown than its place in the file says. Below 0 too, whatever the version.
    let mut later = Runs::new(rows(find_box(tables, &[b"ctts"]).unwrap_or_default()));
    let mut times = Vec::new();
    for keyframe in keyframes.take(MOST_KEYFRAMES + 1) {
        let picture = number(keyframe).checked_sub(1)?;
        let (time, _) = lengths.at(picture)?;
        let (_, later) = later.at(picture).unwrap_or_default();
        let shown = i64::try_from(time).ok()? + i64::from(later as u32 as i32);
        times.push(to_micros(shown, per_second)?);
    }
    Some(times)
}

/// A table of runs: so many pictures with the same number each. Asked in order only.
struct Runs<I> {
    rows: I,
    /// The first picture of the current run, how many it has, and the number of each.
    run: (u64, u64, u64),
    /// Of all pictures before the current run.
    sum: u64,
}

impl<'a, I: Iterator<Item = &'a [u8; 8]>> Runs<I> {
    fn new(rows: I) -> Self {
        Self {
            rows,
            run: (0, 0, 0),
            sum: 0,
        }
    }

    /// The sum of the numbers of all pictures before this one, and its own.
    fn at(&mut self, picture: u64) -> Option<(u64, u64)> {
        loop {
            let (first, count, each) = self.run;
            let into = picture.checked_sub(first)?;
            if into < count {
                return Some((self.sum.checked_add(into.checked_mul(each)?)?, each));
            }
            let row = self.rows.next()?;
            self.sum = self.sum.wrapping_add(count.wrapping_mul(each));
            self.run = (
                first.checked_add(count)?,
                number(&row[..4]),
                number(&row[4..]),
            );
        }
    }
}

mod mkv {
    pub const SEGMENT: u64 = 0x1853_8067;
    pub const CLUSTER: u64 = 0x1f43_b675;
    pub const SEEK_HEAD: u64 = 0x114d_9b74;
    pub const SEEK: u64 = 0x4dbb;
    pub const SEEK_ID: u64 = 0x53ab;
    pub const SEEK_POSITION: u64 = 0x53ac;
    pub const INFO: u64 = 0x1549_a966;
    pub const TIMESTAMP_SCALE: u64 = 0x2a_d7b1;
    pub const TRACKS: u64 = 0x1654_ae6b;
    pub const TRACK_ENTRY: u64 = 0xae;
    pub const TRACK_NUMBER: u64 = 0xd7;
    pub const CUES: u64 = 0x1c53_bb6b;
    pub const CUE_POINT: u64 = 0xbb;
    pub const CUE_TIME: u64 = 0xb3;
    pub const CUE_TRACK_POSITIONS: u64 = 0xb7;
    pub const CUE_TRACK: u64 = 0xf7;
}

/// The ID and size at the start of `bytes`, and how long both are. The size is none when the file leaves it open.
fn element_head(bytes: &[u8]) -> Option<(u64, Option<u64>, usize)> {
    let id_length = bytes.first()?.leading_zeros() as usize + 1;
    let id = bytes.get(..id_length).filter(|_| id_length <= 4)?;
    let bytes = &bytes[id_length..];
    let size_length = bytes.first()?.leading_zeros() as usize + 1;
    let size = number(bytes.get(..size_length).filter(|_| size_length <= 8)?);
    let most = (1_u64 << (7 * size_length)) - 1;
    let size = Some(size & most).filter(|size| *size != most);
    Some((number(id), size, id_length + size_length))
}

/// The elements in a piece of an MKV: their IDs, and what is in them.
fn elements(mut bytes: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    std::iter::from_fn(move || {
        let (id, size, head) = element_head(bytes)?;
        let end = head.checked_add(usize::try_from(size?).ok()?)?;
        let inside = bytes.get(head..end)?;
        bytes = &bytes[end..];
        Some((id, inside))
    })
}

fn find_number(bytes: &[u8], id: u64) -> Option<u64> {
    let found = elements(bytes).find(|(is, _)| *is == id);
    found.map(|(_, inside)| number(inside))
}

fn list_mkv(film: &File, stream: usize) -> io::Result<Option<Vec<i64>>> {
    let length = film.metadata()?.len();
    let head_at = |at: u64| -> io::Result<Option<(u64, Option<u64>, u64)>> {
        let bytes = read(film, at, 12.min(length.saturating_sub(at)))?;
        Ok(element_head(&bytes).map(|(id, size, head)| (id, size, at + head as u64)))
    };
    let Some((_, Some(size), inside)) = head_at(0)? else {
        return Ok(None);
    };
    let segment = head_at(inside.saturating_add(size))?;
    let Some((mkv::SEGMENT, _, start)) = segment else {
        return Ok(None);
    };

    // What comes before the pictures, and then where that says the rest is.
    let (mut info, mut tracks, mut cues) = (None, None, None);
    let mut at = start;
    let mut elsewhere = VecDeque::new();
    // Two lists can name each other, and one can claim any size again and again.
    let mut seen = HashSet::new();
    let left = Cell::new(LARGEST_INDEX);
    let read_piece = |at: u64, size: u64| {
        left.set(left.get().checked_sub(size).ok_or_else(nonsense)?);
        read(film, at, size)
    };
    for _ in 0..MOST_STEPS {
        if info.is_some() && tracks.is_some() && cues.is_some() {
            break;
        }
        let is_new = at < length && seen.insert(at);
        let head = if is_new { head_at(at)? } else { None };
        let head = head.filter(|(id, ..)| *id != mkv::CLUSTER);
        let Some((id, Some(size), inside)) = head else {
            let Some(next) = elsewhere.pop_front() else {
                break;
            };
            at = next;
            continue;
        };
        let place = match id {
            mkv::INFO => &mut info,
            mkv::TRACKS => &mut tracks,
            mkv::CUES => &mut cues,
            mkv::SEEK_HEAD => {
                let head = read_piece(inside, size)?;
                let seeks = elements(&head).filter(|(id, _)| *id == mkv::SEEK);
                elsewhere.extend(seeks.take(100).filter_map(|(_, seek)| {
                    let wanted = [mkv::INFO, mkv::TRACKS, mkv::CUES];
                    let is_wanted = wanted.contains(&find_number(seek, mkv::SEEK_ID)?);
                    let position = find_number(seek, mkv::SEEK_POSITION)?;
                    start.checked_add(position).filter(|_| is_wanted)
                }));
                at = inside.saturating_add(size);
                continue;
            }
            _ => {
                at = inside.saturating_add(size);
                continue;
            }
        };
        if place.is_none() {
            *place = Some(read_piece(inside, size)?);
        }
        at = inside.saturating_add(size);
    }
    let (Some(tracks), Some(cues)) = (tracks, cues) else {
        return Ok(None);
    };
    Ok(times_in_cues(
        &info.unwrap_or_default(),
        &tracks,
        &cues,
        stream,
    ))
}

fn times_in_cues(info: &[u8], tracks: &[u8], cues: &[u8], stream: usize) -> Option<Vec<i64>> {
    // In nanoseconds.
    let scale = find_number(info, mkv::TIMESTAMP_SCALE).unwrap_or(1_000_000);
    let mut tracks = elements(tracks).filter(|(id, _)| *id == mkv::TRACK_ENTRY);
    let track = find_number(tracks.nth(stream)?.1, mkv::TRACK_NUMBER)?;
    let points = elements(cues).filter(|(id, _)| *id == mkv::CUE_POINT);
    let times = points.filter_map(|(_, point)| {
        let mut places = elements(point).filter(|(id, _)| *id == mkv::CUE_TRACK_POSITIONS);
        let is_ours = places.any(|(_, place)| find_number(place, mkv::CUE_TRACK) == Some(track));
        let time = find_number(point, mkv::CUE_TIME).filter(|_| is_ours)?;
        i64::try_from(time.checked_mul(scale)? / 1000).ok()
    });
    Some(times.take(MOST_KEYFRAMES + 1).collect())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::Path,
    };

    use serde_json::{Value, json};
    use tokio::time::sleep;

    use super::*;
    use crate::testing::{self, TestServer, look_into, run_ffmpeg};

    /// Two minutes with a keyframe every 2.5 seconds, and more sound tracks than one.
    fn film(path: &Path, more: &[&str]) {
        #[rustfmt::skip]
        let how = [
            "-f", "lavfi", "-i", "testsrc2=s=64x36:r=24:d=120", "-f", "lavfi", "-i", "sine=d=120", "-map", "1",
            "-map", "0", "-map", "1", "-c:v", "libx264", "-preset", "veryfast", "-g", "60", "-c:a", "ac3",
        ];
        run_ffmpeg(&[&how[..], more, &[path.to_str().unwrap()]].concat());
    }

    async fn play(film: &Path) -> (TestServer, Value) {
        let server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Films").await;
        let bytes = fs::read(film).unwrap();
        server
            .add_film(&library, "film", None, &bytes, look_into(film).await)
            .await;
        let film = json!({"title_id": "film"});
        let started = server.ask(&admin, "POST /v1/me/playback", film).await;
        assert_eq!(started.status, 201, "{}", started.body);
        (server, started.body)
    }

    async fn kept(server: &TestServer) -> Option<types::Json<Vec<i64>>> {
        let kept = sqlx::query_scalar("SELECT keyframes FROM files");
        kept.fetch_one(&server.app.db).await.unwrap()
    }

    #[tokio::test]
    async fn the_index_says_where_to_cut() {
        let folder = tempfile::tempdir().unwrap();
        let same = folder.path().join("same.mkv");
        film(&same, &[]);
        // Another start, an edit list, and an index before and after the film.
        for (name, more) in [
            ("film.mkv", &[][..]),
            ("later.mkv", &["-output_ts_offset", "7.3"]),
            ("front.mkv", &["-reserve_index_space", "50k"]),
            ("film.mp4", &[]),
            ("front.mp4", &["-movflags", "+faststart"]),
            ("later.mp4", &["-output_ts_offset", "7.3"]),
        ] {
            let path = folder.path().join(name);
            let copy = ["-i", same.to_str().unwrap(), "-map", "0", "-c", "copy"];
            run_ffmpeg(&[&copy[..], more, &[path.to_str().unwrap()]].concat());
            let (server, started) = play(&path).await;
            assert_eq!(started["way"], "sound", "{name}: {started}");
            let types::Json(cuts) = kept(&server).await.unwrap();
            assert_eq!(cuts.len(), 24, "{name}: {cuts:?}");
            for (part, cut) in cuts.iter().enumerate() {
                // Every second one, because one is too soon. Pictures can begin a little after the sound.
                let apart = cut - part as i64 * 5 * SECOND;
                assert!((0..90_000).contains(&apart), "{name}: {cuts:?}");
            }
            // Made up, or of the file that was here before.
            for change in [
                "UPDATE files SET keyframes = '[0, 9000000, -5]'",
                "UPDATE files SET keyframes = '[0, 9000000]', size = size + 1",
            ] {
                sqlx::raw_sql(change).execute(&server.app.db).await.unwrap();
                let mut db = server.app.db.acquire().await.unwrap();
                let file = titles::files_of(&mut db, &["film"])
                    .await
                    .unwrap()
                    .remove(0);
                assert_eq!(
                    super::cuts(&server.app, &file).await.unwrap(),
                    Some(cuts.clone())
                );
            }
        }
    }

    #[tokio::test]
    async fn without_a_good_index_the_picture_is_converted() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        film(&path("good.mkv"), &[]);
        // Too far apart, and none at all.
        film(&path("far.mkv"), &["-g", "400", "-sc_threshold", "0"]);
        film(
            &path("fragments.mp4"),
            &["-movflags", "+frag_keyframe+delay_moov"],
        );
        film(&path("film.ts"), &[]);
        // Pictures before a keyframe that also need what comes after it.
        film(&path("open.mp4"), &["-x264-params", "open-gop=1"]);
        film(&path("open.mkv"), &["-x264-params", "open-gop=1"]);
        // The sound goes on for a second before the picture begins.
        let (good, late) = (path("good.mkv"), path("late.mkv"));
        let (good, late) = (good.to_str().unwrap(), late.to_str().unwrap());
        run_ffmpeg(&[
            "-i",
            good,
            "-itsoffset",
            "1",
            "-i",
            good,
            "-map",
            "0:a:0",
            "-map",
            "1:v",
            "-c",
            "copy",
            late,
        ]);
        // One that says other times than the film has: a second sooner in the middle.
        let mut lies = fs::read(path("good.mkv")).unwrap();
        let cues = lies
            .windows(4)
            .rposition(|four| four == [0x1c, 0x53, 0xbb, 0x6b])
            .unwrap();
        let mut changed = 0;
        for at in cues..lies.len() - 5 {
            // A time of three bytes, for the video track.
            if lies[at..at + 2] == [0xb3, 0x83]
                && (66_000..90_000).contains(&number(&lies[at + 2..at + 5]))
            {
                let sooner = number(&lies[at + 2..at + 5]) - 1000;
                lies[at + 2..at + 5].copy_from_slice(&sooner.to_be_bytes()[5..]);
                changed += 1;
            }
        }
        assert!(changed > 5);
        fs::write(path("lies.mkv"), lies).unwrap();
        for name in [
            "far.mkv",
            "fragments.mp4",
            "film.ts",
            "open.mp4",
            "open.mkv",
            "lies.mkv",
            "late.mkv",
        ] {
            let (server, started) = play(&path(name)).await;
            assert_eq!(started["way"], "both", "{name}: {started}");
            let reasons = started["reasons"].as_array().unwrap();
            assert_eq!(reasons.last().unwrap()["code"], "keyframes", "{name}");
            // Nobody looks again the next time.
            assert!(kept(&server).await.unwrap().0.is_empty(), "{name}");
        }
    }

    /// A disk can take longer than a request may. Then the next one would begin again, and never get further.
    #[tokio::test]
    async fn what_someone_gave_up_waiting_for_is_kept_for_the_next() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        film(&path("film.mkv"), &[]);
        let real = testing::ffmpeg();
        symlink(&real, path("ffmpeg")).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *read_intervals*)\n: >'{0}/asked'\n\
             while [ ! -e '{0}/go' ]; do /bin/sleep 0.01; done\nesac\nexec '{1}' \"$@\"\n",
            folder.path().display(),
            real.with_file_name("ffprobe").display(),
        );
        fs::write(path("ffprobe"), script).unwrap();
        fs::set_permissions(path("ffprobe"), fs::Permissions::from_mode(0o755)).unwrap();
        let slow = testing::find_ffmpeg(&path("ffmpeg")).await;
        let server = TestServer::with_this_ffmpeg(slow).await;
        let library = server.add_library(&server.admin().await, "Films").await;
        let bytes = fs::read(path("film.mkv")).unwrap();
        let about = look_into(&path("film.mkv")).await;
        server.add_film(&library, "film", None, &bytes, about).await;
        let mut db = server.app.db.acquire().await.unwrap();
        let file = titles::files_of(&mut db, &["film"])
            .await
            .unwrap()
            .remove(0);
        drop(db);
        for what in ["keyframes", "sound_ms"] {
            let (app, file) = (server.app.clone(), file.clone());
            let asks = tokio::spawn(async move {
                match what {
                    "keyframes" => cuts(&app, &file).await.map(drop),
                    _ => sound_length(&app, &file, 120 * SECOND).await.map(drop),
                }
            });
            // It hangs here when it fails.
            while !path("asked").exists() {
                sleep(Duration::from_millis(5)).await;
            }
            asks.abort();
            assert!(asks.await.unwrap_err().is_cancelled());
            fs::write(path("go"), "").unwrap();
            let is_kept = format!("SELECT {what} IS NOT NULL FROM files");
            let is_kept = || sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(is_kept.clone()));
            while !is_kept().fetch_one(&server.app.db).await.unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
            fs::remove_file(path("go")).unwrap();
            fs::remove_file(path("asked")).unwrap();
        }
    }

    /// Whatever is in the file: an answer or an error, and never more memory than `LARGEST_INDEX`.
    #[test]
    fn a_made_up_index_does_no_harm() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["film.mkv", "film.mp4"] {
            let path = folder.path().join(name);
            film(&path, &[]);
            let good = fs::read(&path).unwrap();
            let file = File::options().read(true).write(true).open(&path).unwrap();
            let times = list(&file, 1).unwrap().unwrap();
            assert_eq!(times.len(), 48, "{name}: {times:?}");
            // Where the index is: at the start, and at the end.
            let edges = (0..600).chain(good.len() - 6000..good.len());
            for at in edges {
                let bad = [0, 1, 0x7f, 0x80, 0xff][at % 5];
                for bad in [&[bad][..], &[0xff; 8]] {
                    file.write_all_at(bad, at as u64).unwrap();
                    let _ = list(&file, 1);
                    let end = good.len().min(at + bad.len());
                    file.set_len(good.len() as u64).unwrap();
                    file.write_all_at(&good[at..end], at as u64).unwrap();
                }
            }
            // One that is still being copied.
            for length in (0..good.len()).step_by(997) {
                file.set_len(length as u64).unwrap();
                let _ = list(&file, 1);
            }
        }
        assert!(list(&File::open("/dev/null").unwrap(), 0).is_err());
        // An index that goes on to the end of a file without end.
        let path = folder.path().join("endless.mp4");
        fs::write(&path, b"\0\0\0\0moov").unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1 << 42)
            .unwrap();
        assert!(list(&File::open(&path).unwrap(), 0).is_err());
    }

    /// Lists that name themselves and each other, and claim to be large.
    #[test]
    fn an_index_that_never_ends_is_left() {
        const SIZE: u64 = LARGEST_INDEX / 3;
        let folder = tempfile::tempdir().unwrap();
        let has_read = || -> u64 {
            let said = fs::read_to_string("/proc/thread-self/io").unwrap();
            let read = said.lines().find_map(|line| line.strip_prefix("rchar: "));
            read.unwrap().parse().unwrap()
        };
        for lists in [1, 5] {
            let path = folder.path().join("lists.mkv");
            let film = File::create_new(&path).unwrap();
            // The start of an MKV, and a film without a size.
            #[rustfmt::skip]
            let start = [
                0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ];
            film.write_all_at(&start, 0).unwrap();
            let mut at = start.len() as u64;
            for _ in 0..lists {
                let mut list = vec![0x11, 0x4d, 0x9b, 0x74];
                list.extend((SIZE | 1 << 56).to_be_bytes());
                // "The index is at 0", which is the first list.
                let index = [
                    0x4d, 0xbb, 0x8b, 0x53, 0xab, 0x84, 0x1c, 0x53, 0xbb, 0x6b, 0x53, 0xac, 0x81, 0,
                ];
                list.extend(index.repeat(100));
                film.write_all_at(&list, at).unwrap();
                at += 12 + SIZE;
            }
            film.set_len(at).unwrap();
            let before = has_read();
            let found = list(&File::open(&path).unwrap(), 0);
            assert!(!matches!(found, Ok(Some(_))));
            let read = has_read() - before;
            assert!(read < LARGEST_INDEX + 1024 * 1024, "{lists}: {read}");
            fs::remove_file(path).unwrap();
        }

        // More keyframes than any film has: a row for each, and one length for all.
        let one = |name: &[u8; 4], inside: &[&[u8]]| {
            let inside = inside.concat();
            let size = (inside.len() as u32 + 8).to_be_bytes();
            [&size, &name[..], &inside].concat()
        };
        let index = |count: u32| {
            let rows: Vec<u8> = (1..=count).flat_map(u32::to_be_bytes).collect();
            let count = &count.to_be_bytes()[..];
            let (none, each) = (&[0; 4][..], &1_u32.to_be_bytes()[..]);
            let keyframes = one(b"stss", &[none, count, &rows]);
            let lengths = one(b"stts", &[none, each, count, each]);
            let tables = one(b"minf", &[&one(b"stbl", &[&keyframes, &lengths])]);
            let head = one(b"mdhd", &[&[0; 12], &1000_u32.to_be_bytes(), &[0; 8]]);
            one(
                b"moov",
                &[&one(b"trak", &[&one(b"mdia", &[&head, &tables])])],
            )
        };
        let path = folder.path().join("many.mp4");
        for (count, is_taken) in [(1000, true), (MOST_KEYFRAMES as u32 + 1, false)] {
            fs::write(&path, index(count)).unwrap();
            let found = list(&File::open(&path).unwrap(), 0);
            assert_eq!(
                found.is_ok_and(|times| times.is_some()),
                is_taken,
                "{count}"
            );
        }
    }
}
