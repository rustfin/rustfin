//! The subtitles of a film: which ones there are, reading them with FFmpeg, and sending them as WebVTT.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read, Seek, Write},
    os::fd::FromRawFd,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Query, State},
    http::{HeaderName, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use futures_util::{TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
    select,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc},
    task::spawn_blocking,
    time::{sleep, timeout},
};
use utoipa::ToSchema;

use crate::{
    api::{App, ErrorCode, Failure, Id},
    decide::Way,
    ffmpeg::Program,
    languages, playback,
    probe::Tracks,
    scan::{LONGEST_READ, ask_disk},
    sessions::TokenHash,
    titles::{self, TitleFile},
};

/// What ffprobe calls the ones that are text, so the server can send them.
const TEXT: [&str; 6] = ["ass", "mov_text", "ssa", "subrip", "text", "webvtt"];
/// And the ones that are pictures, as on discs.
const PICTURES: [&str; 4] = ["dvb_subtitle", "dvd_subtitle", "hdmv_pgs_subtitle", "xsub"];
/// What a file with subtitles beside a film is called.
pub const ENDINGS: [&str; 4] = ["ass", "srt", "ssa", "vtt"];
/// A larger file beside a film isn't read. Those of a long film have a few hundred thousand bytes.
pub const LARGEST: u64 = 10 * 1024 * 1024;

/// How many FFmpegs read subtitles at once. Each reads all of its film, sound and picture too.
const AT_ONCE: usize = 16;
/// How long someone waits for one of them. Then the app has to ask again.
const LONGEST_WAIT: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 5000 });
/// One is ended after the length of the film and this. It takes that long when the film has hardly any lines: FFmpeg
/// waits as long as the film goes on without one.
const MORE_TIME: Duration = Duration::from_secs(60 * 60);
/// How long a file beside a film may take until its first line, and ffprobe to say when the film begins.
const LONGEST_START: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 15 });
const MEMORY: u64 = 256 * 1024 * 1024;
/// Of one line that FFmpeg writes, with all its styles. A longer one is left out: it is a drawing or no subtitle.
const LONGEST_LINE: u64 = 16 * 1024;
/// More than this isn't sent of one track, however long it goes on.
const MOST_SENT: usize = 20 * 1024 * 1024;
/// FFmpeg leaves out what began before the place it jumps to, also what is still shown there. So it starts this much
/// sooner, in milliseconds.
const SOONER: i64 = 30_000;
/// After so long without a line an empty one is sent: some films have ten minutes between two, and a proxy would end the
/// answer. The server also looks this often whether the pass still works.
const SIGN_OF_LIFE: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 5000 });

/// Subtitles that can be shown.
#[derive(Clone, Debug, FromRow, Serialize, ToSchema)]
pub struct Subtitle {
    /// For their address, which the description of `startPlayback` explains.
    pub id: String,
    /// As `Intl.DisplayNames` takes it, such as `en` or `pt-BR`. None: unknown.
    pub language: Option<String>,
    /// What the file calls them.
    pub title: Option<String>,
    /// Only for what someone who understands the sound can't: signs, or a few words in another language.
    pub is_forced: bool,
    /// They also say what else is to be heard, for the hard of hearing.
    pub is_for_deaf: bool,
}

/// All subtitles of a file.
pub struct Offer {
    pub subtitles: Vec<Subtitle>,
    /// It has some that are pictures, which the server can't send.
    pub has_pictures: bool,
}

/// Those in the file first, and then those beside it. The ID of one in the file is the number of its stream.
pub async fn of(
    db: &mut SqliteConnection,
    file: Option<&str>,
    tracks: &Tracks,
) -> sqlx::Result<Offer> {
    let is_text = |codec: &str| TEXT.contains(&codec);
    let inside = tracks.subtitles.iter().filter(|is| is_text(&is.codec));
    let mut subtitles: Vec<Subtitle> = inside
        .map(|is| Subtitle {
            id: is.index.to_string(),
            language: is.language.as_deref().and_then(languages::read),
            title: is.title.clone(),
            is_forced: is.is_forced(),
            is_for_deaf: is.is_for_deaf(),
        })
        .collect();
    let beside: Vec<Subtitle> = sqlx::query_as(
        "SELECT id, language, title, is_forced, is_for_deaf FROM subtitle_files WHERE file_id = ? ORDER BY path",
    )
    .bind(file)
    .fetch_all(db)
    .await?;
    subtitles.extend(beside);
    let mut codecs = tracks.subtitles.iter().map(|is| &*is.codec);
    Ok(Offer {
        subtitles,
        has_pictures: codecs.any(|codec| PICTURES.contains(&codec)),
    })
}

/// The subtitles that are read right now. In `App`.
pub struct Runs {
    places: Arc<Semaphore>,
    /// Tells the one of each pass that another took its place.
    of_passes: Mutex<HashMap<TokenHash, Arc<Notify>>>,
}

impl Default for Runs {
    fn default() -> Self {
        Self {
            places: Arc::new(Semaphore::new(AT_ONCE)),
            of_passes: Mutex::default(),
        }
    }
}

/// A place for one FFmpeg. It is free again when this is dropped, also while it still waits for one.
struct Turn {
    runs: Arc<Runs>,
    pass: TokenHash,
    is_over: Arc<Notify>,
    place: Option<OwnedSemaphorePermit>,
}

impl Runs {
    /// Ends the one that the pass has: someone who jumps asks again while it still runs. None: too many others.
    async fn turn(self: &Arc<Self>, pass: TokenHash) -> Option<Turn> {
        let is_over = Arc::new(Notify::new());
        let before = self.of_passes().insert(pass, is_over.clone());
        if let Some(before) = before {
            before.notify_one();
        }
        let mut turn = Turn {
            runs: self.clone(),
            pass,
            is_over,
            place: None,
        };
        let place = timeout(LONGEST_WAIT, self.places.clone().acquire_owned()).await;
        turn.place = Some(place.ok()?.ok()?);
        Some(turn)
    }

    fn of_passes(&self) -> std::sync::MutexGuard<'_, HashMap<TokenHash, Arc<Notify>>> {
        self.of_passes.lock().expect("no panic while locked")
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut all = self.runs.of_passes();
        // Unless another has taken its place.
        if all
            .get(&self.pass)
            .is_some_and(|now| Arc::ptr_eq(now, &self.is_over))
        {
            all.remove(&self.pass);
        }
        self.place = None;
    }
}

#[derive(Deserialize)]
pub struct From {
    /// In milliseconds from the start of the film.
    #[serde(default)]
    from: u32,
}

