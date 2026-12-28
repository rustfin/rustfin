//! Where the picture of a film can be cut as it is: at its keyframes. From the index in the file, because reading
//! all of a large one takes minutes. Also when its sound ends, which a conversion has to know too.
//!
//! Our own reader: of the crates, `re_mp4` panics or takes any amount of memory with a made-up file, and
//! `matroska-demuxer` keeps the index to itself. This one reads a few tables, never more than `LARGEST_INDEX` of a
//! file, lists at most `MOST_KEYFRAMES`, and believes nothing before ffprobe has found the same ones.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io,
    os::unix::fs::FileExt,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use data_encoding::HEXLOWER;
use sqlx::types;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, BufReader},
    sync::{Mutex, OwnedMutexGuard},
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
/// How many files are looked into at once, whoever asks: each takes up to `LARGEST_INDEX` and `LOOK_MEMORY`.
const AT_ONCE: usize = 4;
const LOOK_TIME: Duration = Duration::from_secs(10);
const LOOK_MEMORY: u64 = 256 * 1024 * 1024;
/// How many keyframes ffprobe looks at beside the first, and how much of each.
const SAMPLES: usize = 7;
const MOST_DATA: usize = 64 * 1024;
/// Many files count in milliseconds, so two ways to the same moment can be so many microseconds apart.
const ROUNDING: i64 = 1_000;
/// A film that says it is there after more than 30 years says nonsense, and sums with it would not fit.
const LATEST: i64 = 1_000_000_000 * SECOND;

/// In `Conversions`. Each file has its own one of them, so whoever asks for the same file waits for the first, and
/// then finds what that one has kept.
// ponytail: two files can wait for each other while another turn is free. And a disk that hangs keeps a turn. More
// of them if that ever takes long.
pub type Turns = [Arc<Mutex<()>>; AT_ONCE];

/// In `Conversions`: when the sounds end that aren't the main one of their film, by the ID and version of the file and
/// the number of the stream.
// ponytail: a restart forgets them, and finding one again takes a moment. A table if that ever takes long.
pub type SoundLengths = std::sync::Mutex<HashMap<(String, String, u32), i64>>;

async fn turn(app: &App, file: &TitleFile) -> OwnedMutexGuard<()> {
    let sum: usize = file.id.bytes().map(usize::from).sum();
    let turn = &app.conversions.index_turns[sum % AT_ONCE];
    turn.clone().lock_owned().await
}

/// The keyframes at which a file is cut in parts, in microseconds from its start. The first part has all before the
/// second one, and the first number says when its picture begins. None: it has to be converted.
/// Found the first time that someone plays it, and then kept in `files.keyframes`.
pub async fn cuts(app: &App, file: &TitleFile) -> sqlx::Result<Option<Vec<i64>>> {
    if let Some(known) = known_cuts(app, file).await? {
        return Ok(Some(known).filter(|cuts| !cuts.is_empty()));
    }
    let turn = turn(app, file).await;
    // Someone else can have found them by now.
    if let Some(known) = known_cuts(app, file).await? {
        return Ok(Some(known).filter(|cuts| !cuts.is_empty()));
    }
    let (app, file) = (app.clone(), file.clone());
    to_the_end(turn, async move {
        let cuts = match find(&app, &file).await? {
            Ok(cuts) => cuts,
            Err(error) => {
                // It can be the disk, so nothing is kept.
                tracing::warn!(%error, title = file.title_id, "can't read the index of a title's file");
                return Ok(None);
            }
        };
        // Not if a look has found another version of the file in the meantime.
        sqlx::query("UPDATE files SET keyframes = ? WHERE id = ? AND size = ? AND modified_at = ?")
            // None at all: it was looked at, and can't be cut.
            .bind(types::Json(cuts.as_deref().unwrap_or_default()))
            .bind(&file.id)
            .bind(file.size)
            .bind(file.modified_at)
            .execute(&app.db)
            .await?;
        Ok(cuts)
    })
    .await
}

/// What `cuts` has kept. Empty: it can't be cut.
async fn known_cuts(app: &App, file: &TitleFile) -> sqlx::Result<Option<Vec<i64>>> {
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
    Ok(known.flatten().map(|cuts| cuts.0).filter(is_good))
}

/// Goes on when whoever asked gives up, as after the time limit of a request. The next one finds what this keeps,
/// and doesn't begin again. The turn is over when the work is, and not before.
async fn to_the_end<T: Send + 'static>(
    turn: OwnedMutexGuard<()>,
    work: impl Future<Output = sqlx::Result<T>> + Send + 'static,
) -> sqlx::Result<T> {
    let done = tokio::spawn(async move {
        let _turn = turn;
        work.await
    });
    done.await
        .map_err(|error| sqlx::Error::Io(io::Error::other(error)))?
}