/// Sends the subtitles with the ID in `name`, such as `3.vtt`, to whoever has the pass. The lines come as FFmpeg reads
/// them, because that takes minutes for a whole film.
pub async fn send(
    State(app): State<App>,
    Id((pass, name)): Id<(String, String)>,
    Query(From { from }): Query<From>,
) -> Result<Response, Failure> {
    let id = name.strip_suffix(".vtt").ok_or_else(not_there)?;
    let pass: TokenHash = Sha256::digest(pass).into();
    let checked_at = app.clock.now();
    let (file, way) = playback::file_of_pass(&app, &pass).await?;
    let from = i64::from(from);
    let tracks = file.tracks().subtitles;
    let mut inside = tracks.iter().filter(|is| TEXT.contains(&&*is.codec));
    let track = inside.find(|is| is.index.to_string() == id);
    let is_beside = track.is_none();
    let not_now = || Failure::from(ErrorCode::ServiceUnavailable);
    // Before any file is read.
    let turn = app.subtitles.turn(pass).await.ok_or_else(not_now)?;
    let ready = async {
        match track {
            Some(track) => from_film(&app, &file, track.index, way, from).await,
            None => from_beside(&app, &file, id, way).await,
        }
    };
    let (command, later) = select! {
        ready = ready => ready?,
        () = turn.is_over.notified() => return Err(not_now()),
        () = end_of(&app, pass) => return Err(not_there()),
    };
    let length = file.duration_ms.and_then(|length| length.try_into().ok());
    let read = Reading {
        from,
        later,
        is_beside,
        longest: Duration::from_millis(length.unwrap_or_default()) + MORE_TIME,
    };
    let mut lines = read.start(app.clone(), command, turn).map_err(|error| {
        tracing::error!(%error, "can't start FFmpeg for subtitles");
        Failure::from(ErrorCode::InternalServerError)
    })?;
    let mut head = "WEBVTT\n\n".to_owned();
    // The next line of a film can be minutes away, but a file beside it is read at once, and may be anything.
    if is_beside {
        match timeout(LONGEST_START, lines.recv()).await {
            Ok(Some(Piece::Line(line))) => head += &line,
            Ok(Some(Piece::End)) => return Ok(answer(Body::from(head))),
            _ => return Err(not_there()),
        }
    }
    let lines = Body::from_stream(as_they_come(head, lines));
    let lines = playback::while_it_works(app, pass, checked_at, lines);
    Ok(answer(with_signs_of_life(lines)))
}

fn not_there() -> Failure {
    ErrorCode::NotFound.into()
}