async fn find(app: &App, file: &TitleFile) -> sqlx::Result<io::Result<Option<Vec<i64>>>> {
    let (Some(video), Some(duration)) = (file.tracks().video, file.duration_ms) else {
        return Ok(Ok(None));
    };
    let film = match titles::open_again(app, file).await? {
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

/// How long this sound of a film goes on, in microseconds. As long as the film, if it stops less than a second sooner.
/// One that begins later than the film always ends a moment sooner here: it has to be converted, because browsers never
/// start when the first part has no sound. Found the first time that someone plays it, and then kept: that of the main
/// sound in `files.sound_ms`, and the others in `SoundLengths`.
pub async fn sound_length(
    app: &App,
    file: &TitleFile,
    sound: u32,
    film_length: i64,
) -> sqlx::Result<i64> {
    if let Some(known) = known_sound_length(app, file, sound, film_length).await? {
        return Ok(known);
    }
    let turn = turn(app, file).await;
    if let Some(known) = known_sound_length(app, file, sound, film_length).await? {
        return Ok(known);
    }
    let (app, file) = (app.clone(), file.clone());
    to_the_end(turn, async move {
        let found = match titles::open_again(&app, &file).await? {
            Ok(film) => find_sound_length(&app, &film, sound, film_length).await,
            Err(error) => Err(error),
        };
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                // It can be the disk, so nothing is kept.
                tracing::warn!(%error, title = file.title_id, "can't find the end of the sound in a title's file");
                return Ok(film_length);
            }
        };
        if !file.tracks().is_main(sound) {
            let lengths = &app.conversions.sound_lengths;
            let mut lengths = lengths.lock().expect("no panic while locked");
            lengths.insert((file.id.clone(), file.version(), sound), found);
            return Ok(found);
        }
        sqlx::query("UPDATE files SET sound_ms = ? WHERE id = ? AND size = ? AND modified_at = ?")
            .bind(found / 1000)
            .bind(&file.id)
            .bind(file.size)
            .bind(file.modified_at)
            .execute(&app.db)
            .await?;
        Ok(found)
    })
    .await
}