fn answer(body: Body) -> Response {
    let headers = [
        (CONTENT_TYPE, "text/vtt; charset=utf-8"),
        // Or nginx holds the lines back until it has many.
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    (headers, body).into_response()
}

async fn open(app: &App, file: &TitleFile) -> Result<File, Failure> {
    titles::open_again(app, file).await?.map_err(|error| {
        tracing::warn!(%error, title = file.title_id, "can't open the file of a title for its subtitles");
        not_there()
    })
}

/// Reads one track out of a film, from a little before `from`. Also how much to add to the times it says, which have to
/// count from where the player does.
async fn from_film(
    app: &App,
    file: &TitleFile,
    stream: u32,
    way: Way,
    from: i64,
) -> Result<(Command, i64), Failure> {
    let film = open(app, file).await?;
    let start = (from - SOONER).max(0);
    let place = format!("{}.{:03}", start / 1000, start % 1000);
    // Reading as fast as it can would keep the disk busy with a film that maybe nobody watches to the end.
    let mut before = vec!["-readrate", "10", "-readrate_initial_burst", "330"];
    // A player that gets the file goes by the times in it, and so does this. A converted film begins at 0, wherever
    // the times in its file do, and FFmpeg counts like that by itself, but from the place it jumped to.
    let is_as_it_is = way == Way::AsIs;
    if is_as_it_is {
        before.extend(["-copyts", "-seek_timestamp", "1"]);
    }
    if start > 0 {
        before.extend(["-ss", &place]);
    }
    let command = app.ffmpeg.command(Program::Ffmpeg, film, MEMORY, &before);
    let mut command = command.map_err(|_| not_there())?;
    command.args(["-map", &format!("0:{stream}")]);
    Ok((command, if is_as_it_is { 0 } else { start }))
}

/// Reads a file beside a film, all of it, and says what to add to its times. They count from where the film begins, as
/// ordinary players take them. That is 0 for a converted film, but not always by the times in the film's own file.
async fn from_beside(
    app: &App,
    file: &TitleFile,
    id: &str,
    way: Way,
) -> Result<(Command, i64), Failure> {
    let found: Option<(String, String)> = sqlx::query_as(
        "SELECT s.path, f.folder FROM subtitle_files s JOIN files f ON f.id = s.file_id
         WHERE s.id = ? AND s.file_id = ?",
    )
    .bind(id)
    .bind(&file.id)
    .fetch_optional(&app.db)
    .await?;
    let (path, folder) = found.ok_or_else(not_there)?;
    let read = {
        let (app, library) = (app.clone(), file.library_id.clone());
        || async move {
            let file = titles::open_path(&app, &library, &path).await;
            let file = file.map_err(io::Error::other)??;
            spawn_blocking(|| in_memory(&as_utf8(file)?)).await?
        }
    };
    let text = match ask_disk(&folder, LONGEST_READ, read).await {
        Some(Ok(text)) => text,
        Some(Err(error)) => {
            tracing::warn!(%error, title = file.title_id, "can't read a file with subtitles");
            return Err(not_there());
        }
        None => return Err(not_there()),
    };
    let command = app.ffmpeg.read_subtitles(text, MEMORY);
    let command = command.map_err(|_| not_there())?;
    if way != Way::AsIs {
        return Ok((command, 0));
    }
    let start = timeout(LONGEST_START, start_of(app, open(app, file).await?)).await;
    // Nearly every film begins at 0.
    Ok((command, start.ok().flatten().unwrap_or_default()))
}

/// When a film begins by the times in its file, in milliseconds. None: ffprobe doesn't say.
async fn start_of(app: &App, film: File) -> Option<i64> {
    let command = app.ffmpeg.command(Program::Ffprobe, film, MEMORY, &[]);
    let mut command = command.ok()?;
    command.args(["-v", "quiet", "-of", "csv=p=0"]);
    command.args(["-show_entries", "format=start_time"]);
    let said = command.stdout(Stdio::piped()).output().await.ok()?;
    let start: f64 = str::from_utf8(&said.stdout).ok()?.trim().parse().ok()?;
    Some((start * 1000.0).round() as i64)
}

/// What is in a file with text, whatever encoding it is in. FFmpeg only takes UTF-8.
fn as_utf8(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(LARGEST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LARGEST {
        return Err(io::Error::other("it is too large"));
    }
    let marked = Encoding::for_bom(&bytes).map(|(encoding, _)| encoding);
    if marked.is_none() && std::str::from_utf8(&bytes).is_ok() {
        return Ok(bytes);
    }
    let encoding = marked.unwrap_or_else(|| {
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
        detector.feed(&bytes, true);
        detector.guess(None, Utf8Detection::Deny)
    });
    Ok(encoding.decode(&bytes).0.into_owned().into_bytes())
}

/// A file that is nowhere on a disk, because FFmpeg gets what is open and nothing else.
fn in_memory(text: &[u8]) -> io::Result<File> {
    // SAFETY: the name is there during the call.
    let made = unsafe { libc::memfd_create(c"subtitles".as_ptr(), libc::MFD_CLOEXEC) };
    if made < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: it was made right here, so nobody else has it.
    let mut file = unsafe { File::from_raw_fd(made) };
    file.write_all(text)?;
    file.rewind()?;
    Ok(file)
}

enum Piece {
    Line(String),
    /// There are no more. Without this one, the answer is cut off and not whole.
    End,
}

/// One start of FFmpeg.
struct Reading {
    from: i64,
    /// What to add to the times that FFmpeg says.
    later: i64,
    /// Without any line it is no file with subtitles then.
    is_beside: bool,
    /// Then it is ended.
    longest: Duration,
}

impl Reading {
    fn start(
        self,
        app: App,
        mut command: Command,
        turn: Turn,
    ) -> io::Result<mpsc::Receiver<Piece>> {
        // As ASS and not as WebVTT: that would have the drawings of ASS in it as text. Each line at once, in the order
        // of the film: FFmpeg waits for missing numbers otherwise, and after a jump those are all from before it.
        command.args([
            "-v",
            "quiet",
            "-map_metadata",
            "-1",
            "-c:s",
            "ass",
            "-avoid_negative_ts",
            "disabled",
            "-flush_packets",
            "1",
            "-ignore_readorder",
            "1",
            "-f",
            "ass",
            "pipe:1",
        ]);
        let mut ffmpeg = command.stdout(Stdio::piped()).spawn()?;
        let (send, lines) = mpsc::channel(64);
        // Not inside the answer: that stands still while a player reads nothing, and then nobody would end FFmpeg.
        tokio::spawn(async move {
            let all = async {
                if self.read(&mut ffmpeg, &send).await {
                    let _ = send.send(Piece::End).await;
                }
            };
            select! {
                _ = timeout(self.longest, all) => {}
                () = turn.is_over.notified() => {}
                () = end_of(&app, turn.pass) => {}
                // The answer is closed.
                () = send.closed() => {}
            }
        });
        Ok(lines)
    }

    /// Returns whether that was all of them.
    async fn read(&self, ffmpeg: &mut Child, send: &mpsc::Sender<Piece>) -> bool {
        let Some(said) = ffmpeg.stdout.take() else {
            return false;
        };
        let mut said = BufReader::new(said);
        let (mut sent, mut has_lines) = (0, false);
        // Those that begin with the last one.
        let mut together: HashSet<Line> = HashSet::new();
        while let Some(line) = next_line(&mut said).await {
            let Some(line) = Line::read(&line, self.later) else {
                continue;
            };
            has_lines = true;
            if line.end <= self.from {
                continue;
            }
            if together
                .iter()
                .next()
                .is_some_and(|is| is.start != line.start)
            {
                together.clear();
            }
            // Two layers of the same words, one of them for the shadow.
            if together.contains(&line) {
                continue;
            }
            let text = line.as_vtt();
            sent += text.len();
            if sent > MOST_SENT {
                return true;
            }
            if send.send(Piece::Line(text)).await.is_err() {
                return false;
            }
            together.insert(line);
        }
        let is_well = ffmpeg.wait().await.is_ok_and(|how| how.success());
        is_well && (has_lines || !self.is_beside)
    }
}

/// None: there are no more. Of one that is too long only the end comes, which is no line of ASS.
async fn next_line(said: &mut BufReader<ChildStdout>) -> Option<String> {
    loop {
        let mut line = Vec::new();
        let mut part = said.take(LONGEST_LINE);
        part.read_until(b'\n', &mut line).await.ok()?;
        if line.is_empty() {
            return None;
        }
        if line.ends_with(b"\n") {
            return Some(String::from_utf8_lossy(&line).into_owned());
        }
    }
}

fn as_they_come(
    head: String,
    lines: mpsc::Receiver<Piece>,
) -> impl futures_util::Stream<Item = io::Result<String>> {
    stream::try_unfold((Some(head), lines), async |(head, mut lines)| {
        if let Some(head) = head {
            return Ok(Some((head, (None, lines))));
        }
        match lines.recv().await {
            Some(Piece::Line(line)) => Ok(Some((line, (None, lines)))),
            Some(Piece::End) => Ok(None),
            None => Err(io::Error::other("the subtitles were cut off")),
        }
    })
}

/// Done once the pass doesn't work any more. `while_it_works` only looks when a line goes out, and none does while a film
/// has none or a player reads nothing. This is no use of the pass: a film that is paused, with its page still open,
/// would keep the pass and the person's profile open.
async fn end_of(app: &App, pass: TokenHash) {
    loop {
        sleep(SIGN_OF_LIFE).await;
        let id = sqlx::query_scalar("SELECT id FROM playbacks WHERE pass_hash = ?");
        let id: sqlx::Result<Option<String>> = id.bind(&pass[..]).fetch_optional(&app.db).await;
        let works = match id {
            Ok(Some(id)) => playback::still_works(app, &id).await,
            Ok(None) => false,
            Err(_) => true,
        };
        if !works {
            return;
        }
    }
}

/// Sends an empty line whenever none has come for a while.
fn with_signs_of_life(lines: Body) -> Body {
    let lines = lines.into_data_stream();
    Body::from_stream(stream::try_unfold(lines, async |mut lines| match timeout(
        SIGN_OF_LIFE,
        lines.try_next(),
    )
    .await
    {
        Ok(line) => line.map(|line| line.map(|line| (line, lines))),
        Err(_) => Ok(Some(("\n".into(), lines))),
    }))
}

/// What is shown at once, from when to when, in milliseconds.
#[derive(Debug, Eq, Hash, PartialEq)]
struct Line {
    start: i64,
    end: i64,
    /// As WebVTT has it.
    text: String,
}

impl Line {
    /// From a line of ASS as FFmpeg writes it, such as `Dialogue: 0,0:00:01.23,0:00:03.00,Default,,0,0,0,,Hello`.
    /// None: it is something else, or shows nothing.
    fn read(line: &str, later: i64) -> Option<Self> {
        let mut fields = line
            .trim_end()
            .strip_prefix("Dialogue: ")?
            .splitn(10, ',')
            .skip(1);
        // A film's file can say anything about when it begins.
        let mut time = || Some(time(fields.next()?)?.saturating_add(later).max(0));
        let (start, end) = (time()?, time()?);
        let text = words(fields.nth(6)?);
        (start < end && !text.is_empty()).then_some(Self { start, end, text })
    }

    fn as_vtt(&self) -> String {
        let show = |time: i64| {
            let (seconds, rest) = (time / 1000, time % 1000);
            let (minutes, seconds) = (seconds / 60, seconds % 60);
            format!(
                "{:02}:{:02}:{seconds:02}.{rest:03}",
                minutes / 60,
                minutes % 60
            )
        };
        format!(
            "{} --> {}\n{}\n\n",
            show(self.start),
            show(self.end),
            self.text
        )
    }
}

/// From `0:00:01.23`. None: before the place that FFmpeg jumped to, which it writes as `0:00:00.-27`.
fn time(text: &str) -> Option<i64> {
    let (rest, hundredths) = text.split_once('.')?;
    let mut time = 0;
    for part in rest.split(':') {
        time = time * 60 + i64::from(part.parse::<u32>().ok()?);
    }
    Some(time * 1000 + 10 * i64::from(hundredths.parse::<u8>().ok()?))
}

/// The words of a line of ASS, for WebVTT: without drawings, fonts, colors and places. Bold, italic and underlined stay.
fn words(ass: &str) -> String {
    let mut vtt = String::new();
    let (mut is, mut wanted) = ([false; 3], [false; 3]);
    let mut is_drawing = false;
    let mut rest = ass;
    while let Some(sign) = rest.chars().next() {
        if sign == '{'
            && let Some(end) = rest.find('}')
        {
            for code in rest[1..end].split('\\').skip(1) {
                let mut signs = code.chars();
                let name = signs.next().unwrap_or_default();
                let number: Option<u32> = signs.as_str().trim().parse().ok();
                match (name, number) {
                    ('r', _) => wanted = [false; 3],
                    ('p', Some(size)) => is_drawing = size > 0,
                    ('b', Some(weight)) => wanted[0] = weight == 1 || weight > 400,
                    ('i', Some(on)) => wanted[1] = on > 0,
                    ('u', Some(on)) => wanted[2] = on > 0,
                    _ => {}
                }
            }
            rest = &rest[end + 1..];
            continue;
        }
        let behind = &rest[sign.len_utf8()..];
        let (sign, behind) = match (sign, behind.chars().next()) {
            ('\\', Some('N' | 'n')) => ('\n', &behind[1..]),
            ('\\', Some('h')) => (' ', &behind[1..]),
            ('\\', Some(sign @ ('{' | '}'))) => (sign, &behind[1..]),
            _ => (sign, behind),
        };
        rest = behind;
        if is_drawing || (sign.is_control() && sign != '\n') {
            continue;
        }
        if !sign.is_whitespace() {
            change_style(&mut vtt, &mut is, wanted);
        }
        match sign {
            '&' => vtt += "&amp;",
            '<' => vtt += "&lt;",
            // Also so that nothing looks like the arrow between two times.
            '>' => vtt += "&gt;",
            '\n' => {
                // An empty line would end it.
                vtt.truncate(vtt.trim_end().len());
                if !vtt.is_empty() {
                    vtt.push('\n');
                }
            }
            sign => vtt.push(sign),
        }
    }
    vtt.truncate(vtt.trim_end().len());
    change_style(&mut vtt, &mut is, [false; 3]);
    vtt
}

fn change_style(vtt: &mut String, is: &mut [bool; 3], wanted: [bool; 3]) {
    if *is == wanted {
        return;
    }
    const NAMES: [&str; 3] = ["b", "i", "u"];
    let named = |on: [bool; 3]| NAMES.into_iter().zip(on).filter(|(_, on)| *on);
    for (name, _) in named(*is).collect::<Vec<_>>().into_iter().rev() {
        *vtt += &format!("</{name}>");
    }
    for (name, _) in named(wanted) {
        *vtt += &format!("<{name}>");
    }
    *is = wanted;
}

#[cfg(test)]
mod tests {
    use std::{fs, net::SocketAddr, path::Path};

    use axum::{
        body::{BodyDataStream, to_bytes},
        extract::{ConnectInfo, Request},
    };
    use encoding_rs::{BIG5, GBK, SHIFT_JIS, UTF_8, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252};
    use futures_util::TryStreamExt;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        probe::Subtitles,
        scan,
        testing::{Film, TestServer, ffmpeg, run_ffmpeg, until, with_low_priority},
    };

    #[test]
    fn only_the_words_of_a_line_are_left() {
        for (ass, vtt) in [
            ("Hello", "Hello"),
            ("Hello, you", "Hello, you"),
            ("one\\Ntwo\\nthree", "one\ntwo\nthree"),
            // An empty line would end the cue, and what comes after it could be anything.
            ("one\\N\\N \\N\\h\\Ntwo\\N", "one\ntwo"),
            ("{\\i1}one{\\i0} two", "<i>one </i>two"),
            ("{\\b1\\i1}one{\\b0}\\Ntwo", "<b><i>one\n</i></b><i>two</i>"),
            ("{\\b700}one{\\r}two{\\b400}", "<b>one</b>two"),
            ("{\\an8\\pos(1,2)\\c&HFF&}up{comment}", "up"),
            ("{\\p1}m 0 0 l 100 0{\\p0}Sign", "Sign"),
            ("{\\pbo-20\\p4}m 0 0 l 100 0", ""),
            ("{\\pos(1,2)\\i1}", ""),
            (
                "<script>&amp; --> 00:00</script>",
                "&lt;script&gt;&amp;amp; --&gt; 00:00&lt;/script&gt;",
            ),
            ("\\{as it is\\} C:\\x {open", "{as it is} C:\\x {open"),
            ("a\u{1b}\r\u{0}b", "ab"),
            ("\u{4f60}{\\i1}\u{597d}", "\u{4f60}<i>\u{597d}</i>"),
            ("{\\\u{4f60}}x", "x"),
        ] {
            assert_eq!(words(ass), vtt, "{ass}");
        }
        let line = |text: &str| Line::read(text, 60_000).map(|line| line.as_vtt());
        assert_eq!(
            line("Dialogue: 0,1:59:01.23,2:00:03.00,Default,,0,0,0,,a, b\r\n").as_deref(),
            Some("02:00:01.230 --> 02:01:03.000\na, b\n\n")
        );
        // The player begins at 0.
        let line_before = "Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,a";
        assert_eq!(
            Line::read(line_before, -1500).unwrap().as_vtt(),
            "00:00:00.000 --> 00:00:00.500\na\n\n"
        );
        assert_eq!(Line::read(line_before, -5000), None);
        for none in [
            "Style: Default,Arial,16",
            "Dialogue: 0,0:00:00.-27,0:00:01.00,Default,,0,0,0,,before",
            "Dialogue: 0,0:00:01.00,0:00:01.00,Default,,0,0,0,,no time",
            "Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\an8}",
            "Dialogue: 0,0:00:01.00",
        ] {
            assert_eq!(line(none), None, "{none}");
        }
    }

    struct Home {
        server: TestServer,
        admin: String,
        library: String,
    }

    async fn ask(server: &TestServer, address: &str) -> Response {
        let peer = SocketAddr::from(([203, 0, 113, 9], 40000));
        let request = Request::get(address).extension(ConnectInfo(peer));
        let request = request.body(Body::empty()).unwrap();
        server.router.clone().oneshot(request).await.unwrap()
    }

    impl Home {
        async fn new(server: TestServer) -> Self {
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Films").await;
            Self {
                server,
                admin,
                library,
            }
        }

        async fn look(&self) {
            scan::look_through_all(self.server.app.clone())
                .await
                .unwrap();
        }

        async fn play(&self, title: &str) -> Value {
            let new = json!({"title_id": title, "from_start": true});
            let started = self.server.ask(&self.admin, "POST /v1/me/playback", new);
            let started = started.await;
            assert_eq!(started.status, 201, "{}", started.body);
            started.body
        }

        async fn get(&self, address: &str) -> (u16, Vec<u8>) {
            let answer = ask(&self.server, address).await;
            let status = answer.status().as_u16();
            let body = to_bytes(answer.into_body(), 100_000_000).await.unwrap();
            (status, body.to_vec())
        }

        /// When each line begins and ends, in milliseconds, and its words.
        async fn lines(&self, address: &str) -> Vec<(i64, i64, String)> {
            let (status, body) = self.get(address).await;
            assert_eq!(status, 200, "{address}");
            let text = String::from_utf8(body).unwrap();
            let time = |text: &str| {
                let parts = text.split([':', '.']).map(|part| part.parse::<i64>());
                let parts: Vec<i64> = parts.map(Result::unwrap).collect();
                ((parts[0] * 60 + parts[1]) * 60 + parts[2]) * 1000 + parts[3]
            };
            let mut blocks = text.split("\n\n").map(str::trim);
            assert_eq!(blocks.next(), Some("WEBVTT"));
            let blocks = blocks.filter(|block| !block.is_empty()).map(|block| {
                let (times, words) = block.split_once('\n').unwrap();
                let (start, end) = times.split_once(" --> ").unwrap();
                (time(start), time(end), words.to_owned())
            });
            blocks.collect()
        }
    }

    /// Of the subtitles with this ID.
    fn address(started: &Value, id: &str) -> String {
        let address = started["address"].as_str().unwrap();
        let (pass, _) = address.rsplit_once('/').unwrap();
        format!("{pass}/subtitles/{id}.vtt")
    }

    /// When the picture becomes white, in milliseconds, by the times that are in the file.
    fn flashes(film: &[u8]) -> Vec<i64> {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), film).unwrap();
        #[rustfmt::skip]
        let said = with_low_priority(&ffmpeg())
            .args(["-nostdin", "-v", "error", "-copyts", "-i"]).arg(file.path())
            .args(["-map", "0:v", "-vf", "signalstats,metadata=mode=print:key=lavfi.signalstats.YAVG:file=-"])
            .args(["-f", "null", "-"]).output().unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        let after =
            |line: &str, what: &str| line.split_once(what).unwrap().1.parse::<f64>().unwrap();
        let (mut found, mut was_white, mut lines) = (Vec::new(), false, said.lines());
        while let (Some(time), Some(light)) = (lines.next(), lines.next()) {
            let is_white = after(light, "YAVG=") > 128.0;
            if is_white && !was_white {
                found.push((after(time, "pts_time:") * 1000.0).round() as i64);
            }
            was_white = is_white;
        }
        found
    }

    /// The picture is white exactly while a line says so.
    #[tokio::test]
    async fn the_lines_come_with_their_picture_however_the_film_begins_and_is_played() {
        let home = Home::new(TestServer::with_ffmpeg().await).await;
        let folder = home.server.folder_of(&home.library).await;
        let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        let srt = "1\n00:00:02,500 --> 00:00:03,500\none\n\n2\n00:01:02,500 --> 00:01:03,500\ntwo\n\n\
            3\n00:01:10,000 --> 00:01:11,000\nlast\n";
        let own = home.server.media().join("lines.srt");
        fs::write(&own, srt).unwrap();
        let own = own.to_str().unwrap();
        let is_white = "between(t\\,2.45\\,3.45)+between(t\\,62.45\\,63.45)";
        let picture = format!(
            "color=black:s=320x180:r=10:d=80,drawbox=c=white:t=fill:enable={is_white},format=yuv420p"
        );
        // The way it is played, what comes before each input, and how the file is made.
        #[rustfmt::skip]
        let films: [(&str, &str, &[&str], &[&str]); 7] = [
            ("Plain (2001).mp4", "as_is", &[], &["-c:s", "mov_text"]),
            // With a list of edits that says so. The subtitles in the first begin at 0, and so that film does. The
            // second begins with its picture.
            ("Edited (2002).mp4", "as_is", &["-itsoffset", "0.7"], &["-c:s", "mov_text"]),
            ("Silent (2007).mp4", "as_is", &["-itsoffset", "0.7"], &["-sn"]),
            // Nothing in it begins at 0, and players show it as its times say. It begins later than `SOONER`, or a
            // jump that lands too late by as much would still find the line.
            ("Pieces (2003).mp4", "as_is", &[], &[
                "-c:s", "mov_text", "-output_ts_offset", "40", "-avoid_negative_ts", "disabled",
                "-movflags", "frag_discont+frag_keyframe+empty_moov",
            ]),
            ("Late (2004).mkv", "sound", &[], &["-c:s", "srt", "-output_ts_offset", "0.7"]),
            ("Styled (2005).mkv", "sound", &[], &["-c:s", "ass"]),
            // This kind of file begins at 1.4 seconds by itself. It has lines only beside it.
            ("Beside (2006).ts", "both", &[], &["-sn"]),
        ];
        for (name, _, before, how) in films {
            let mut args = [
                before,
                &["-f", "lavfi", "-i", &picture],
                before,
                &["-i", own],
            ]
            .concat();
            #[rustfmt::skip]
            args.extend(["-map", "0", "-map", "1", "-c:v", "libx264", "-preset", "ultrafast", "-g", "20", "-bf", "0"]);
            args.extend(how);
            let path = path(name);
            args.push(&path);
            run_ffmpeg(&args);
            // The same lines beside each film that begins with its picture.
            if !name.starts_with("Edited") {
                fs::write(Path::new(&path).with_extension("en.srt"), srt).unwrap();
            }
        }
        home.look().await;
        let titles = home.server.ask(&home.admin, "GET /v1/titles", Value::Null);
        let titles = titles.await.body["titles"].clone();
        for (name, way, _, how) in films {
            let title = titles.as_array().unwrap().iter();
            let mut title = title.filter(|title| name.starts_with(title["name"].as_str().unwrap()));
            let started = home
                .play(title.next().unwrap()["id"].as_str().unwrap())
                .await;
            assert_eq!(started["way"], way, "{name}: {started}");
            let place = started["address"].as_str().unwrap();
            let (_, film) = home.get(place).await;
            let white = if way == "as_is" {
                flashes(&film)
            } else {
                let playlist = String::from_utf8(film).unwrap();
                let mut film = Vec::new();
                for part in playlist.lines().filter(|line| !line.starts_with('#')) {
                    let (status, bytes) = home.get(&place.replace("index.m3u8", part)).await;
                    assert_eq!(status, 200, "{name}: {part}");
                    film.extend(bytes);
                }
                // The clock of the parts is this much ahead of the playlist's.
                flashes(&film).into_iter().map(|time| time - 1400).collect()
            };
            assert_eq!(white.len(), 2, "{name}: {white:?}");
            let subtitles = started["subtitles"].as_array().unwrap();
            let is_one = name.starts_with("Edited") || how.contains(&"-sn");
            assert_eq!(subtitles.len(), if is_one { 1 } else { 2 }, "{name}");
            for id in subtitles.iter().map(|is| is["id"].as_str().unwrap()) {
                let address = address(&started, id);
                let fits = |line: &(i64, i64, String), at: i64, words: &str| {
                    assert!(
                        (line.0 - at).abs() < 50,
                        "{name}, {id}: {line:?}, and not at {at}"
                    );
                    assert_eq!(line.2, words, "{name}, {id}");
                };
                let all = home.lines(&address).await;
                assert_eq!(all.len(), 3, "{name}, {id}: {all:?}");
                fits(&all[0], white[0], "one");
                fits(&all[1], white[1], "two");
                // From the middle of one, which is still shown there.
                let from = white[1] + 500;
                let lines = home.lines(&format!("{address}?from={from}")).await;
                assert_eq!(lines.len(), 2, "{name}, {id}: {lines:?}");
                fits(&lines[0], white[1], "two");
                let lines = home.lines(&format!("{address}?from=3600000")).await;
                assert_eq!(lines, [], "{name}, {id}");
            }
            let stop = format!("DELETE /v1/me/playback/{}", started["id"].as_str().unwrap());
            home.server.ask(&home.admin, &stop, Value::Null).await;
        }
    }

    #[tokio::test]
    async fn files_beside_a_film_are_read_in_any_encoding_and_nothing_else_is() {
        let home = Home::new(TestServer::with_ffmpeg().await).await;
        let folder = home.server.folder_of(&home.library).await;
        let path = |name: &str| folder.join(name);
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=320x180:r=10:d=2,format=yuv420p", "-c:v", "libx264", "-preset", "ultrafast",
            path("Film (2010).mp4").to_str().unwrap(),
        ]);
        let srt = |text: &str| format!("1\r\n00:00:01,000 --> 00:00:02,000\r\n{text}\r\n\r\n");
        let polish =
            "Za\u{17c}\u{f3}\u{142}\u{107} g\u{119}\u{15b}l\u{105} ja\u{17a}\u{144}, i co dalej?";
        let russian = "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}, \u{43a}\u{430}\u{43a} \u{434}\u{435}\u{43b}\u{430}?";
        let japanese = "\u{3053}\u{3093}\u{306b}\u{3061}\u{306f}\u{3001}\u{5143}\u{6c17}\u{3067}\u{3059}\u{304b}";
        let chinese = "\u{4f60}\u{597d}\u{ff0c}\u{6211}\u{4eec}\u{8d70}\u{5427}";
        let taiwan = "\u{4f60}\u{597d}\u{ff0c}\u{6211}\u{5011}\u{8d70}\u{5427}";
        let french = "\u{c0} bient\u{f4}t, mon fr\u{e8}re. Tu m'as manqu\u{e9}.";
        for (language, encoding, text) in [
            ("pl", WINDOWS_1250, polish),
            ("ru", WINDOWS_1251, russian),
            ("ja", SHIFT_JIS, japanese),
            ("zh", GBK, chinese),
            ("zh-TW", BIG5, taiwan),
            ("fr", WINDOWS_1252, french),
            ("cs", UTF_8, polish),
        ] {
            let text = srt(text);
            let (bytes, _, has_lost) = encoding.encode(&text);
            assert!(!has_lost, "{language}");
            fs::write(path(&format!("Film (2010).{language}.srt")), bytes).unwrap();
        }
        let marked = |sign: fn(u16) -> [u8; 2]| {
            let text = format!("\u{feff}{}", srt(russian));
            text.encode_utf16().flat_map(sign).collect::<Vec<u8>>()
        };
        let secret = home.server.media().join("secret.srt");
        fs::write(&secret, srt("secret")).unwrap();
        // Without the list of formats, FFmpeg opens the film that this one names.
        let film = home.server.media().join("film.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-i", secret.to_str().unwrap(), "-c:s", "mov_text", "-movflags", "frag_keyframe+empty_moov+default_base_moof",
            film.to_str().unwrap(),
        ]);
        let list = format!(
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4S"
                profiles="urn:mpeg:dash:profile:isoff-main:2011"><Period><AdaptationSet contentType="text">
                <Representation id="0" bandwidth="1"><BaseURL>file:{}</BaseURL></Representation>
                </AdaptationSet></Period></MPD>"#,
            film.display()
        );
        let vtt = "WEBVTT\n\nSTYLE\n::cue { color: red }\n\n00:01.000 --> 00:02.000 line:0\n<v Alex>Hi <i>you</i> &lt;3\n";
        let ass = "[Script Info]\nScriptType: v4.00+\n\n[Events]\n\
            Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
            Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\p1}m 0 0 l 9 9{\\p0}Sign\n\
            Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Over it\n\
            Dialogue: 1,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\bord3}Sign\n";
        for (name, bytes) in [
            ("little.srt", marked(u16::to_le_bytes)),
            ("big.srt", marked(u16::to_be_bytes)),
            ("vtt.vtt", vtt.into()),
            // Its ending is wrong.
            ("other.srt", vtt.into()),
            ("ass.ass", ass.into()),
            ("list.srt", list.into()),
            ("empty.vtt", b"WEBVTT\n\n".to_vec()),
            (
                "odd.srt",
                (0..5000_u32).map(|n| (n * n / 7) as u8).collect(),
            ),
            ("words.srt", b"No times at all".to_vec()),
            ("link.srt", srt("a").into()),
            ("grown.srt", srt("a").into()),
            ("gone.srt", srt("a").into()),
        ] {
            fs::write(path(&format!("Film (2010).{name}")), bytes).unwrap();
        }
        home.look().await;
        let title: String = sqlx::query_scalar("SELECT id FROM titles")
            .fetch_one(&home.server.app.db)
            .await
            .unwrap();
        let started = home.play(&title).await;
        // Since the look, someone put something else there.
        fs::remove_file(path("Film (2010).link.srt")).unwrap();
        std::os::unix::fs::symlink(&secret, path("Film (2010).link.srt")).unwrap();
        fs::remove_file(path("Film (2010).gone.srt")).unwrap();
        let mut large = srt("a").into_bytes();
        large.resize(LARGEST as usize + 1, b'\n');
        fs::write(path("Film (2010).grown.srt"), large).unwrap();

        let find = |name: &str| {
            let all = started["subtitles"].as_array().unwrap().iter();
            let mut all = all.filter(|is| is["language"] == name || is["title"] == name);
            let id = all.next().unwrap()["id"].as_str().unwrap();
            address(&started, id)
        };
        for (name, words) in [
            ("pl", polish),
            ("ru", russian),
            ("ja", japanese),
            ("zh", chinese),
            ("zh-TW", taiwan),
            ("fr", french),
            ("cs", polish),
            ("little", russian),
            ("big", russian),
            ("vtt", "Hi <i>you </i>&lt;3"),
            ("other", "Hi <i>you </i>&lt;3"),
        ] {
            let expected = [(1000, 2000, words.to_owned())];
            assert_eq!(home.lines(&find(name)).await, expected, "{name}");
        }
        let layers = ["Sign", "Over it"].map(|words| (1000, 2000, words.to_owned()));
        assert_eq!(home.lines(&find("ass")).await, layers);
        for name in ["list", "empty", "odd", "words", "link", "grown", "gone"] {
            let (status, body) = home.get(&find(name)).await;
            let body = String::from_utf8_lossy(&body).into_owned();
            assert_eq!(
                (status, &*body),
                (404, r#"{"error":"not_found"}"#),
                "{name}"
            );
        }
        // None of that is a reason not to play.
        let film = started["address"].as_str().unwrap();
        assert_eq!(home.get(film).await.0, 200);
        let good = find("pl");
        assert_eq!(home.get(&format!("{good}?from=x")).await.0, 400);
        let other = good.replace(".vtt", ".srt");
        for wrong in [&*other, "/s/rf_v_made-up/subtitles/0.vtt"] {
            assert_eq!(home.get(wrong).await.0, 404, "{wrong}");
        }
        // One of another film, for someone who has only the pass of this one.
        home.server
            .add_title(&home.library, "another", None, b"film")
            .await;
        let move_it = "UPDATE subtitle_files SET file_id = 'another'";
        sqlx::query(move_it)
            .execute(&home.server.app.db)
            .await
            .unwrap();
        assert_eq!(home.get(&good).await.0, 404);
    }

    /// A film with subtitles, and a script in the place of FFmpeg. It writes its ID in `ids`, says one line, and then
    /// does what is in the file `then`.
    struct Slow {
        home: Home,
        programs: TempDir,
        started: Value,
        address: String,
    }

    type Answer = BodyDataStream;

    /// More than any film has.
    const MANY_LINES: &str = "exec awk 'BEGIN { for (;;) printf \"Dialogue: 0,0:00:03.00,0:00:04.00,D,,0,0,0,,%d\\n\", n++ }'";

    impl Slow {
        async fn new() -> Self {
            let mut server = TestServer::new().await;
            let programs = tempfile::tempdir().unwrap();
            let script = "echo $$ >> \"$home/ids\"\n\
                echo 'Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,one'\n. \"$home/then\"";
            server.use_script(programs.path(), "ffmpeg", script).await;
            let home = Home::new(server).await;
            let mut film = Film::default();
            film.tracks.subtitles = [("subrip", 2), ("hdmv_pgs_subtitle", 3)]
                .map(|(codec, index)| Subtitles {
                    index,
                    codec: codec.into(),
                    ..Subtitles::default()
                })
                .into();
            let add = home
                .server
                .add_film(&home.library, "film", None, b"film", film);
            add.await;
            let started = home.play("film").await;
            let slow = Self {
                address: address(&started, "2"),
                home,
                programs,
                started,
            };
            slow.then("exec sleep 1000");
            slow
        }

        fn then(&self, script: &str) {
            fs::write(self.programs.path().join("then"), script).unwrap();
        }

        /// Has read the first line.
        async fn read(&self) -> Answer {
            let answer = ask(&self.home.server, &self.address).await;
            assert_eq!(answer.status(), 200);
            assert_eq!(answer.headers()["content-type"], "text/vtt; charset=utf-8");
            let mut pieces = answer.into_body().into_data_stream();
            let mut read = String::new();
            while !read.contains("one\n\n") {
                let piece = pieces.try_next().await.unwrap().unwrap();
                read += str::from_utf8(&piece).unwrap();
            }
            pieces
        }

        /// How many FFmpegs were started, and that the last one runs or is gone.
        async fn last(&self, runs: bool) -> usize {
            let ids = fs::read_to_string(self.programs.path().join("ids")).unwrap();
            let last = format!("/proc/{}", ids.lines().last().unwrap());
            until(async || Path::new(&last).exists() == runs).await;
            ids.lines().count()
        }
    }

    /// Whether it came to its end, and what was in it without the signs of life: a slow machine gets more of those.
    async fn rest(mut answer: Answer) -> (bool, String) {
        let read = async {
            let mut read = String::new();
            loop {
                match answer.try_next().await {
                    Ok(Some(piece)) if piece == "\n" => {}
                    Ok(Some(piece)) => read += str::from_utf8(&piece).unwrap(),
                    Ok(None) => return (true, read),
                    Err(_) => return (false, read),
                }
            }
        };
        let read = timeout(Duration::from_secs(60), read).await;
        read.expect("far longer than it ever takes")
    }

    #[tokio::test]
    async fn ffmpeg_ends_with_the_answer_the_pass_and_a_newer_request() {
        let slow = Slow::new().await;
        // Pictures can't be sent.
        assert_eq!(slow.started["subtitles"].as_array().unwrap().len(), 1);
        assert_eq!(slow.started["has_picture_subtitles"], true);
        let pictures = address(&slow.started, "3");
        assert_eq!(slow.home.get(&pictures).await.0, 404);

        // Nobody reads it any more.
        let answer = slow.read().await;
        assert_eq!(slow.last(true).await, 1);
        drop(answer);
        slow.last(false).await;

        // Someone jumps, and the player still has the first answer open.
        let first = slow.read().await;
        let ids = fs::read_to_string(slow.programs.path().join("ids")).unwrap();
        let second = slow.read().await;
        let before = format!("/proc/{}", ids.lines().last().unwrap());
        until(async || !Path::new(&before).exists()).await;
        assert!(!rest(first).await.0, "it is not whole");
        assert_eq!(slow.last(true).await, 3);

        // The film says nothing for minutes, and in that time the person stops it.
        let id = slow.started["id"].as_str().unwrap();
        let stop = format!("DELETE /v1/me/playback/{id}");
        let stopped = slow.home.server.ask(&slow.home.admin, &stop, Value::Null);
        assert_eq!(stopped.await.status, 204);
        assert_eq!(rest(second).await, (false, String::new()));
        slow.last(false).await;
        assert_eq!(slow.home.get(&slow.address).await.0, 404);
        assert!(slow.home.server.app.subtitles.of_passes().is_empty());
    }

    /// It never waits for a line, so only the lines themselves can end it.
    #[tokio::test]
    async fn lines_stop_when_the_film_is_stopped() {
        let slow = Slow::new().await;
        slow.then(MANY_LINES);
        let answer = slow.read().await;
        let id = slow.started["id"].as_str().unwrap();
        let stop = format!("DELETE /v1/me/playback/{id}");
        let stopped = slow.home.server.ask(&slow.home.admin, &stop, Value::Null);
        assert_eq!(stopped.await.status, 204);
        slow.home.server.app.clock.move_on(Duration::from_secs(5));
        assert_eq!(rest(answer).await, (false, String::new()));
        slow.last(false).await;
    }

    #[tokio::test]
    async fn ffmpeg_ends_with_the_pass_also_when_nobody_reads_what_it_says() {
        let slow = Slow::new().await;
        slow.then(MANY_LINES);
        let _unread = slow.read().await;
        slow.last(true).await;
        let id = slow.started["id"].as_str().unwrap();
        let stop = format!("DELETE /v1/me/playback/{id}");
        let stopped = slow.home.server.ask(&slow.home.admin, &stop, Value::Null);
        assert_eq!(stopped.await.status, 204);
        slow.last(false).await;
        let places = &slow.home.server.app.subtitles.places;
        until(async || places.available_permits() == AT_ONCE).await;
    }

    /// A film without a line for hours, which is paused with its page still open.
    #[tokio::test]
    async fn a_sign_of_life_is_no_use_of_the_pass() {
        let slow = Slow::new().await;
        let mut answer = slow.read().await;
        let hour = Duration::from_secs(60 * 60);
        slow.home.server.app.clock.move_on(hour);
        assert_eq!(answer.try_next().await.unwrap().unwrap(), "\n");
        slow.home.server.app.clock.move_on(hour);
        assert_eq!(rest(answer).await, (false, String::new()));
        slow.last(false).await;
    }

    #[tokio::test]
    async fn ffmpeg_ends_when_it_takes_far_longer_than_the_film() {
        let slow = Slow::new().await;
        let mut answer = slow.read().await;
        let wait = async |time| {
            tokio::time::pause();
            tokio::time::advance(time).await;
            tokio::time::resume();
        };
        let film = Duration::from_millis(Film::default().duration_ms.unwrap() as u64);
        wait(film).await;
        for _ in 0..2 {
            assert_eq!(answer.try_next().await.unwrap().unwrap(), "\n");
        }
        slow.last(true).await;
        wait(MORE_TIME).await;
        assert_eq!(rest(answer).await, (false, String::new()));
        slow.last(false).await;
    }

    #[tokio::test]
    async fn an_answer_is_whole_only_when_ffmpeg_ends_well_and_has_its_limits() {
        let slow = Slow::new().await;
        let line = |words: &str| {
            format!("echo 'Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,{words}'\n")
        };
        // With signs of life in between.
        slow.then(&format!("sleep 0.3\n{}", line("two")));
        let two = "00:00:03.000 --> 00:00:04.000\ntwo\n\n";
        assert_eq!(rest(slow.read().await).await, (true, two.to_owned()));
        slow.then(&(line("two") + "exit 1"));
        assert_eq!(rest(slow.read().await).await, (false, two.to_owned()));

        // One line without an end, and too many lines.
        let long = "head -c 100000 /dev/zero | tr '\\0' x; echo\n";
        slow.then(
            &(format!("printf 'Dialogue: 0,0:00:03.00,0:00:04.00,D,,0,0,0,,'; {long}")
                + &line("two")),
        );
        assert_eq!(rest(slow.read().await).await, (true, two.to_owned()));
        slow.then(MANY_LINES);
        let (is_whole, read) = rest(slow.read().await).await;
        assert!(is_whole && (MOST_SENT - 200..MOST_SENT).contains(&read.len()));
        slow.last(false).await;

        // All places are taken.
        let places = slow.home.server.app.subtitles.places.clone();
        let taken = places.acquire_many(AT_ONCE as u32).await.unwrap();
        assert_eq!(slow.home.get(&slow.address).await.0, 503);
        assert!(slow.home.server.app.subtitles.of_passes().is_empty());
        drop(taken);
        slow.then("");
        assert_eq!(slow.home.get(&slow.address).await.0, 200);
        assert_eq!(places.available_permits(), AT_ONCE);
    }
}