async fn known_sound_length(
    app: &App,
    file: &TitleFile,
    sound: u32,
    film_length: i64,
) -> sqlx::Result<Option<i64>> {
    if !file.tracks().is_main(sound) {
        let lengths = &app.conversions.sound_lengths;
        let lengths = lengths.lock().expect("no panic while locked");
        return Ok(lengths
            .get(&(file.id.clone(), file.version(), sound))
            .copied());
    }
    let known: Option<Option<i64>> = sqlx::query_scalar("SELECT sound_ms FROM files WHERE id = ?")
        .bind(&file.id)
        .fetch_optional(&app.db)
        .await?;
    let known = known.flatten();
    Ok(known.map(|known| known.saturating_mul(1000).clamp(0, film_length)))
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
    let whole = if last(0, SECOND).await?.is_some() {
        length
    } else {
        length - ROUNDING
    };
    const AT_THE_END: i64 = 5 * SECOND;
    let tail = (length - AT_THE_END).max(0);
    let found = last(tail, 2 * AT_THE_END).await?;
    // An MP4 also says the last piece it has when that is long before.
    if let Some(found) = found.filter(|found| *found >= tail - AT_THE_END) {
        return Ok(if length - found < SECOND {
            whole
        } else {
            found
        });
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

/// When the film starts, and when the last piece of this sound ends, from one place in the film on.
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
            "packet=stream_index,pts_time,duration_time:format=start_time",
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
                let long = parts.next().and_then(micros).unwrap_or_default();
                last = last.max(micros(time).map(|time| time.saturating_add(long)));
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
    (begins < length).then_some(cuts)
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
        let left = length.saturating_sub(at);
        if left < 8 {
            return Ok(None);
        }
        let mut head = read(film, at, 16.min(left))?;
        head.resize(16, 0);
        let (size, before) = match number(&head[..4]) {
            // The last one.
            0 => (left, 8),
            1 => (number(&head[8..]), 16),
            size => (size, 8),
        };
        if !(before..=left).contains(&size) {
            return Err(nonsense());
        }
        if &head[4..8] == b"moov" {
            let index = read(film, at + before, size - before)?;
            return Ok(times_in_moov(&index, stream));
        }
        at += size;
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
        let shown = i64::try_from(time).ok()?;
        let shown = shown.checked_add(i64::from(later as u32 as i32))?;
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
    // For all together: lists can name each other, and one can claim to be large again and again.
    let mut left = LARGEST_INDEX;
    let mut read_piece = |at: u64, size: u64| {
        left = left.checked_sub(size).ok_or_else(nonsense)?;
        read(film, at, size)
    };
    for _ in 0..MOST_STEPS {
        if info.is_some() && tracks.is_some() && cues.is_some() {
            break;
        }
        let head = if at < length { head_at(at)? } else { None };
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
    use std::{fs, path::Path};

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::testing::{TestServer, look_into, run_ffmpeg, until};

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

    #[tokio::test]
    async fn each_sound_of_a_film_has_its_own_length() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("film.mkv");
        let how = "-f lavfi -i testsrc2=s=64x36:r=10:d=12 -f lavfi -i sine=d=9 -f lavfi -i sine=d=3 -f lavfi -i \
             sine=d=6 -map 0 -map 1 -map 2 -map 3 -c:v libx264 -c:a aac";
        let mut args: Vec<&str> = how.split_whitespace().collect();
        args.push(path.to_str().unwrap());
        run_ffmpeg(&args);
        let server = TestServer::with_ffmpeg().await;
        let library = server.add_library(&server.admin().await, "Films").await;
        let (bytes, about) = (fs::read(&path).unwrap(), look_into(&path).await);
        server.add_film(&library, "film", None, &bytes, about).await;
        let mut db = server.app.db.acquire().await.unwrap();
        let file = titles::files_of(&mut db, &["film"])
            .await
            .unwrap()
            .remove(0);
        drop(db);
        // First they are found, and then known. The first sound is the main one.
        for _ in 0..2 {
            for (sound, ends) in [(2, 3), (3, 6), (1, 9)] {
                let length = sound_length(&server.app, &file, sound, 12 * SECOND);
                let apart = length.await.unwrap() - ends * SECOND;
                assert!(apart.abs() < SECOND / 10, "{sound}: {apart}");
            }
        }
    }

    /// With so many files to ask about, and an ffprobe that says each time that it was asked, and then waits for a
    /// file `go`.
    async fn slow_server(films: usize) -> (TempDir, TestServer, Vec<TitleFile>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("film.mkv");
        film(&path, &[]);
        let mut server = TestServer::with_ffmpeg().await;
        let script = "case \"$*\" in *read_intervals*)\necho >>\"$home/asked\"\n\
             while [ ! -e \"$home/go\" ]; do sleep 0.01; done\nesac\nexec \"$real\" \"$@\"";
        server.use_script(folder.path(), "ffprobe", script).await;
        let library = server.add_library(&server.admin().await, "Films").await;
        let bytes = fs::read(&path).unwrap();
        let mut files = Vec::new();
        for film in 0..films {
            let (name, about) = (format!("film {film}"), look_into(&path).await);
            server.add_film(&library, &name, None, &bytes, about).await;
            let mut db = server.app.db.acquire().await.unwrap();
            files.append(&mut titles::files_of(&mut db, &[&name]).await.unwrap());
        }
        (folder, server, files)
    }

    fn asked(folder: &TempDir) -> usize {
        fs::read(folder.path().join("asked")).map_or(0, |asked| asked.len())
    }

    async fn is_kept(server: &TestServer, what: &str) -> bool {
        let is_kept = format!("SELECT {what} IS NOT NULL FROM files");
        let is_kept = sqlx::query_scalar(sqlx::AssertSqlSafe(is_kept));
        is_kept.fetch_one(&server.app.db).await.unwrap()
    }

    fn ask(server: &TestServer, what: &str, file: &TitleFile) -> JoinHandle<()> {
        let (app, file, is_index) = (server.app.clone(), file.clone(), what == "keyframes");
        tokio::spawn(async move {
            if is_index {
                cuts(&app, &file).await.unwrap();
            } else {
                sound_length(&app, &file, 0, 120 * SECOND).await.unwrap();
            }
        })
    }

    /// A disk can take longer than a request may. Then the next one would begin again, and never get further.
    #[tokio::test]
    async fn what_someone_gave_up_waiting_for_is_kept_for_the_next() {
        let (folder, server, files) = slow_server(1).await;
        for what in ["keyframes", "sound_ms"] {
            let asks = ask(&server, what, &files[0]);
            until(async || asked(&folder) > 0).await;
            asks.abort();
            assert!(asks.await.unwrap_err().is_cancelled());
            fs::write(folder.path().join("go"), "").unwrap();
            until(async || is_kept(&server, what).await).await;
            fs::remove_file(folder.path().join("go")).unwrap();
            fs::remove_file(folder.path().join("asked")).unwrap();
        }
    }

    /// A look finds another version of the file while this one is read.
    #[tokio::test]
    async fn what_was_found_in_an_older_version_of_a_file_is_not_kept() {
        let (folder, server, files) = slow_server(1).await;
        for what in ["keyframes", "sound_ms"] {
            let asks = ask(&server, what, &files[0]);
            until(async || asked(&folder) > 0).await;
            sqlx::raw_sql("UPDATE files SET size = size + 1")
                .execute(&server.app.db)
                .await
                .unwrap();
            fs::write(folder.path().join("go"), "").unwrap();
            asks.await.unwrap();
            assert!(!is_kept(&server, what).await, "{what}");
            sqlx::raw_sql("UPDATE files SET size = size - 1")
                .execute(&server.app.db)
                .await
                .unwrap();
            ask(&server, what, &files[0]).await.unwrap();
            assert!(is_kept(&server, what).await, "{what}");
            fs::remove_file(folder.path().join("go")).unwrap();
            fs::remove_file(folder.path().join("asked")).unwrap();
        }
    }

    /// Someone starts many films that nobody has played before, each of them three times, and gives up on some.
    #[tokio::test]
    async fn only_a_few_files_are_looked_into_at_once_and_each_only_once() {
        let (folder, server, files) = slow_server(2 * AT_ONCE).await;
        let turns = &server.app.conversions.index_turns;
        let has_all = async |count: usize| {
            // Each one that waits for a turn or has it holds on to it.
            until(async || turns.iter().map(Arc::strong_count).sum::<usize>() == AT_ONCE + count)
                .await;
        };
        let mut asks = Vec::new();
        for file in files.iter().chain(&files).chain(&files) {
            asks.push(ask(&server, "keyframes", file));
        }
        has_all(6 * AT_ONCE).await;
        until(async || asked(&folder) >= AT_ONCE).await;
        assert_eq!(asked(&folder), AT_ONCE);
        // Whoever gives up doesn't make place for more, as long as the work for them goes on.
        for asks in asks.drain(..) {
            asks.abort();
            let _ = asks.await;
        }
        has_all(AT_ONCE).await;
        for file in files.iter().chain(&files) {
            asks.push(ask(&server, "keyframes", file));
        }
        has_all(5 * AT_ONCE).await;
        assert_eq!(asked(&folder), AT_ONCE);
        fs::write(folder.path().join("go"), "").unwrap();
        for asks in asks {
            asks.await.unwrap();
        }
        assert_eq!(asked(&folder), files.len());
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
        // Something before the index that says it is larger than any file, and one that only goes on after the end.
        for size in [u64::MAX, u64::MAX - 7, 1 << 63, 100] {
            let film = [
                b"\0\0\0\x01free",
                &size.to_be_bytes()[..],
                b"\0\0\0\x08moov",
            ]
            .concat();
            fs::write(&path, film).unwrap();
            let found = list(&File::open(&path).unwrap(), 0);
            assert!(is_nonsense(&found.unwrap_err()), "{size}");
        }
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
        let index = |keyframes: &[u32], lengths: &[u32], later: &[u32]| {
            // How many rows there are, and then what is in them.
            let table = |name, numbers: &[u32], in_row: u32| {
                let rows = [0, numbers.len() as u32 / in_row];
                let numbers = rows.iter().chain(numbers);
                let bytes: Vec<u8> = numbers.flat_map(|number| number.to_be_bytes()).collect();
                one(name, &[&bytes])
            };
            let tables = [
                table(b"stss", keyframes, 1),
                table(b"stts", lengths, 2),
                table(b"ctts", later, 2),
            ];
            let tables = one(b"minf", &[&one(b"stbl", &[&tables.concat()])]);
            let head = one(b"mdhd", &[&[0; 12], &1000_u32.to_be_bytes(), &[0; 8]]);
            one(
                b"moov",
                &[&one(b"trak", &[&one(b"mdia", &[&head, &tables])])],
            )
        };
        let path = folder.path().join("many.mp4");
        for (count, is_taken) in [(1000, true), (MOST_KEYFRAMES as u32 + 1, false)] {
            let all: Vec<u32> = (1..=count).collect();
            fs::write(&path, index(&all, &[count, 1], &[])).unwrap();
            let found = list(&File::open(&path).unwrap(), 0);
            assert_eq!(
                found.is_ok_and(|times| times.is_some()),
                is_taken,
                "{count}"
            );
        }
        // Shown later than any time that there is.
        let lengths = [1 << 31, u32::MAX, 2, 1 << 30];
        let film = index(&[(1 << 31) + 2], &lengths, &[u32::MAX, i32::MAX as u32]);
        fs::write(&path, film).unwrap();
        let found = list(&File::open(&path).unwrap(), 0);
        assert!(found.unwrap().is_none());
    }
}
