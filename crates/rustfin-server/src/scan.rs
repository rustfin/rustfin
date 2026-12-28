//! Looking through the libraries for films and episodes: what is new, changed, moved and gone.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    future::Future,
    io::{self, ErrorKind},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use data_encoding::HEXLOWER;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection, types};
use time::OffsetDateTime;
use tokio::{
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout, timeout_at},
};
use utoipa::ToSchema;

use crate::{
    api::App,
    clock::{DAY, SECOND},
    db,
    episodes::{self, Episode, Place},
    group_series, jobs,
    libraries::Kind,
    names::{self, Beside, Name},
    pictures,
    probe::{self, Broken, Inside, look_into},
    progress, subtitles,
    titles::{self, fold, sort_name},
    tmdb,
};

/// The job, for `jobs::want`.
pub const JOB: &str = "look through the libraries";

/// How long a film or an episode is kept whose files are gone, with what is known about it.
const KEPT_FOR: i64 = 90 * DAY;
/// How many files are looked into at once.
const AT_ONCE: usize = 4;
/// What was found is saved, and shown, when it is this old.
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// A disk that takes longer isn't there. One that sleeps needs some seconds to wake up.
pub const LONGEST_READ: Duration = Duration::from_secs(60);
/// The same for all names in one folder.
const LONGEST_LIST: Duration = Duration::from_secs(5 * 60);
/// A file that was written to in this time may be on its way here still.
const RECENT: i64 = 60 * SECOND;
const AGAIN_AFTER: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 60_000 });
/// How much of each end of a file its fingerprint is made from.
const END: u64 = 64 * 1024;

/// What the file of a film or an episode is called. The formats inside are in `FORMATS` in `ffmpeg.rs`.
const ENDINGS: [&str; 28] = [
    "3g2", "3gp", "asf", "avi", "divx", "dv", "f4v", "flv", "m2ts", "m4v", "mk3d", "mkv", "mov",
    "mp4", "mpeg", "mpg", "mts", "mxf", "ogm", "ogv", "rm", "rmvb", "ts", "vob", "webm", "wmv",
    "wtv", "xvid",
];
/// Folders that hold no films or episodes, in lower case. The last two are copies of discs: a film there is in many pieces,
/// which play in an order that only a disc player knows.
const SKIPPED: [&str; 7] = [
    "@eadir",
    "#recycle",
    "$recycle.bin",
    "lost+found",
    "system volume information",
    "bdmv",
    "video_ts",
];

/// How far a look is.
#[derive(Clone, Copy, Debug, Default, Serialize, ToSchema)]
#[schema(as = LibraryLook)]
pub struct Look {
    /// How many files of films and episodes were found so far.
    pub found: u64,
    /// How many of those are done.
    pub done: u64,
}

/// The looks that go on right now, by the ID of the library.
pub type Looking = Arc<Mutex<HashMap<String, Look>>>;

/// Goes from the list when it is dropped, also after an error.
struct Progress {
    looking: Looking,
    library: String,
}

impl Progress {
    fn start(app: &App, library: &str) -> Self {
        let progress = Self {
            looking: app.looking.clone(),
            library: library.to_owned(),
        };
        progress.change(|look| *look = Look::default());
        progress
    }

    fn change(&self, change: impl FnOnce(&mut Look)) {
        let mut looking = self.looking.lock().expect("no panic while locked");
        change(looking.entry(self.library.clone()).or_default());
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Ok(mut looking) = self.looking.lock() {
            looking.remove(&self.library);
        }
    }
}

/// One library after another. The job.
pub async fn look_through_all(app: App) -> Result<()> {
    let libraries: Vec<String> = sqlx::query_scalar("SELECT id FROM libraries ORDER BY rowid")
        .fetch_all(&app.db)
        .await?;
    let mut all = Ok(());
    let mut is_unsettled = false;
    for library in libraries {
        let looked = look(&app, &library).await;
        app.live.libraries_changed();
        is_unsettled |= *looked.as_ref().unwrap_or(&false);
        // What is wrong with one is no reason to leave out the others.
        all = all.and(looked.map(drop));
    }
    if is_unsettled {
        tokio::spawn(async move {
            sleep(AGAIN_AFTER).await;
            match jobs::want(&app.db, JOB).await {
                Ok(()) => app.jobs.start_wanted(JOB),
                Err(error) => tracing::error!(%error, "can't ask for another look"),
            }
        });
    }
    all
}

/// A file as the database has it.
#[derive(FromRow)]
struct Known {
    id: String,
    folder: String,
    path: String,
    size: i64,
    modified_at: i64,
    fingerprint: Option<String>,
    broken: Option<Broken>,
    /// By this FFmpeg, or by any that could read it.
    is_looked_into: bool,
    is_missing: bool,
    /// What its name said until now.
    #[sqlx(flatten)]
    name: Name,
    key: String,
    #[sqlx(flatten)]
    of: InSeries,
}

/// What the name of an episode's file says beside its series. All none: it is a film's. Then `Name` is the film's too, and
/// not the one of the series.
#[derive(Clone, Default, FromRow, PartialEq)]
pub struct InSeries {
    /// The same for all files of the series.
    pub series_key: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub last_episode: Option<u32>,
    pub episode_name: Option<String>,
}

/// The file of a film or an episode as it is in the folder.
#[derive(Clone)]
struct Found {
    folder: String,
    path: String,
    size: i64,
    modified_at: i64,
    name: Name,
    key: String,
    of: InSeries,
}

/// Libraries in which `group` has nothing to do until a file changes. Not in the database, so that it is called once
/// after each start: a stop can have cut off a look, and a new version can have another rule.
pub static GROUPED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Looks through one library, and saves what is new, changed and gone. Only `look_through_all` calls it, so
/// there are never two at once. Returns whether some file may still change, so that another look is needed soon.
async fn look(app: &App, library: &str) -> Result<bool> {
    let Some(kind) = kind_of(&mut *app.db.acquire().await?, library).await? else {
        // An admin has removed it since.
        return Ok(false);
    };
    let progress = Progress::start(app, library);
    app.live.libraries_changed();
    let folders: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM library_folders WHERE library_id = ? AND confirmed ORDER BY path",
    )
    .bind(library)
    .fetch_all(&app.db)
    .await?;
    let mut walks = Vec::new();
    for folder in folders {
        let walk = walk(app, &progress, &folder).await;
        walks.push((folder, walk));
    }
    let known: Vec<Known> = sqlx::query_as(
        "SELECT f.id, f.folder, f.path, f.size, f.modified_at, f.fingerprint,
             f.broken, f.tracks IS NOT NULL OR ifnull(f.broken_by = ?, 0) AS is_looked_into,
             f.missing_since IS NOT NULL AS is_missing, f.name, f.year, f.part, f.tmdb_id, f.key,
             f.series_key, f.season, f.episode, f.last_episode, f.episode_name
         FROM files f WHERE f.library_id = ?",
    )
    .bind(app.ffmpeg.id())
    .bind(library)
    .fetch_all(&app.db)
    .await?;
    let has_ffmpeg = app.ffmpeg.is_found();
    let (plan, known) =
        spawn_blocking(move || (Plan::new(kind, walks, &known, has_ffmpeg), known)).await?;
    let grouped = || GROUPED.lock().expect("no panic while locked");
    let is_grouped = grouped().iter().any(|is| is == library);
    // Until the end, because an error can come first.
    grouped().retain(|is| is != library);
    let mut has_news = save_plan(app, library, &plan, is_grouped).await?;
    progress.change(|look| {
        look.done = plan.settled as u64;
        look.found = look.done + plan.new.len() as u64;
    });
    app.live.libraries_changed();

    let is_unsettled = look_into_new(app, library, &progress, &plan, &known, &mut has_news).await?;
    finish(app, library, &plan, has_news).await?;
    grouped().push(library.to_owned());
    Ok(is_unsettled)
}

/// None: there is no such library.
pub async fn kind_of(db: &mut SqliteConnection, library: &str) -> sqlx::Result<Option<Kind>> {
    let kind = sqlx::query_scalar("SELECT kind FROM libraries WHERE id = ?");
    kind.bind(library).fetch_optional(db).await
}

/// What has to be done about a library, from what is in its folders and what is known.
struct Plan {
    folders: Vec<Folder>,
    /// Files that are as they were but for this: they were missing, or in another folder of the library.
    back: Vec<(String, String)>,
    /// Files that are as they were, and whose names say something else now. That changes with what is beside them,
    /// and with a new version of the server.
    renamed: Vec<(String, Found)>,
    /// Files to look into, and the ID of each that is known.
    new: Vec<(Found, Option<usize>)>,
    /// Files that aren't where they were: the path of each, by its ID. Some have moved.
    gone: Gone,
    settled: usize,
    /// The ID and the path of each known file that is where it was, as it was or not.
    here: Vec<(String, String)>,
    /// What is beside each video, by its path.
    beside: HashMap<String, Vec<SubtitleFile>>,
    /// Folders that couldn't be read. What was in there can still be.
    unread: Vec<String>,
}

/// A file with subtitles beside a film.
#[derive(Clone, FromRow, PartialEq)]
struct SubtitleFile {
    path: String,
    size: i64,
    modified_at: i64,
    #[sqlx(flatten)]
    says: Beside,
}

type Gone = HashMap<String, String>;

struct Folder {
    path: String,
    state: State,
    /// Which one it was, to see whether it still is.
    which: Option<(u64, u64)>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    There,
    /// No video is in it. If there was one before, that is most often a disk that isn't there.
    Empty,
    Away,
}

impl Plan {
    fn new(
        kind: Kind,
        walks: Vec<(String, Option<Walk>)>,
        known: &[Known],
        has_ffmpeg: bool,
    ) -> Self {
        let this_year = OffsetDateTime::now_utc().year();
        let by_path: HashMap<&str, usize> = known
            .iter()
            .enumerate()
            .map(|(at, known)| (&*known.path, at))
            .collect();
        let mut plan = Self {
            folders: Vec::new(),
            back: Vec::new(),
            renamed: Vec::new(),
            new: Vec::new(),
            gone: Gone::new(),
            settled: 0,
            here: Vec::new(),
            beside: HashMap::new(),
            unread: Vec::new(),
        };
        let mut seen = HashSet::new();
        for (folder, walk) in walks {
            let state = match &walk {
                None => State::Away,
                Some(walk) if walk.files.is_empty() => State::Empty,
                Some(_) => State::There,
            };
            plan.folders.push(Folder {
                path: folder.clone(),
                state,
                which: walk.as_ref().and_then(|walk| walk.which),
            });
            let Some(walk) = walk else { continue };
            plan.unread.extend(walk.unread);
            fn below<'a>(files: &'a [OnDisk], folder: &str) -> Vec<&'a Path> {
                let below = |file: &'a OnDisk| file.path[folder.len()..].trim_start_matches('/');
                files.iter().map(below).map(Path::new).collect()
            }
            let paths = below(&walk.files, &folder);
            let subtitles = below(&walk.subtitles, &folder);
            let (names, beside) = match kind {
                Kind::Films => read_films(paths, &subtitles, this_year),
                Kind::Series => read_episodes(paths, &subtitles, &folder, this_year),
            };
            for (file, (belongs, says)) in walk.subtitles.iter().zip(beside) {
                for at in belongs {
                    let video = plan.beside.entry(walk.files[at].path.clone());
                    video.or_default().push(SubtitleFile {
                        path: file.path.clone(),
                        size: file.size,
                        modified_at: file.modified_at,
                        says: says.clone(),
                    });
                }
            }
            for (file, name) in walk.files.into_iter().zip(names) {
                let Some(name) = name else { continue };
                let (name, key, of) = match name {
                    Says::Film(name) => {
                        let key = key(&name, &file.path);
                        (name, key, InSeries::default())
                    }
                    Says::Episode(episode) => {
                        let key = episode.key(&file.path);
                        let (series, of) = in_series(episode);
                        (series, key, of)
                    }
                };
                let found = Found {
                    folder: folder.clone(),
                    key,
                    path: file.path,
                    size: file.size,
                    modified_at: file.modified_at,
                    name,
                    of,
                };
                let at = by_path.get(&*found.path).copied();
                let id = at.map(|at| known[at].id.clone());
                plan.here.extend(id.map(|id| (id, found.path.clone())));
                let is_same = |at: &usize| {
                    let known = &known[*at];
                    seen.insert(*at);
                    // None: it couldn't be read, and maybe it can now. Or an update of the server has all of them
                    // looked into again, but what is known stays until there is FFmpeg to look with.
                    let has_fingerprint = known.fingerprint.is_some();
                    let is_done = if has_ffmpeg {
                        has_fingerprint && known.is_looked_into
                    } else {
                        has_fingerprint || known.is_looked_into
                    };
                    (known.size, known.modified_at) == (found.size, found.modified_at) && is_done
                };
                let Some(at) = at.filter(is_same) else {
                    plan.new.push((found, at));
                    continue;
                };
                let known = &known[at];
                plan.settled += 1;
                if known.is_missing || known.folder != found.folder {
                    plan.back.push((known.id.clone(), found.folder.clone()));
                }
                if (&known.name, &known.key, &known.of) != (&found.name, &found.key, &found.of) {
                    plan.renamed.push((known.id.clone(), found));
                }
            }
        }
        let is_there = |folder: &str| {
            let folder = plan.folders.iter().find(|is| is.path == folder);
            folder.is_some_and(|folder| folder.state == State::There)
        };
        let gone = known.iter().enumerate().filter(|(at, known)| {
            !seen.contains(at)
                && !known.is_missing
                && is_there(&known.folder)
                && !plan.is_unread(&known.path)
        });
        plan.gone = gone
            .map(|(_, known)| (known.id.clone(), known.path.clone()))
            .collect();
        plan
    }

    fn is_unread(&self, path: &str) -> bool {
        self.unread
            .iter()
            .any(|part| Path::new(path).starts_with(part))
    }
}

/// What the name of a video says.
enum Says {
    Film(Name),
    Episode(Episode),
}

/// For each video what its name says, and for each file with subtitles the videos it belongs to.
type Read = (Vec<Option<Says>>, Vec<(Vec<usize>, Beside)>);

fn read_films(paths: Vec<&Path>, subtitles: &[&Path], this_year: i32) -> Read {
    let names = names::read(&paths, this_year);
    let videos: Vec<_> = paths.into_iter().zip(names).collect();
    let beside = names::subtitles(subtitles, &videos, this_year);
    let names = videos.into_iter().map(|(_, name)| name.map(Says::Film));
    (names.collect(), beside)
}

fn read_episodes(paths: Vec<&Path>, subtitles: &[&Path], folder: &str, this_year: i32) -> Read {
    let root = Path::new(folder).file_name().unwrap_or_default();
    let episodes = episodes::read(&paths, &root.to_string_lossy(), this_year);
    let videos: Vec<_> = paths.into_iter().zip(episodes).collect();
    let beside = episodes::subtitles(subtitles, &videos);
    let episodes = videos.into_iter().map(|(_, is)| is.map(Says::Episode));
    (episodes.collect(), beside)
}

fn in_series(episode: Episode) -> (Name, InSeries) {
    let Episode {
        series,
        place,
        name,
    } = episode;
    let number = |of: fn(&Place) -> u32| place.as_ref().map(of);
    let of = InSeries {
        series_key: Some(series_key(&series)),
        season: number(|place| place.season),
        episode: number(|place| place.first),
        last_episode: number(|place| place.last),
        episode_name: Some(name),
    };
    (series, of)
}

/// What the files of one series have in common, whatever folder they are in.
fn series_key(name: &Name) -> String {
    let folded = fold(&name.name);
    let text = if folded.is_empty() {
        &name.name
    } else {
        &folded
    };
    let year = name.year.map(|year| year.to_string()).unwrap_or_default();
    let id = name.tmdb_id.map(|id| id.to_string()).unwrap_or_default();
    format!("{text}|{year}|{id}")
}

/// What groups files into one film. Without a year two films can have the same name, so only the files in one
/// folder are the same one.
fn key(name: &Name, path: &str) -> String {
    let folded = fold(&name.name);
    let text = if folded.is_empty() {
        &name.name
    } else {
        &folded
    };
    let year = name.year.map(|year| year.to_string()).unwrap_or_default();
    let part = name.part.map(|part| part.to_string()).unwrap_or_default();
    let folder = Path::new(path).parent().filter(|_| name.year.is_none());
    let folder = folder.unwrap_or(Path::new("")).display();
    format!("{text}|{year}|{part}|{folder}")
}

/// What is in a folder of a library.
#[derive(Default)]
struct Walk {
    which: Option<(u64, u64)>,
    files: Vec<OnDisk>,
    subtitles: Vec<OnDisk>,
    /// Folders in it that couldn't be read, or not to the end.
    unread: Vec<String>,
    /// How many names, links and copies of discs were left out.
    odd: usize,
    links: usize,
    discs: usize,
    /// More folders to read.
    folders: Vec<PathBuf>,
}

struct OnDisk {
    path: String,
    size: i64,
    modified_at: i64,
}

/// Finds every video in a folder. None: the folder isn't there, or it went away meanwhile.
async fn walk(app: &App, progress: &Progress, folder: &str) -> Option<Walk> {
    let own = Arc::new(app.restores.settings.folders.own());
    let before = which(folder).await?;
    let mut all = Walk {
        which: Some(before),
        folders: vec![folder.into()],
        ..Walk::default()
    };
    while let Some(next) = all.folders.pop() {
        let (path, own) = (next.clone(), own.clone());
        let read = || spawn_blocking(move || read_folder(&path, &own));
        // Without an answer the disk is stuck, and the rest of it would be too.
        let read = ask_disk(folder, LONGEST_LIST, read).await?.ok()?;
        if !read.files.is_empty() {
            progress.change(|look| look.found += read.files.len() as u64);
            app.live.libraries_changed();
        }
        all.files.extend(read.files);
        all.subtitles.extend(read.subtitles);
        all.unread.extend(read.unread);
        all.folders.extend(read.folders);
        all.odd += read.odd;
        all.links += read.links;
        all.discs += read.discs;
    }
    // A disk that goes away often leaves an empty folder, and then everything in it only seems to be gone.
    if which(folder).await? != before || all.unread.iter().any(|unread| unread == folder) {
        return None;
    }
    if all.odd + all.links + all.discs > 0 {
        let Walk {
            odd, links, discs, ..
        } = all;
        tracing::info!(
            odd,
            links,
            discs,
            "left out in a library: names that aren't UTF-8, links, and copies of discs"
        );
    }
    Some(all)
}

/// Which folder is at this path right now. None: none that can be a library's.
async fn which(folder: &str) -> Option<(u64, u64)> {
    let path = PathBuf::from(folder);
    let look = || {
        spawn_blocking(move || {
            // A library has the folder itself, and not one that a link leads to by now.
            let is_itself = path.canonicalize()? == path;
            let data = path.symlink_metadata()?;
            io::Result::Ok((is_itself && data.is_dir()).then(|| (data.dev(), data.ino())))
        })
    };
    ask_disk(folder, LONGEST_READ, look).await?.ok()?.ok()?
}

/// The videos, the subtitles and the folders in one folder. It follows no link: what is inside the library is found
/// without.
fn read_folder(folder: &Path, own: &[PathBuf]) -> Walk {
    let mut found = Walk::default();
    if own.iter().any(|own| folder.starts_with(own)) {
        return found;
    }
    let read = (|| {
        // It waited for its turn, and a link can be at its path by now, or on the way there. So what counts is
        // where the folder is that was opened, and that one is read, whatever is at the path.
        let mut options = OpenOptions::new();
        let open = options
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(folder)?;
        let open_path = titles::open_as_path(&open);
        if fs::read_link(&open_path)? != folder {
            return Err(io::Error::other("a link leads to another folder"));
        }
        for entry in fs::read_dir(open_path)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let shown = name.to_string_lossy();
            if shown.starts_with('.') {
                continue;
            }
            if kind.is_symlink() {
                found.links += 1;
                continue;
            }
            if kind.is_dir() {
                let lower = shown.to_lowercase();
                if !SKIPPED.contains(&&*lower) {
                    found.folders.push(folder.join(&name));
                } else if ["bdmv", "video_ts"].contains(&&*lower) {
                    found.discs += 1;
                }
                continue;
            }
            let ending = Path::new(&name).extension().unwrap_or_default();
            let ending = ending.to_string_lossy().to_lowercase();
            let is_text = subtitles::ENDINGS.contains(&&*ending);
            if !ENDINGS.contains(&&*ending) && !is_text {
                continue;
            }
            // Not a pipe or a device.
            if !kind.is_file() {
                continue;
            }
            let Some(path) = folder.join(&name).to_str().map(str::to_owned) else {
                found.odd += 1;
                continue;
            };
            let (size, modified_at) = facts(&entry.metadata()?);
            let file = OnDisk {
                path,
                size,
                modified_at,
            };
            if !is_text {
                found.files.push(file);
            } else if (1..=subtitles::LARGEST as i64).contains(&size) {
                found.subtitles.push(file);
            }
        }
        io::Result::Ok(())
    })();
    if read.is_err() {
        found.unread.extend(folder.to_str().map(str::to_owned));
    }
    found
}

/// Its size, and when it was last written to.
fn facts(data: &fs::Metadata) -> (i64, i64) {
    let modified = data.mtime().saturating_mul(SECOND) + data.mtime_nsec() / 1_000_000;
    (i64::try_from(data.len()).unwrap_or(i64::MAX), modified)
}

/// Folders on a disk that hasn't answered in time, and still hasn't.
static STUCK: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Starts something that a disk does, and waits for it. None: it takes too long. That goes on, because nothing can
/// end it, and until it does nothing more is even started for that folder: the threads for it would run out.
pub async fn ask_disk<T, F>(folder: &str, longest: Duration, start: impl FnOnce() -> F) -> Option<T>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let stuck = || STUCK.lock().expect("no panic while locked");
    if stuck().iter().any(|stuck| stuck == folder) {
        return None;
    }
    let mut work = tokio::spawn(start());
    if let Ok(done) = timeout(longest, &mut work).await {
        return done.ok();
    }
    tracing::warn!("the disk with a folder of a library doesn't answer");
    let folder = folder.to_owned();
    stuck().push(folder.clone());
    tokio::spawn(async move {
        let _ = work.await;
        let mut stuck = STUCK.lock().expect("no panic while locked");
        if let Some(at) = stuck.iter().position(|stuck| *stuck == folder) {
            stuck.swap_remove(at);
        }
    });
    None
}

/// Saves what is known without looking into any file. Returns whether films changed.
async fn save_plan(app: &App, library: &str, plan: &Plan, is_grouped: bool) -> Result<bool> {
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    let mut has_changed = !plan.back.is_empty();
    for Folder { path, state, .. } in &plan.folders {
        has_changed |= set_state(&mut db, library, path, *state, now).await?;
    }
    for (file, folder) in &plan.back {
        sqlx::query("UPDATE files SET missing_since = NULL, folder = ? WHERE id = ?")
            .bind(folder)
            .bind(file)
            .execute(&mut *db)
            .await?;
    }
    for (file, found) in &plan.renamed {
        name_file(&mut db, file, found).await?;
    }
    has_changed |= save_beside(&mut db, plan, &plan.here).await?;
    // What is gone waits for `finish`.
    let is_as_before = is_grouped && plan.back.is_empty() && plan.renamed.is_empty();
    let has_news = !is_as_before && group(&mut db, library, &plan.gone, now).await?;
    db.commit().await?;
    if has_news {
        app.jobs.start_wanted(tmdb::JOB);
    }
    if has_changed || has_news {
        app.live.titles_changed();
        app.self_check.look(app).await;
    }
    Ok(has_news)
}

/// Saves which subtitles are beside these files, each with its ID and its path. Returns whether that changed.
async fn save_beside(
    db: &mut SqliteConnection,
    plan: &Plan,
    files: &[(String, String)],
) -> sqlx::Result<bool> {
    #[derive(FromRow)]
    struct Saved {
        id: String,
        file_id: String,
        #[sqlx(flatten)]
        file: SubtitleFile,
    }
    let ids: Vec<&String> = files.iter().map(|(id, _)| id).collect();
    let all: Vec<Saved> = sqlx::query_as(
        "SELECT id, file_id, path, size, modified_at, language, title, is_forced, is_for_deaf
         FROM subtitle_files WHERE file_id IN (SELECT value FROM json_each(?))",
    )
    .bind(types::Json(ids))
    .fetch_all(&mut *db)
    .await?;
    let mut saved: HashMap<&str, Vec<&Saved>> = HashMap::new();
    for one in &all {
        saved.entry(&one.file_id).or_default().push(one);
    }
    let mut has_changed = false;
    for (id, path) in files {
        let there = plan.beside.get(path).map_or(&[][..], Vec::as_slice);
        let before = saved.remove(&**id).unwrap_or_default();
        for file in there {
            if before.iter().any(|before| before.file == *file) {
                continue;
            }
            has_changed = true;
            // It keeps its ID when only what is in it is new, for whoever is watching. An admin can have removed the
            // library since, and the video with it.
            sqlx::query(
                "INSERT INTO subtitle_files
                     (id, file_id, path, size, modified_at, language, title, is_forced, is_for_deaf)
                 SELECT ?1, id, ?3, ?4, ?5, ?6, ?7, ?8, ?9 FROM files WHERE id = ?2
                 ON CONFLICT (file_id, path) DO UPDATE SET size = excluded.size,
                     modified_at = excluded.modified_at, language = excluded.language, title = excluded.title,
                     is_forced = excluded.is_forced, is_for_deaf = excluded.is_for_deaf",
            )
            .bind(db::random_id())
            .bind(id)
            .bind(&file.path)
            .bind(file.size)
            .bind(file.modified_at)
            .bind(&file.says.language)
            .bind(&file.says.title)
            .bind(file.says.is_forced)
            .bind(file.says.is_for_deaf)
            .execute(&mut *db)
            .await?;
        }
        let is_gone = |before: &&Saved| {
            let path = &before.file.path;
            !there.iter().any(|file| file.path == *path) && !plan.is_unread(path)
        };
        for gone in before.into_iter().filter(is_gone) {
            has_changed = true;
            let forget = sqlx::query("DELETE FROM subtitle_files WHERE id = ?").bind(&gone.id);
            forget.execute(&mut *db).await?;
        }
    }
    Ok(has_changed)
}

/// Returns whether the folder came or went.
async fn set_state(
    db: &mut SqliteConnection,
    library: &str,
    folder: &str,
    state: State,
    now: i64,
) -> sqlx::Result<bool> {
    // An admin can have said meanwhile that it is empty.
    let set = sqlx::query(
        "WITH now AS (SELECT ?3 OR ?4 AND EXISTS (SELECT 1 FROM files
             WHERE library_id = ?1 AND folder = ?2 AND missing_since IS NULL) AS is_offline)
         UPDATE library_folders SET offline_since = iif(now.is_offline, ?5, NULL) FROM now
         WHERE library_id = ?1 AND path = ?2 AND now.is_offline = (offline_since IS NULL)",
    );
    let set = set
        .bind(library)
        .bind(folder)
        .bind(state == State::Away)
        .bind(state == State::Empty)
        .bind(now)
        .execute(db)
        .await?;
    Ok(set.rows_affected() > 0)
}

/// What came of looking into a file.
struct Seen {
    /// Its place in `Plan::new`.
    at: usize,
    size: i64,
    modified_at: i64,
    fingerprint: Option<String>,
    inside: What,
}

enum What {
    /// There is no FFmpeg to look with.
    NotKnown,
    /// It is this known file, which was somewhere else. What is in it is known.
    Moved(String),
    Read(Result<Inside, Broken>),
}

/// Files that are gone or missing by their fingerprint: one of these somewhere else has moved.
type Moving = Arc<Mutex<HashMap<String, Vec<String>>>>;

/// Looks into the files that are new or changed, and saves them as it goes. Returns whether one may still
/// change.
async fn look_into_new(
    app: &App,
    library: &str,
    progress: &Progress,
    plan: &Plan,
    known: &[Known],
    has_news: &mut bool,
) -> Result<bool> {
    let back = plan.back.iter().map(|(id, _)| &**id);
    // One whose place has another file now is that file.
    let new = plan
        .new
        .iter()
        .filter_map(|(_, at)| Some(&*known[(*at)?].id));
    let here: HashSet<&str> = back.chain(new).collect();
    let mut moving = HashMap::<_, Vec<_>>::new();
    for known in known {
        let is_free =
            plan.gone.contains_key(&known.id) || (known.is_missing && !here.contains(&*known.id));
        if let Some(fingerprint) = known.fingerprint.clone().filter(|_| is_free) {
            moving
                .entry(fingerprint)
                .or_default()
                .push(known.id.clone());
        }
    }
    let moving: Moving = Arc::new(Mutex::new(moving));
    let mut waiting = plan.new.iter().enumerate();
    // Beside the saving, so that neither waits for the other.
    let mut looks = JoinSet::new();
    let mut is_unsettled = false;
    let mut unsaved = Vec::new();
    let mut save_at = Instant::now() + SAVE_EVERY;
    loop {
        while looks.len() < AT_ONCE
            && let Some((at, (found, is_known))) = waiting.next()
        {
            let (app, library, found) = (app.clone(), library.to_owned(), found.clone());
            let moving = is_known.is_none().then(|| moving.clone());
            looks.spawn(async move { look_at(&app, &library, at, found, moving).await });
        }
        let next = timeout_at(save_at, looks.join_next()).await;
        let is_over = matches!(next, Ok(None));
        if let Ok(Some(looked)) = next {
            progress.change(|look| look.done += 1);
            match looked? {
                Looked::Seen(seen) => {
                    is_unsettled |= is_recent(app, seen.modified_at);
                    unsaved.push(seen);
                }
                Looked::StillChanging => is_unsettled = true,
                Looked::CantTell => {}
            }
        }
        let is_due = Instant::now() >= save_at;
        if (is_due || is_over) && !unsaved.is_empty() {
            *has_news |= save_seen(app, library, plan, known, unsaved).await?;
            unsaved = Vec::new();
        }
        if is_over {
            return Ok(is_unsettled);
        }
        if is_due {
            app.live.libraries_changed();
            save_at = Instant::now() + SAVE_EVERY;
        }
    }
}

fn is_recent(app: &App, modified_at: i64) -> bool {
    // The clock of a network disk can be a bit ahead.
    (-RECENT..RECENT).contains(&(app.clock.now() - modified_at))
}

enum Looked {
    Seen(Seen),
    /// It is being copied right now, for example. So it isn't known what it will be.
    StillChanging,
    /// It is gone, or its disk is. The next look finds out.
    CantTell,
}

async fn look_at(
    app: &App,
    library: &str,
    at: usize,
    found: Found,
    moving: Option<Moving>,
) -> Looked {
    let broken = |fingerprint, broken| {
        Looked::Seen(Seen {
            at,
            size: found.size,
            modified_at: found.modified_at,
            fingerprint,
            inside: What::Read(Err(broken)),
        })
    };
    let open = {
        let (app, library, path) = (app.clone(), library.to_owned(), found.path.clone());
        || async move { titles::open_path(&app, &library, &path).await }
    };
    let file = match ask_disk(&found.folder, LONGEST_READ, open).await {
        Some(Ok(Ok(file))) => file,
        Some(Ok(Err(error))) if error.kind() == ErrorKind::PermissionDenied => {
            return broken(None, Broken::NoAccess);
        }
        _ => return Looked::CantTell,
    };
    let print = async || {
        let file = file.try_clone().ok()?;
        let read = || spawn_blocking(move || fingerprint(&file));
        ask_disk(&found.folder, LONGEST_READ, read).await?.ok()
    };
    let (before, first) = match print().await {
        Some(Ok(first)) => first,
        // Its disk, or only this file?
        Some(Err(_)) if which(&found.folder).await.is_some() => {
            return broken(None, Broken::Unreadable);
        }
        _ => return Looked::CantTell,
    };
    let mut inside = What::NotKnown;
    let known = moving.and_then(|moving| {
        let mut moving = moving.lock().expect("no panic while locked");
        moving.get_mut(&first).and_then(Vec::pop)
    });
    if let Some(known) = known {
        inside = What::Moved(known);
    } else if let Ok(film) = file.try_clone()
        && let Some(read) = look_into(&app.ffmpeg, film, probe::LONGEST).await
    {
        inside = What::Read(read);
    }
    // Whether that was one and the same file all the time.
    let Some(Ok((after, last))) = print().await else {
        return Looked::CantTell;
    };
    let is_broken = matches!(inside, What::Read(Err(_)));
    if (before, &first) != (after, &last) || (is_broken && is_recent(app, after.1)) {
        return Looked::StillChanging;
    }
    Looked::Seen(Seen {
        at,
        size: after.0,
        modified_at: after.1,
        fingerprint: Some(last),
        inside,
    })
}

/// The size and the time of a file, and what stays the same when it is moved.
fn fingerprint(file: &File) -> io::Result<((i64, i64), String)> {
    let data = file.metadata()?;
    let size = data.len();
    let mut hash = Sha256::new();
    let mut read = vec![0; size.min(END) as usize];
    for from in [0, size - read.len() as u64] {
        file.read_exact_at(&mut read, from)?;
        hash.update(&read);
    }
    let hash = HEXLOWER.encode(&hash.finalize());
    Ok((facts(&data), format!("{size}-{hash}")))
}

/// Returns whether any of it was news.
async fn save_seen(
    app: &App,
    library: &str,
    plan: &Plan,
    known: &[Known],
    seen: Vec<Seen>,
) -> Result<bool> {
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    // An admin can have taken out a folder since, or the whole library.
    let folders: Vec<String> =
        sqlx::query_scalar("SELECT path FROM library_folders WHERE library_id = ? AND confirmed")
            .bind(library)
            .fetch_all(&mut *db)
            .await?;
    let mut has_news = false;
    let mut files = Vec::new();
    for seen in seen {
        let (found, is_known) = &plan.new[seen.at];
        let known = is_known.map(|at| &known[at]);
        if !folders.contains(&found.folder) {
            continue;
        }
        // It couldn't be read before, and still can't.
        let is_as_before = known.is_some_and(|known| {
            let is_same = known.fingerprint == seen.fingerprint && !known.is_missing;
            is_same && matches!(seen.inside, What::Read(Err(why)) if known.broken == Some(why))
        });
        has_news |= !is_as_before;
        let file = match (&seen.inside, known) {
            (What::Moved(id), _) => id.clone(),
            (_, Some(known)) => known.id.clone(),
            (_, None) => {
                let id = db::random_id();
                sqlx::query(
                    "INSERT INTO files (id, library_id, folder, path, size, modified_at, name, key)
                     VALUES (?, ?, '', ?, 0, 0, '', '')",
                )
                .bind(&id)
                .bind(library)
                .bind(&found.path)
                .execute(&mut *db)
                .await?;
                id
            }
        };
        sqlx::query(
            "UPDATE files SET folder = ?, path = ?, size = ?, modified_at = ?, fingerprint = ?,
                 missing_since = NULL WHERE id = ?",
        )
        .bind(&found.folder)
        .bind(&found.path)
        .bind(seen.size)
        .bind(seen.modified_at)
        .bind(&seen.fingerprint)
        .bind(&file)
        .execute(&mut *db)
        .await?;
        if !matches!(seen.inside, What::Moved(_)) {
            let (inside, broken) = match seen.inside {
                What::Read(Ok(inside)) => (Some(inside), None),
                What::Read(Err(broken)) => (None, Some(broken)),
                _ => (None, None),
            };
            let tracks = inside.as_ref().map(|inside| types::Json(&inside.tracks));
            sqlx::query(
                "UPDATE files SET container = ?, duration_ms = ?, tracks = ?, broken = ?, broken_by = ?,
                     keyframes = NULL
                 WHERE id = ?",
            )
            .bind(inside.as_ref().map(|inside| &*inside.container))
            .bind(inside.as_ref().and_then(|inside| inside.duration_ms))
            .bind(tracks)
            .bind(broken)
            // All others can be the machine's fault, which was busy or may not read it.
            .bind(app.ffmpeg.id().filter(|_| broken == Some(Broken::Unreadable)))
            .bind(&file)
            .execute(&mut *db)
            .await?;
        }
        name_file(&mut db, &file, found).await?;
        files.push((file, found.path.clone()));
    }
    let has_changed = save_beside(&mut db, plan, &files).await?;
    has_news |= group(&mut db, library, &plan.gone, now).await?;
    if has_news {
        jobs::want(&mut *db, tmdb::JOB).await?;
    }
    db.commit().await?;
    if has_news {
        app.jobs.start_wanted(tmdb::JOB);
    }
    if has_news || has_changed {
        app.live.titles_changed();
    }
    Ok(has_news)
}

/// Writes down what the name of a file says now. What is known about its title stays only when it still says what it
/// said, or what TMDb calls that film: otherwise it can be another film. For a series `group_series.rs` decides that.
async fn name_file(db: &mut SqliteConnection, file: &str, found: &Found) -> sqlx::Result<()> {
    let of = &found.of;
    sqlx::query(
        "UPDATE files SET series_key = ?, season = ?, episode = ?, last_episode = ?, episode_name = ? WHERE id = ?",
    )
    .bind(&of.series_key)
    .bind(of.season)
    .bind(of.episode)
    .bind(of.last_episode)
    .bind(&of.episode_name)
    .bind(file)
    .execute(&mut *db)
    .await?;
    let Name {
        name,
        year,
        part,
        tmdb_id,
    } = &found.name;
    let names: Vec<(String, Option<i32>, Option<u8>)> = sqlx::query_as(
        "SELECT name, year, part FROM files WHERE id = ?1
         UNION ALL SELECT t.name, t.year, t.part FROM titles t JOIN files f ON f.title_id = t.id
         WHERE f.id = ?1 AND t.match = 'matched'",
    )
    .bind(file)
    .fetch_all(&mut *db)
    .await?;
    let is_same = of.series_key.is_some()
        || names
            .iter()
            .any(|(is, in_year, of)| fold(is) == fold(name) && (in_year, of) == (year, part));
    sqlx::query(
        "UPDATE files SET name = ?, year = ?, part = ?, tmdb_id = ?, key = ?, known_key = iif(?, known_key, NULL)
         WHERE id = ?",
    )
    .bind(name)
    .bind(year)
    .bind(part)
    .bind(tmdb_id)
    .bind(&found.key)
    .bind(is_same)
    .bind(file)
    .execute(db)
    .await
    .map(drop)
}

/// A file, and the title it is of until now.
#[derive(FromRow)]
struct Filed {
    id: String,
    path: String,
    #[sqlx(flatten)]
    name: Name,
    key: String,
    known_key: Option<String>,
    known_id: Option<i64>,
    is_missing: bool,
    #[sqlx(default)]
    is_here: bool,
    /// None: it is new.
    title_id: Option<String>,
    added_at: Option<i64>,
    is_shown: bool,
    is_matched: bool,
    title_tmdb_id: Option<i64>,
    title_part: Option<u8>,
    title_name: Option<String>,
    title_key: Option<String>,
}

impl Filed {
    /// Of several titles the first counts: one that people see, and then the oldest.
    fn order(&self) -> impl Ord {
        let title = (self.added_at, self.title_id.clone());
        (!self.is_here, !self.is_shown, title)
    }

    /// Whether what is known about its title is about this film.
    fn is_known_as(&self, (key, id): &Film) -> bool {
        self.known_key.as_deref() == Some(key) && self.known_id == *id
    }
}

/// What files have in common that are one film: the key, and the ID in their names.
type Film<'a> = (Cow<'a, str>, Option<i64>);

/// Says which files are one title. The one place that does, so call it after any file of the library came, went,
/// returned or got another name, and after what TMDb said about a title is gone. Nothing else puts a file in a title,
/// but for `merge` in `tmdb.rs`. The rule:
///
/// 1. Files with the same key are one film, and an ID in the name of one counts for all. But if their names say two IDs
///    or more, each ID is a film of its own, and so is each file without one: nobody knows which of them it is. Only
///    files that are there count.
/// 2. A film stays in the title that is known by its key and ID, or that TMDb says has this ID. A film with a new
///    name also stays in its title if all its files come from there, their names say what TMDb calls it or what they
///    said before, and the ID is the same.
/// 3. Otherwise nothing is known about it. It takes over the title that its files come from, if no other film is left
///    in there, and else gets a new one. What was known about a title that is taken over goes, the age rating too, and
///    is asked for again. A missing file of it then has no place any more, and is new when it returns.
///
/// Two films are in one title only when TMDb says that both are the same. All others are as a first look at the same
/// files would find them, whatever happened before: the test `films_are_the_same_whatever_happened_before` compares.
///
/// `gone`: files that aren't at these paths any more, but can have moved. Their IDs still count until that is known,
/// but they keep no title from being taken over. Returns whether anything changed, and then asks for what is missing.
///
/// Episodes have a rule of their own, in `group_series.rs`.
// ponytail: it reads all files of the library each time. That takes about a second for 100,000. Read only those with
// the same keys and titles if a look gets slow because of it.
pub async fn group(
    db: &mut SqliteConnection,
    library: &str,
    gone: &Gone,
    now: i64,
) -> sqlx::Result<bool> {
    if kind_of(db, library).await? == Some(Kind::Series) {
        return group_series::group(db, library, gone, now).await;
    }
    let mut files: Vec<Filed> = sqlx::query_as(
        "SELECT f.id, f.path, f.name, f.year, f.part, f.tmdb_id, f.key, f.known_key, f.known_id,
             f.missing_since IS NOT NULL AS is_missing, f.title_id, t.added_at, t.missing_since IS NULL AS is_shown,
             t.match IS 'matched' AS is_matched, t.tmdb_id AS title_tmdb_id, t.part AS title_part,
             t.name AS title_name, t.key AS title_key
         FROM files f LEFT JOIN titles t ON t.id = f.title_id WHERE f.library_id = ? ORDER BY f.path",
    )
    .bind(library)
    .fetch_all(&mut *db)
    .await?;
    let mut ids: HashMap<String, HashSet<i64>> = HashMap::new();
    for file in &mut files {
        file.is_here = !file.is_missing && gone.get(&file.id) != Some(&file.path);
        if let Some(id) = file.name.tmdb_id.filter(|_| !file.is_missing) {
            ids.entry(file.key.clone()).or_default().insert(id);
        }
    }

    let mut films: Vec<(Film, Vec<&Filed>)> = Vec::new();
    let mut places = HashMap::new();
    for file in files.iter().filter(|file| file.is_here) {
        let told = file.name.tmdb_id;
        let ids = ids.get(&file.key);
        let film: Film = if told.is_none() && ids.is_some_and(|ids| ids.len() > 1) {
            (format!("{}|{}", file.key, file.id).into(), None)
        } else {
            let id = ids.and_then(|ids| ids.iter().next().copied());
            ((&*file.key).into(), told.or(id))
        };
        let at = *places.entry(film.clone()).or_insert(films.len());
        if at == films.len() {
            films.push((film, Vec::new()));
        }
        films[at].1.push(file);
    }
    // The first can take over a title, and an ID says for sure which film it is.
    films.sort_by_key(|((_, id), _)| id.is_none());

    let mut titled: Vec<&Filed> = files.iter().filter(|is| is.title_id.is_some()).collect();
    titled.sort_by_cached_key(|file| file.order());
    let (mut by_film, mut by_id) = (HashMap::new(), HashMap::new());
    for file in titled {
        if let Some(key) = &file.known_key {
            let film: Film = ((&**key).into(), file.known_id);
            by_film.entry(film).or_insert(file);
        }
        if file.is_matched {
            let film = (file.title_tmdb_id, file.title_part);
            by_id.entry(film).or_insert(file);
        }
    }

    // For each film the file whose title it stays in, and whether what is known about that is about its own name.
    let mut stays: Vec<Option<(&Filed, bool)>> = Vec::new();
    let mut kept: HashSet<Option<&str>> = HashSet::from([None]);
    for (film, files) in &films {
        let first = files[0];
        let known = by_film.get(film).filter(|file| file.is_here);
        let told = || by_id.get(&(Some(film.1?), first.name.part));
        let is_still = |file: &&Filed| {
            let is_about_it = file.known_key.is_some() && file.known_id == film.1;
            is_about_it && file.is_matched && file.title_id == first.title_id
        };
        let known = known.or_else(told).map(|file| (*file, true));
        let stay = known.or_else(|| files.iter().all(is_still).then_some((first, false)));
        kept.extend(stay.map(|(file, _)| file.title_id.as_deref()));
        stays.push(stay);
    }
    let mut taken = HashSet::new();
    let mut has_changed = false;
    for ((film, files), mut stay) in films.iter().zip(stays) {
        let first = files[0];
        let is_free = |file: &&&Filed| !kept.contains(&file.title_id.as_deref());
        let free = files.iter().filter(is_free).min_by_key(|file| file.order());
        let free = free.filter(|_| stay.is_none());
        if let Some(title) = free.and_then(|file| file.title_id.as_deref()) {
            forget(db, title).await?;
            taken.insert(title);
        } else if stay.is_none() {
            // A copy of a film whose files are all missing.
            let missing = by_film.get(film).map(|file| (*file, true));
            let is_taken = |file: &Filed| {
                file.title_id
                    .as_deref()
                    .is_some_and(|is| taken.contains(is))
            };
            stay = missing.filter(|(file, _)| !is_taken(file));
        }
        let of = free.copied().or(stay.map(|(file, _)| file));
        let title = match of.and_then(|file| file.title_id.clone()) {
            Some(title) => title,
            None => add_title(db, library, now).await?,
        };
        kept.extend(of.map(|file| file.title_id.as_deref()));
        // One that is matched has its name from TMDb.
        let is_named = stay.is_some_and(|(of, _)| {
            of.is_matched
                || (of.title_name.as_ref() == Some(&first.name.name)
                    && of.title_key.as_ref() == Some(&first.key)
                    && of.title_tmdb_id == film.1)
        });
        if !is_named {
            name_title(db, &title, &first.name, &first.key, film.1).await?;
            has_changed = true;
        }
        for file in files {
            let has_moved = file.title_id.as_ref() != Some(&title);
            let is_right = stay.is_some_and(|(_, is_own)| !is_own || file.is_known_as(film));
            if is_right && !has_moved {
                continue;
            }
            has_changed |= has_moved;
            sqlx::query("UPDATE files SET title_id = ?, known_key = ?, known_id = ? WHERE id = ?")
                .bind(&title)
                .bind(&*film.0)
                .bind(film.1)
                .bind(&file.id)
                .execute(&mut *db)
                .await?;
            if let Some(before) = file.title_id.as_ref().filter(|_| has_moved) {
                leave(db, &file.id, before, &title).await?;
            }
        }
    }
    // Nothing brings them back.
    let empty = "DELETE FROM titles WHERE library_id = ?1
         AND id NOT IN (SELECT title_id FROM files WHERE library_id = ?1)";
    sqlx::query(empty).bind(library).execute(&mut *db).await?;
    titles::follow_files(db, library, now).await?;
    if has_changed {
        for job in [tmdb::JOB, pictures::JOB] {
            jobs::want(&mut *db, job).await?;
        }
    }
    Ok(has_changed)
}

async fn add_title(db: &mut SqliteConnection, library: &str, now: i64) -> sqlx::Result<String> {
    let id = db::random_id();
    sqlx::query(
        "INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
         VALUES (?, ?, '', '', '', '', ?)",
    )
    .bind(&id)
    .bind(library)
    .bind(now)
    .execute(db)
    .await?;
    Ok(id)
}

/// Gives a title that nothing is known about the name of its file.
pub async fn name_title(
    db: &mut SqliteConnection,
    id: &str,
    name: &Name,
    key: &str,
    told: Option<i64>,
) -> sqlx::Result<()> {
    let Name {
        name, year, part, ..
    } = name;
    sqlx::query(
        "UPDATE titles SET name = ?, sort_name = ?, search_name = ?, year = ?, part = ?, tmdb_id = ?, key = ?
         WHERE id = ?",
    )
    .bind(name)
    .bind(sort_name(name, *part))
    .bind(fold(name))
    .bind(year)
    .bind(part)
    .bind(told)
    .bind(key)
    .bind(id)
    .execute(db)
    .await
    .map(drop)
}

/// Whoever watches a file goes on in its new title, also later when it was the last one of the title before. The title
/// before loses a picture that was from it.
pub async fn leave(
    db: &mut SqliteConnection,
    file: &str,
    from: &str,
    to: &str,
) -> sqlx::Result<()> {
    let watch = "UPDATE playbacks SET title_id = ? WHERE file_id = ?";
    let watch = sqlx::query(watch).bind(to).bind(file);
    watch.execute(&mut *db).await?;
    progress::bring_along(db, from, to).await?;
    for picture in [
        "UPDATE titles SET poster = NULL, poster_from = NULL WHERE id = ? AND poster_from = ?",
        "UPDATE titles SET backdrop = NULL, backdrop_from = NULL WHERE id = ? AND backdrop_from = ?",
        "UPDATE titles SET still = NULL, still_from = NULL WHERE id = ? AND still_from = ?",
    ] {
        let forget = sqlx::query(picture).bind(from).bind(file);
        forget.execute(&mut *db).await?;
    }
    Ok(())
}

/// Forgets everything that is known about a title, because it is or can be another film. With a series its seasons and
/// episodes. Its files keep it only until `group` is called, which then also gives it a name.
pub async fn forget(db: &mut SqliteConnection, title: &str) -> sqlx::Result<()> {
    forget_information(db, title).await?;
    let files = "UPDATE files SET known_key = NULL, known_id = NULL
         WHERE title_id = ?1 OR title_id IN (SELECT id FROM titles WHERE series_id = ?1)";
    sqlx::query(files).bind(title).execute(db).await?;
    Ok(())
}

/// The same, but it is still known which names it was about.
pub async fn forget_information(db: &mut SqliteConnection, title: &str) -> sqlx::Result<()> {
    for query in [
        // The picture that an episode has from its own file is right whatever it is called.
        "UPDATE titles SET match = 'none', tmdb_id = NULL, tmdb_at = NULL, tmdb_got_at = NULL, rated_for = NULL,
             age_rating = NULL, description = NULL, runtime_ms = NULL, last_year = NULL,
             poster = NULL, poster_from = NULL, backdrop = NULL, backdrop_from = NULL,
             still = iif(still_from IS NULL, NULL, still)
         WHERE id = ?1 OR series_id = ?1",
        // No file says what a season is called.
        "UPDATE titles SET name = '', sort_name = '', search_name = '' WHERE series_id = ?1 AND kind = 'season'",
    ] {
        sqlx::query(query).bind(title).execute(&mut *db).await?;
    }
    Ok(())
}

/// Saves what is gone, and forgets what was gone for long.
async fn finish(app: &App, library: &str, plan: &Plan, mut has_news: bool) -> Result<()> {
    // Looking into films takes a while, and only what a folder that is still there doesn't have is gone.
    let mut away = Vec::new();
    for folder in plan.folders.iter().filter(|is| is.state != State::Away) {
        if which(&folder.path).await != folder.which {
            away.push(&*folder.path);
        }
    }
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    for folder in &away {
        set_state(&mut db, library, folder, State::Away, now).await?;
    }
    // One that has moved has another path by now.
    let gone = sqlx::query(
        "UPDATE files SET missing_since = ?1 WHERE library_id = ?2 AND missing_since IS NULL
             AND (id, path) IN (SELECT key, value FROM json_each(?3))
             AND folder NOT IN (SELECT value FROM json_each(?4))",
    )
    .bind(now)
    .bind(library)
    .bind(types::Json(&plan.gone))
    .bind(types::Json(&away))
    .execute(&mut *db)
    .await?;
    // Now it is known what is really gone.
    if !plan.gone.is_empty() {
        has_news |= group(&mut db, library, &Gone::new(), now).await?;
    }
    let mut forgotten = 0;
    for query in [
        "DELETE FROM titles WHERE library_id = ? AND missing_since < ?",
        "DELETE FROM files WHERE library_id = ? AND missing_since < ?",
    ] {
        let forget = sqlx::query(query).bind(library).bind(now - KEPT_FOR);
        forgotten += forget.execute(&mut *db).await?.rows_affected();
    }
    sqlx::query("UPDATE libraries SET looked_at = ? WHERE id = ?")
        .bind(now)
        .bind(library)
        .execute(&mut *db)
        .await?;
    if has_news {
        jobs::want(&mut *db, pictures::JOB).await?;
    }
    db.commit().await?;
    if has_news {
        app.jobs.start_wanted(tmdb::JOB);
        app.jobs.start_wanted(pictures::JOB);
    }
    if has_news || gone.rows_affected() > 0 || !away.is_empty() {
        app.live.titles_changed();
    }
    if !away.is_empty() {
        app.self_check.look(app).await;
    }
    if forgotten > 0 {
        tracing::info!(
            forgotten,
            "forgot films, episodes and files that were gone for 90 days"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsStr,
        os::unix::{
            ffi::OsStrExt,
            fs::{PermissionsExt, symlink},
        },
        process::Command,
    };

    use serde_json::{Value, json};
    use tokio::sync::oneshot;

    use super::*;
    use crate::testing::{Film, TestServer, run_ffmpeg};

    struct Home {
        server: TestServer,
        admin: String,
        library: String,
        folder: PathBuf,
    }

    impl Home {
        async fn new() -> Self {
            Self::with(TestServer::new().await).await
        }

        async fn with(server: TestServer) -> Self {
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Films").await;
            let folder = server.folder_of(&library).await;
            Self {
                server,
                admin,
                library,
                folder,
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.folder.join(name)
        }

        /// A file that was copied here an hour ago.
        fn add(&self, name: &str, bytes: &[u8]) {
            self.add_now(name, bytes);
            self.make_older(name);
        }

        fn add_now(&self, name: &str, bytes: &[u8]) {
            let path = self.path(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        fn make_older(&self, name: &str) {
            let file = File::options().write(true).open(self.path(name)).unwrap();
            let before = file.metadata().unwrap().modified().unwrap();
            file.set_modified(before - Duration::from_secs(60 * 60))
                .unwrap();
        }

        /// Returns whether another look is needed soon.
        async fn look(&self) -> bool {
            look(&self.server.app, &self.library).await.unwrap()
        }

        async fn titles(&self) -> Vec<Value> {
            let answer = self
                .server
                .ask(&self.admin, "GET /v1/titles?limit=200", Value::Null);
            answer.await.body["titles"].as_array().unwrap().clone()
        }

        /// The name and the year of each film that people see.
        async fn films(&self) -> Vec<String> {
            let show = |title: &Value| {
                let name = title["name"].as_str().unwrap();
                format!("{name} {}", title["year"]).replace(" null", "")
            };
            self.titles().await.iter().map(show).collect()
        }

        /// The ID and what can be done with the one film there is.
        async fn one(&self) -> (String, String) {
            let titles = self.titles().await;
            assert_eq!(titles.len(), 1, "{titles:?}");
            let text = |name: &str| titles[0][name].as_str().unwrap().to_owned();
            (text("id"), text("can_play"))
        }

        async fn sql(&self, query: &'static str) {
            sqlx::raw_sql(query)
                .execute(&self.server.app.db)
                .await
                .unwrap();
        }

        async fn list(&self, query: &'static str) -> Vec<String> {
            sqlx::query_scalar(query)
                .fetch_all(&self.server.app.db)
                .await
                .unwrap()
        }

        async fn is_wanted(&self, job: &str) -> bool {
            let wanted = self.list("SELECT name FROM jobs WHERE is_wanted").await;
            wanted.iter().any(|name| name == job)
        }

        async fn offline(&self) -> Vec<Value> {
            let warnings = self.server.other_warnings(&self.admin).await;
            let is_it = |warning: &Value| warning["kind"] == "folder_offline";
            warnings.into_iter().filter(is_it).collect()
        }
    }

    /// See `use_script`. After the script it says that there is a film.
    async fn made_up_ffprobe(server: &mut TestServer, folder: &Path, script: &str) {
        let film = r#"{"format": {"format_name": "mov"}, "streams": [{"codec_type": "audio"}]}"#;
        let script = format!("{script}\necho '{film}'");
        server.use_script(folder, "ffprobe", &script).await;
    }

    #[tokio::test]
    async fn a_look_finds_the_films_and_nothing_else_and_the_next_has_nothing_to_do() {
        let home = Home::new().await;
        for film in [
            "The Matrix (1999)/The Matrix (1999).mkv",
            "The Matrix (1999)/The Matrix (1999) - 2160p.MP4",
            "deep/er/Alien.1979.1080p.avi",
            "Same.mkv",
            "other folder/Same.mkv",
            "Heat (1995) CD1.avi",
            "Heat (1995) CD2.avi",
        ] {
            home.add(film, film.as_bytes());
        }
        for other in [
            "The Matrix (1999)/The Matrix (1999)-trailer.mkv",
            "The Matrix (1999)/The Matrix (1999).srt",
            ".hidden.mkv",
            ".hidden/film.mkv",
            "@eaDir/film.mkv",
            "$RECYCLE.BIN/film.mkv",
            "Disc (2001)/BDMV/STREAM/00001.m2ts",
            "Disc (2001)/VIDEO_TS/VTS_01_1.VOB",
            "no film.mkv.part",
        ] {
            home.add(other, other.as_bytes());
        }
        fs::create_dir(home.path("folder.mkv")).unwrap();
        // It would wait for ever for someone to write in it.
        let made = Command::new("mkfifo").arg(home.path("pipe.mkv")).status();
        assert!(made.unwrap().success());
        let outside = home.server.media().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("Secret.mkv"), "secret").unwrap();
        for (to, link) in [
            (outside.join("Secret.mkv"), "link.mkv"),
            (outside, "link"),
            (home.folder.clone(), "loop"),
            (home.path("deep"), "deep/er/loop"),
            (home.path("Same.mkv"), "Again.mkv"),
        ] {
            symlink(to, home.path(link)).unwrap();
        }
        fs::write(home.folder.join(OsStr::from_bytes(b"odd \xff.mkv")), "odd").unwrap();

        // Around the server's own folder.
        let own = home.server.config().canonicalize().unwrap();
        fs::write(own.join("Own (2000).mkv"), "own").unwrap();
        let add = "INSERT INTO library_folders (library_id, path, confirmed) VALUES (?, ?, 1)";
        let add = sqlx::query(add).bind(&home.library).bind(own.to_str());
        add.execute(&home.server.app.db).await.unwrap();

        home.sql("DELETE FROM jobs").await;
        assert!(!home.look().await);
        let expected = [
            "Alien 1979",
            "Heat 1995",
            "Heat 1995",
            "The Matrix 1999",
            "Same",
            "Same",
        ];
        assert_eq!(home.films().await, expected);
        assert_eq!(home.titles().await[2]["part"], 2);
        let all =
            "SELECT f.id || title_id || path || size || f.modified_at || fingerprint || added_at
             FROM files f JOIN titles t ON t.id = title_id ORDER BY path";
        let first = home.list(all).await;
        assert_eq!(first.len(), 7);
        for job in [tmdb::JOB, pictures::JOB] {
            assert!(home.is_wanted(job).await, "{job}");
        }
        let what = "GET /v1/libraries/details";
        let details = home.server.ask(&home.admin, what, Value::Null).await.body;
        assert_eq!(
            (&details[0]["films"], &details[0]["looking"]),
            (&json!(6), &Value::Null)
        );
        let folders = details[0]["folders"].as_array().unwrap();
        let folder = json!({"path": home.folder, "state": "ready", "files": 7});
        assert!(folders.contains(&folder), "{folders:?}");
        assert!(details[0]["looked_at"].is_i64());

        home.sql("DELETE FROM jobs").await;
        assert!(!home.look().await);
        assert_eq!(home.list(all).await, first);
        assert!(!home.is_wanted(tmdb::JOB).await && !home.is_wanted(pictures::JOB).await);

        // What TMDb said about a film stays, whatever its file is called.
        home.sql("UPDATE titles SET name = 'Another name', match = 'matched' WHERE year = 1979")
            .await;
        home.look().await;
        assert!(home.films().await.contains(&"Another name 1979".to_owned()));
    }

    #[tokio::test]
    async fn a_film_stays_the_same_when_its_file_is_moved_renamed_or_replaced() {
        let home = Home::new().await;
        home.add("mtrx.mkv", b"the matrix");
        home.look().await;
        let (id, _) = home.one().await;
        let file = home.list("SELECT id FROM files").await;
        let known = "UPDATE titles SET name = 'The Matrix', year = 1999, match = 'matched', tmdb_id = 1, tmdb_at = 1,
             age_rating = 6, description = 'x', poster = 'v1'";
        let about = "SELECT concat_ws(' ', name, year, match, tmdb_id, tmdb_at, age_rating, description, poster) FROM titles";
        home.sql(known).await;
        home.sql("DELETE FROM jobs").await;

        // Only other letters. What TMDb calls it stays.
        fs::rename(home.path("mtrx.mkv"), home.path("MTRX.mkv")).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["The Matrix 1999"]);
        home.sql("UPDATE titles SET name = 'mtrx', year = NULL, match = 'none'")
            .await;
        fs::rename(home.path("MTRX.mkv"), home.path("Mtrx.mkv")).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Mtrx"]);
        home.sql(known).await;

        // Named as TMDb calls it, so what is known stays.
        fs::create_dir(home.path("films")).unwrap();
        fs::rename(
            home.path("Mtrx.mkv"),
            home.path("films/The Matrix (1999).mkv"),
        )
        .unwrap();
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(home.list("SELECT id FROM files").await, file);
        assert_eq!(
            home.list(about).await,
            ["The Matrix 1999 matched 1 1 6 x v1"]
        );

        // A better copy with another name, beside it and then in its place. TMDb was only asked about another name, so
        // it can be another film with this one, and that isn't known yet.
        home.add("films/The.Matrix.1999.2160p.mkv", b"the matrix, larger");
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(home.list(about).await, ["The Matrix 1999 none"]);
        home.sql(known).await;
        fs::remove_file(home.path("films/The Matrix (1999).mkv")).unwrap();
        home.look().await;
        assert_eq!(home.one().await.0, id);
        // Another one at the same place.
        home.add(
            "films/The.Matrix.1999.2160p.mkv",
            b"the matrix, even larger",
        );
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(
            home.list(about).await,
            ["The Matrix 1999 matched 1 1 6 x v1"]
        );

        // The folder of a film with two files gets another name.
        home.add("Matrix (1999)/The Matrix (1999).mkv", b"small");
        home.look().await;
        for name in ["The.Matrix.1999.2160p.mkv", "The Matrix (1999).mkv"] {
            let from = if name.contains("2160p") {
                "films"
            } else {
                "Matrix (1999)"
            };
            fs::create_dir_all(home.path("new")).unwrap();
            let to = home.path("new").join(name.replace("Matrix", "Matrixx"));
            fs::rename(home.path(from).join(name), to).unwrap();
        }
        home.look().await;
        assert_eq!(home.one().await.0, id);
        // The name says that it is another film: nothing of the one before may stay, the age rating least of all.
        assert_eq!(home.list(about).await, ["The Matrixx 1999 none"]);
        assert!(home.is_wanted(tmdb::JOB).await);

        // Someone says which film it is, and only that changes.
        home.sql(known).await;
        for name in ["The.Matrixx.1999.2160p", "The Matrixx (1999)"] {
            let from = home.path("new").join(format!("{name}.mkv"));
            fs::rename(
                from,
                home.path("new").join(format!("{name} {{tmdb-603}}.mkv")),
            )
            .unwrap();
        }
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(home.list(about).await, ["The Matrixx 1999 none 603"]);
    }

    /// A look of a large library saves what it finds in between, and until its end some files are nowhere.
    #[tokio::test]
    async fn a_film_with_two_files_that_move_one_after_the_other_stays_the_same() {
        let home = Home::new().await;
        for file in ["Orbit (2001) {tmdb-101}.mkv", "Orbit (2001).mkv"] {
            home.add(file, file.as_bytes());
        }
        home.look().await;
        let (id, _) = home.one().await;
        let files: Vec<(String, String)> =
            sqlx::query_as("SELECT id, path FROM files ORDER BY path")
                .fetch_all(&home.server.app.db)
                .await
                .unwrap();
        let gone = |all: &[(String, String)]| all.iter().cloned().collect::<Gone>();
        let group = async |gone| {
            let mut db = db::change(&home.server.app.db).await.unwrap();
            super::group(&mut db, &home.library, &gone, 1)
                .await
                .unwrap();
            db.commit().await.unwrap();
        };
        // What its ID said is still true, wherever that file is by now.
        home.sql("UPDATE titles SET match = 'matched', age_rating = 6")
            .await;
        group(gone(&files[..1])).await;
        let about = "SELECT concat_ws(' ', id, name, tmdb_id, age_rating) FROM titles";
        assert_eq!(home.list(about).await, [format!("{id} Orbit 101 6")]);

        // Both get the name of another film.
        for (at, (file, _)) in files.iter().enumerate() {
            let name = Name {
                name: "Comet".to_owned(),
                year: Some(2005),
                ..Name::default()
            };
            let found = Found {
                folder: String::new(),
                path: String::new(),
                size: 0,
                modified_at: 0,
                key: key(&name, ""),
                name,
                of: InSeries::default(),
            };
            let mut db = home.server.app.db.acquire().await.unwrap();
            name_file(&mut db, file, &found).await.unwrap();
            drop(db);
            group(gone(&files[at + 1..])).await;
        }
        assert_eq!(home.list(about).await, [format!("{id} Comet")]);
    }

    /// A stop can cut off a look in the middle, and then files can be back as if nothing had happened.
    #[tokio::test]
    async fn the_first_look_after_a_start_says_again_which_film_a_file_is() {
        let home = Home::new().await;
        home.add("Orbit (2001).mkv", b"orbit");
        home.look().await;
        let known = "UPDATE titles SET name = 'Comet', match = 'matched', age_rating = 6";
        let about = "SELECT concat_ws(' ', name, match, age_rating) FROM titles";
        home.sql(known).await;
        home.sql("UPDATE files SET known_key = NULL").await;
        GROUPED.lock().unwrap().retain(|is| *is != home.library);
        home.look().await;
        assert_eq!(home.list(about).await, ["Orbit none"]);
        // Later only when there is a reason. Here its name says something else than the last time.
        home.sql(known).await;
        home.sql("UPDATE files SET name = 'one'").await;
        home.look().await;
        assert_eq!(home.list(about).await, ["Orbit none"]);
    }

    /// The place belongs to the film, whatever its file is called.
    #[tokio::test]
    async fn people_carry_on_after_a_file_got_another_name_or_became_a_copy_of_another() {
        let home = Home::new().await;
        const PLACES: &str = "SELECT name || ' ' || position_ms FROM progress JOIN titles ON id = title_id ORDER BY 1";
        home.add("Alien (1979).mkv", b"alien");
        home.look().await;
        home.sql(
            "INSERT INTO progress SELECT a.id, t.id, 60000, 0, 1, 1 FROM accounts a, titles t",
        )
        .await;
        fs::rename(
            home.path("Alien (1979).mkv"),
            home.path("Aliens (1986).mkv"),
        )
        .unwrap();
        home.look().await;
        assert_eq!(home.list(PLACES).await, ["Aliens 60000"]);
        // It becomes a copy of one that is there already.
        home.add("The Thing (1982).mkv", b"thing");
        home.look().await;
        let to = home.path("The.Thing.1982.720p.mkv");
        fs::rename(home.path("Aliens (1986).mkv"), to).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["The Thing 1982"]);
        assert_eq!(home.list(PLACES).await, ["The Thing 60000"]);
        // One of two gets another name: whoever watched the film stays in it.
        let from = home.path("The.Thing.1982.720p.mkv");
        fs::rename(from, home.path("Comet (2005).mkv")).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Comet 2005", "The Thing 1982"]);
        assert_eq!(home.list(PLACES).await, ["The Thing 60000"]);
    }

    /// Two files were one film, and the name of one of them says now that it is another.
    #[tokio::test]
    async fn a_file_that_gets_the_name_of_another_film_goes_there_with_who_is_watching_it() {
        let home = Home::new().await;
        home.add("Alien (1979).mkv", b"alien");
        home.add("Alien.1979.720p.mkv", b"aliens");
        home.look().await;
        let (id, _) = home.one().await;
        // Whatever is in it plays in every browser.
        let film = Film::default();
        let set = sqlx::query("UPDATE files SET container = ?, tracks = ?");
        let set = set.bind(film.container).bind(types::Json(film.tracks));
        set.execute(&home.server.app.db).await.unwrap();
        let start = json!({"title_id": id});
        let started = home
            .server
            .ask(&home.admin, "POST /v1/me/playback", start)
            .await;
        assert_eq!(started.status, 201, "{}", started.body);
        home.sql("UPDATE playbacks SET file_id = (SELECT id FROM files WHERE path LIKE '%720p%')")
            .await;
        fs::rename(
            home.path("Alien.1979.720p.mkv"),
            home.path("Aliens (1986).mkv"),
        )
        .unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Alien 1979", "Aliens 1986"]);
        let titles = home.titles().await;
        assert_eq!(titles[0]["id"], json!(id));
        let watched = home.list("SELECT title_id FROM playbacks").await;
        assert_eq!(json!(watched[0]), titles[1]["id"]);
    }

    /// Two films can have the same name and year. Whichever is found first, neither may get what is known about the
    /// other, and a file that doesn't say which one it is belongs to neither.
    #[tokio::test]
    async fn files_with_different_ids_in_their_names_are_never_one_film() {
        let home = Home::new().await;
        const FILMS: &str = "SELECT group_concat(name, ' + ') FROM (
                 SELECT title_id, replace(path, folder || '/', '') || ifnull(' = ' || titles.tmdb_id, '') AS name
                 FROM files JOIN titles ON titles.id = title_id WHERE files.missing_since IS NULL ORDER BY path)
             GROUP BY title_id ORDER BY 1";
        let (one, two, untold) = (
            "Orbit (2001) {tmdb-101}.mkv",
            "Orbit (2001) {tmdb-202}.mkv",
            "Orbit (2001).mkv",
        );
        let alone = [
            "Orbit (2001) {tmdb-101}.mkv = 101",
            "Orbit (2001) {tmdb-202}.mkv = 202",
            "Orbit (2001).mkv",
        ];
        for order in [
            [one, two, untold],
            [one, untold, two],
            [two, one, untold],
            [two, untold, one],
            [untold, one, two],
            [untold, two, one],
        ] {
            for file in order {
                home.add(file, file.as_bytes());
                home.look().await;
            }
            assert_eq!(home.list(FILMS).await, alone, "{order:?}");
            home.look().await;
            assert_eq!(home.list(FILMS).await, alone, "{order:?} later");
            for file in order {
                fs::remove_file(home.path(file)).unwrap();
            }
            home.sql("DELETE FROM titles").await;
        }

        // Only one says it. A copy of the same is the same film, also one that comes in its place.
        for file in [untold, one, "Orbit.2001.2160p.{tmdb-101}.mkv"] {
            home.add(file, file.as_bytes());
        }
        home.look().await;
        let (id, _) = home.one().await;
        for file in [one, "Orbit.2001.2160p.{tmdb-101}.mkv"] {
            fs::remove_file(home.path(file)).unwrap();
        }
        home.look().await;
        assert_eq!(home.one().await.0, id);

        // Parts of one film, of which one says something else.
        fs::remove_file(home.path(untold)).unwrap();
        home.sql("DELETE FROM titles").await;
        for file in [
            "Orbit (2001) {tmdb-101} CD1.mkv",
            "Orbit (2001) {tmdb-101} CD2.mkv",
            "Orbit (2001) {tmdb-202} CD2.mkv",
        ] {
            home.add(file, file.as_bytes());
        }
        home.look().await;
        let parts = "SELECT part || ' ' || tmdb_id FROM titles ORDER BY 1";
        assert_eq!(home.list(parts).await, ["1 101", "2 101", "2 202"]);
    }

    #[tokio::test]
    async fn a_file_that_gets_another_id_takes_nothing_along_and_changes_no_copy() {
        let home = Home::new().await;
        home.add("Orbit (2001) {tmdb-101}.mkv", b"one");
        home.add("Orbit.2001.1080p.{tmdb-101}.mkv", b"a copy");
        home.look().await;
        let (id, _) = home.one().await;
        let about =
            "SELECT concat_ws(' ', tmdb_id, match, age_rating, poster) FROM titles ORDER BY 1";
        for (known, is_known) in [
            (
                "UPDATE titles SET match = 'matched', age_rating = 6, poster = 'v1'",
                true,
            ),
            (
                "UPDATE titles SET match = 'none', age_rating = NULL, poster = 'v1',
                     poster_from = (SELECT id FROM files WHERE path LIKE '%1080p%')",
                false,
            ),
        ] {
            home.sql(known).await;
            let rename = |from, to| {
                let name = |id| home.path(&format!("Orbit.2001.1080p.{{tmdb-{id}}}.mkv"));
                fs::rename(name(from), name(to)).unwrap();
            };
            rename("101", "202");
            home.look().await;
            // A picture from the film can be from the file that went.
            let first = if is_known {
                "101 matched 6 v1"
            } else {
                "101 none"
            };
            assert_eq!(home.list(about).await, [first, "202 none"]);
            let first = "SELECT id FROM titles WHERE tmdb_id = 101";
            assert_eq!(home.list(first).await, [&*id]);
            rename("202", "101");
            home.look().await;
            assert_eq!(home.one().await.0, id);
            home.sql("DELETE FROM titles WHERE tmdb_id = 202").await;
        }
        // Both at once are still the same film as each other.
        for name in [
            "Orbit (2001) {tmdb-101}.mkv",
            "Orbit.2001.1080p.{tmdb-101}.mkv",
        ] {
            fs::rename(home.path(name), home.path(&name.replace("101", "303"))).unwrap();
        }
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(home.list(about).await, ["303 none"]);
        // It was a mistake, and is taken out of one of them, and then of the other.
        home.sql("UPDATE titles SET match = 'matched', age_rating = 6")
            .await;
        let without = |name: &str| {
            fs::rename(home.path(name), home.path(&name.replace("{tmdb-303}", ""))).unwrap();
        };
        without("Orbit.2001.1080p.{tmdb-303}.mkv");
        home.look().await;
        assert_eq!(home.list(about).await, ["303 matched 6"]);
        without("Orbit (2001) {tmdb-303}.mkv");
        home.look().await;
        assert_eq!(home.one().await.0, id);
        assert_eq!(home.list(about).await, ["none"]);
        // Or its new name is that of another film that is there.
        home.add("Comet (2005).mkv", b"comet");
        home.add("Wrong (1990) {tmdb-404}.mkv", b"another copy");
        home.look().await;
        let from = home.path("Wrong (1990) {tmdb-404}.mkv");
        fs::rename(from, home.path("Comet.2005.1080p.mkv")).unwrap();
        home.look().await;
        let films = "SELECT concat_ws(' ', t.name, t.tmdb_id, count(*)) FROM titles t JOIN files f
             ON f.title_id = t.id GROUP BY t.id ORDER BY 1";
        assert_eq!(home.list(films).await, ["Comet 2", "Orbit 2"]);
    }

    /// A folder waits for its turn, and until then someone puts a link in its place, or in the place of one around it.
    #[test]
    fn a_folder_is_only_read_where_it_really_is() {
        let media = tempfile::tempdir().unwrap();
        let media = media.path().canonicalize().unwrap();
        fs::create_dir_all(media.join("outside/deep")).unwrap();
        fs::write(media.join("outside/Secret.mkv"), "secret").unwrap();
        fs::write(media.join("outside/deep/Secret.mkv"), "secret").unwrap();
        fs::create_dir(media.join("films")).unwrap();
        symlink(media.join("outside"), media.join("films/link")).unwrap();
        for folder in ["films/link", "films/link/deep"] {
            let folder = media.join(folder);
            let found = read_folder(&folder, &[]);
            let paths: Vec<_> = found.files.iter().map(|file| &file.path).collect();
            assert_eq!(paths, [""; 0]);
            assert!(found.folders.is_empty());
            // So nothing in it counts as gone.
            assert_eq!(found.unread, [folder.to_str().unwrap()]);
        }
        let found = read_folder(&media.join("outside/../outside"), &[]);
        assert_eq!((found.files.len(), found.unread.len()), (0, 1));
        let found = read_folder(&media.join("outside"), &[]);
        assert_eq!(
            found.files[0].path,
            media.join("outside/Secret.mkv").to_str().unwrap()
        );
        assert_eq!(found.folders, [media.join("outside/deep")]);
    }

    /// The folder was read, and then a link took its place. That is no broken film.
    #[tokio::test]
    async fn a_file_that_a_link_leads_away_from_is_not_saved() {
        let home = Home::new().await;
        let outside = home.server.media().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("Film.mkv"), "secret").unwrap();
        symlink(outside, home.path("link")).unwrap();
        let path = home.path("link/Film.mkv").to_str().unwrap().to_owned();
        let folder = home.folder.to_str().unwrap().to_owned();
        let found = Found {
            folder,
            path,
            size: 6,
            modified_at: 0,
            name: Name::default(),
            key: String::new(),
            of: InSeries::default(),
        };
        let looked = look_at(&home.server.app, &home.library, 0, found, None).await;
        assert!(matches!(looked, Looked::CantTell));
    }

    #[tokio::test]
    async fn a_look_finds_the_subtitles_beside_a_film_and_loses_none_on_doubt() {
        let mut home = Home::new().await;
        // Looking into a film again would leave its mark.
        let programs = tempfile::tempdir().unwrap();
        let script = "echo x >> \"$home/looks\"";
        made_up_ffprobe(&mut home.server, programs.path(), script).await;
        let looks = || {
            fs::read_to_string(programs.path().join("looks"))
                .unwrap()
                .len()
        };
        const ALL: &str =
            "SELECT concat_ws(' ', substr(s.path, length(f.folder) + 2), '|', language, title,
                 iif(is_forced, 'forced', NULL), iif(is_for_deaf, 'deaf', NULL))
             FROM subtitle_files s JOIN files f ON f.id = file_id ORDER BY s.path";
        const IDS: &str = "SELECT id FROM subtitle_files ORDER BY path";
        home.add("Alien (1979)/Alien (1979).mkv", b"alien");
        home.add("Heat (1995).mkv", b"heat");
        home.add("Tron (1982).mkv", b"tron");
        for (file, bytes) in [
            ("Alien (1979)/Subs/2_English.srt", &b"one"[..]),
            ("Heat (1995).de.forced.ASS", b"two"),
            ("Tron (1982).empty.srt", b""),
            ("Tron (1982).sub", b"pictures"),
            ("Another (2001).en.srt", b"no film"),
        ] {
            home.add(file, bytes);
        }
        let large = File::create(home.path("Tron (1982).large.srt")).unwrap();
        large.set_len(subtitles::LARGEST + 1).unwrap();
        let outside = home.server.media().join("outside.srt");
        fs::write(&outside, "secret").unwrap();
        symlink(outside, home.path("Tron (1982).en.srt")).unwrap();
        home.look().await;
        let first = [
            "Alien (1979)/Subs/2_English.srt | en",
            "Heat (1995).de.forced.ASS | de forced",
        ];
        assert_eq!(home.list(ALL).await, first);

        // The next look has nothing to do, and one is told of what is new, in the file too.
        let ids = home.list(IDS).await;
        let looked = looks();
        home.look().await;
        assert_eq!(home.list(IDS).await, ids);
        let mut news = home.server.app.live.subscribe().unwrap();
        let mut is_told = async || {
            let is_it = |event| matches!(event, crate::live::LiveEvent::TitlesChanged);
            let told = async { while !is_it(news.recv().await.unwrap()) {} };
            timeout(Duration::from_secs(60), told).await.unwrap();
        };
        is_told().await;
        home.add("Heat (1995).de.forced.ASS", b"two, but longer");
        home.look().await;
        is_told().await;
        assert_eq!(home.list(IDS).await, ids);
        let size = "SELECT CAST(size AS TEXT) FROM subtitle_files ORDER BY path";
        assert_eq!(home.list(size).await, ["3", "15"]);
        home.add("Heat (1995).fr.sdh.vtt", b"three");
        home.look().await;
        is_told().await;
        assert_eq!(home.list(ALL).await[2], "Heat (1995).fr.sdh.vtt | fr deaf");
        fs::remove_file(home.path("Heat (1995).fr.sdh.vtt")).unwrap();
        home.look().await;
        is_told().await;
        assert_eq!(home.list(ALL).await, first);

        // A folder that can't be read, and a disk that isn't there.
        let subs = home.path("Alien (1979)/Subs");
        fs::set_permissions(&subs, fs::Permissions::from_mode(0o000)).unwrap();
        home.look().await;
        assert_eq!(home.list(ALL).await, first);
        fs::set_permissions(&subs, fs::Permissions::from_mode(0o755)).unwrap();
        let away = home.server.media().join("away");
        fs::rename(&home.folder, &away).unwrap();
        fs::create_dir(&home.folder).unwrap();
        home.look().await;
        assert_eq!(home.list(ALL).await, first);
        fs::remove_dir(&home.folder).unwrap();
        fs::rename(&away, &home.folder).unwrap();
        home.look().await;
        assert_eq!(home.list(IDS).await, ids);
        assert_eq!(looks(), looked, "it looked into a film again");

        // They go along with a film that moves, and one that comes later has its own at once.
        fs::rename(home.path("Alien (1979)"), home.path("Alien")).unwrap();
        home.add("Zulu (1964).mkv", b"zulu");
        home.add("Zulu (1964).en.srt", b"four");
        home.look().await;
        assert_eq!(
            home.list(ALL).await,
            [
                "Alien/Subs/2_English.srt | en",
                "Heat (1995).de.forced.ASS | de forced",
                "Zulu (1964).en.srt | en",
            ]
        );

        // An admin removes the library in the middle of a look.
        let mut plan = Plan::new(Kind::Films, Vec::new(), &[], false);
        let file = SubtitleFile {
            path: "film.srt".to_owned(),
            size: 1,
            modified_at: 1,
            says: Beside::default(),
        };
        plan.beside.insert("film.mkv".to_owned(), vec![file]);
        let removed = [("removed".to_owned(), "film.mkv".to_owned())];
        let mut db = home.server.app.db.acquire().await.unwrap();
        save_beside(&mut db, &plan, &removed).await.unwrap();
    }

    /// A film comes back, and a copy of it is somewhere else now. One of the two would lose its place.
    #[tokio::test]
    async fn a_copy_of_a_film_that_is_back_has_not_moved() {
        let home = Home::new().await;
        home.add("Alien (1979).mkv", b"alien");
        // So that the folder is never empty.
        home.add("Heat (1995).mkv", b"heat");
        home.look().await;
        let files = "SELECT id FROM files WHERE path LIKE '%/Alien (1979).mkv'";
        let first =
            "SELECT id FROM files WHERE path LIKE '%/Alien%' AND path NOT LIKE '%/Copies/%'";
        let id = home.list(first).await;
        // At its place is the same again, and then something else.
        let away = home.server.media().join("away.mkv");
        for is_same in [true, false] {
            fs::rename(home.path("Alien (1979).mkv"), &away).unwrap();
            home.look().await;
            assert_eq!(home.films().await, ["Heat 1995"]);
            fs::rename(&away, home.path("Alien (1979).mkv")).unwrap();
            if !is_same {
                home.add("Alien (1979).mkv", b"another alien");
            }
            home.add("Copies/Alien (1979).mkv", b"alien");
            home.look().await;
            assert_eq!(home.list(files).await.len(), 2);
            assert_eq!(home.list(first).await, id);
            assert_eq!(home.films().await, ["Alien 1979", "Heat 1995"]);
            fs::remove_dir_all(home.path("Copies")).unwrap();
            home.sql("DELETE FROM files WHERE path LIKE '%/Copies/%'")
                .await;
        }
    }

    #[tokio::test]
    async fn a_folder_that_is_gone_or_suddenly_empty_loses_nothing() {
        let home = Home::new().await;
        // With nothing in it from the start it is only empty.
        home.look().await;
        assert_eq!(home.offline().await, [""; 0]);
        home.add("Alien (1979).mkv", b"alien");
        home.look().await;
        let away = home.server.media().join("away");
        for is_empty in [false, true] {
            fs::rename(&home.folder, &away).unwrap();
            if is_empty {
                fs::create_dir(&home.folder).unwrap();
                fs::write(home.path("no film.txt"), "").unwrap();
            }
            for _ in 0..2 {
                home.look().await;
                assert_eq!(home.one().await.1, "offline");
                let warnings = home.offline().await;
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0]["library"], "Films");
                assert_eq!(warnings[0]["path"], json!(home.folder));
            }
            if is_empty {
                fs::remove_dir_all(&home.folder).unwrap();
            }
            fs::rename(&away, &home.folder).unwrap();
            home.look().await;
            assert_ne!(home.one().await.1, "offline");
            assert_eq!(home.offline().await, [""; 0]);
        }
        // A link in its place is another folder.
        fs::rename(&home.folder, &away).unwrap();
        symlink(&away, &home.folder).unwrap();
        home.look().await;
        assert_eq!(home.one().await.1, "offline");
        fs::remove_file(&home.folder).unwrap();

        // An admin says that it is empty, and then the next look agrees.
        fs::create_dir(&home.folder).unwrap();
        home.look().await;
        let what = format!("POST /v1/libraries/{}/empty-folder", home.library);
        let confirmed = home
            .server
            .ask(&home.admin, &what, json!({"path": home.folder}));
        assert_eq!(confirmed.await.status, 204);
        home.look().await;
        assert_eq!(home.films().await, [""; 0]);
        assert_eq!(home.offline().await, [""; 0]);
        // One that nobody confirmed isn't read.
        // Nor is it a warning, if it was away before: its library says that someone has to confirm it.
        home.sql("UPDATE library_folders SET confirmed = 0, offline_since = 1")
            .await;
        assert_eq!(home.offline().await, [""; 0]);
        home.sql("UPDATE library_folders SET offline_since = NULL")
            .await;
        fs::rename(&home.folder, home.server.media().join("not here")).unwrap();
        home.look().await;
        let offline = "SELECT path FROM library_folders WHERE offline_since > 0";
        assert_eq!(home.list(offline).await, [""; 0]);
        fs::rename(home.server.media().join("not here"), &home.folder).unwrap();
        home.add("Heat (1995).mkv", b"heat");
        home.look().await;
        assert_eq!(home.list("SELECT name FROM titles").await, ["Alien"]);
    }

    #[tokio::test]
    async fn one_missing_film_is_hidden_and_forgotten_after_90_days() {
        let home = Home::new().await;
        home.add("Alien (1979).mkv", b"alien");
        home.add("part/Heat (1995).mkv", b"heat");
        home.look().await;
        let ids = home.list("SELECT id FROM titles ORDER BY name").await;
        let away = home.server.media().join("away.mkv");
        fs::rename(home.path("Alien (1979).mkv"), &away).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Heat 1995"]);
        let days = |days: u64| Duration::from_secs(days * 24 * 60 * 60);
        home.server.app.clock.move_on(days(89));
        fs::rename(&away, home.path("Alien (1979).mkv")).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Alien 1979", "Heat 1995"]);
        assert_eq!(home.list("SELECT id FROM titles ORDER BY name").await, ids);

        fs::rename(home.path("Alien (1979).mkv"), &away).unwrap();
        home.look().await;
        for _ in 0..2 {
            assert_eq!(home.films().await, ["Heat 1995"]);
            home.server.app.clock.move_on(days(46));
        }

        // A part that can't be read: nobody knows what is in it.
        let set = |mode| {
            fs::set_permissions(home.path("part"), fs::Permissions::from_mode(mode)).unwrap()
        };
        home.add("Tron (1982).mkv", b"tron");
        set(0o0);
        let is_root = fs::read_dir(home.path("part")).is_ok();
        home.look().await;
        let left = home.list("SELECT name FROM titles ORDER BY name").await;
        assert_eq!(left, ["Heat", "Tron"]);
        assert_eq!(home.films().await, ["Heat 1995", "Tron 1982"]);
        set(0o755);

        // The same for one file. When it can be read, it is no longer broken.
        let film = home.path("Tron (1982).mkv");
        home.add("Tron (1982).mkv", b"another tron");
        fs::set_permissions(&film, fs::Permissions::from_mode(0o0)).unwrap();
        home.look().await;
        home.sql("DELETE FROM jobs").await;
        home.look().await;
        if !is_root {
            assert_eq!(home.titles().await[1]["can_play"], "broken");
            assert!(!home.is_wanted(tmdb::JOB).await);
        }
        fs::set_permissions(&film, fs::Permissions::from_mode(0o644)).unwrap();
        home.look().await;
        assert_ne!(home.titles().await[1]["can_play"], "broken");
    }

    #[tokio::test]
    async fn what_is_in_a_film_is_known_once_there_is_ffmpeg() {
        let mut home = Home::new().await;
        let film = home.server.media().join("film.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=320x240:d=2", "-f", "lavfi", "-i", "sine=d=2", "-c:v", "libx264",
            "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", film.to_str().unwrap(),
        ]);
        let film = fs::read(film).unwrap();
        home.add("Alien (1979).mp4", &film);
        home.look().await;
        let tracks = "SELECT ifnull(tracks ->> '$.video.codec', '-') || ifnull(duration_ms, '-') || ifnull(broken, '-')
             FROM files ORDER BY path";
        assert_eq!(home.list(tracks).await, ["---"]);

        home.server.app.ffmpeg = TestServer::with_ffmpeg().await.app.ffmpeg.clone();
        // Only half of it is here yet.
        home.add_now("Heat (1995).mp4", &film[..film.len() / 2]);
        assert!(home.look().await);
        assert_eq!(home.films().await, ["Alien 1979"]);
        assert_eq!(home.list(tracks).await, ["h2642000-"]);
        // The same when the clock of its disk is a bit ahead.
        let ahead = std::time::SystemTime::now() + Duration::from_secs(30);
        let file = File::options()
            .write(true)
            .open(home.path("Heat (1995).mp4"));
        file.unwrap().set_modified(ahead).unwrap();
        assert!(home.look().await);
        assert_eq!(home.films().await, ["Alien 1979"]);
        home.add_now("Heat (1995).mp4", &film);
        // It is whole, but the server can't know that this was all.
        assert!(home.look().await);
        home.make_older("Heat (1995).mp4");
        assert!(!home.look().await);
        assert_eq!(home.list(tracks).await, ["h2642000-", "h2642000-"]);

        // Nothing more comes, so it is broken. It is shown, and the look goes on.
        home.add("Blob (1958).mp4", &film[..film.len() / 2]);
        home.add("Carrie (1976).mkv", b"");
        home.add("Dune (1984).mp4", &film);
        assert!(!home.look().await);
        let can_play: Vec<_> = home
            .titles()
            .await
            .iter()
            .map(|title| title["can_play"].clone())
            .collect();
        assert_eq!(can_play, ["yes", "broken", "broken", "yes", "yes"]);
        assert_eq!(
            home.list("SELECT broken FROM files WHERE broken IS NOT NULL")
                .await,
            ["unreadable"; 2]
        );
        // A better copy takes its place.
        home.add("Blob (1958).mp4", &film);
        home.look().await;
        assert_eq!(home.titles().await[1]["can_play"], "yes");

        // An update has every file looked into again. Without FFmpeg that waits, and nothing is forgotten.
        let known = home.list(tracks).await;
        home.sql("UPDATE files SET fingerprint = NULL").await;
        let again = "SELECT CAST(count(*) AS TEXT) FROM files WHERE tracks IS NOT NULL AND fingerprint IS NULL";
        let none = crate::ffmpeg::Ffmpeg::none().into();
        let ffmpeg = std::mem::replace(&mut home.server.app.ffmpeg, none);
        home.look().await;
        assert_eq!(home.list(again).await, ["4"]);
        home.server.app.ffmpeg = ffmpeg;
        home.look().await;
        assert_eq!(home.list(tracks).await, known);
        assert_eq!(home.list(again).await, ["0"]);
    }

    #[tokio::test]
    async fn a_file_that_changes_while_it_is_looked_into_is_not_saved_and_looked_at_again() {
        let mut home = Home::new().await;
        let programs = tempfile::tempdir().unwrap();
        // The first time someone still writes in it.
        let script = "[ -e \"$home/done\" ] || { : >\"$home/done\"; echo more >>\"$film\"; }";
        made_up_ffprobe(&mut home.server, programs.path(), script).await;
        home.add("Alien (1979).mkv", b"alien");
        home.sql("DELETE FROM jobs").await;
        look_through_all(home.server.app.clone()).await.unwrap();
        assert_eq!(home.films().await, [""; 0]);
        // By itself. A test that hangs here has failed.
        while !home.is_wanted(JOB).await {
            sleep(Duration::from_millis(5)).await;
        }
        home.look().await;
        assert_eq!(home.films().await, ["Alien 1979"]);
        assert_eq!(home.list("SELECT size || '' FROM files").await, ["10"]);
    }

    /// It can be the machine's fault, or that of its FFmpeg, and not the film's.
    #[tokio::test]
    async fn a_film_that_was_called_broken_gets_another_try() {
        let mut home = Home::new().await;
        let programs = tempfile::tempdir().unwrap();
        // Says no as long as there is a file `no`, and counts how often it was asked.
        let script = "echo >>\"$home/asked\"; [ ! -e \"$home/no\" ] || exit 1";
        made_up_ffprobe(&mut home.server, programs.path(), script).await;
        let (no, asked) = (programs.path().join("no"), programs.path().join("asked"));
        let count = || fs::read(&asked).unwrap_or_default().len();
        fs::write(&no, "").unwrap();
        home.add("Alien (1979).mkv", b"alien");
        assert!(!home.look().await);
        assert_eq!((home.one().await.1, count()), ("broken".to_owned(), 1));
        // Each look would take as long as all broken files together.
        home.sql("DELETE FROM jobs").await;
        home.look().await;
        assert_eq!(count(), 1);

        // An admin asks, and it still doesn't work. That is no news.
        let what = format!("POST /v1/libraries/{}/look", home.library);
        let ask = async || {
            home.server
                .ask(&home.admin, &what, Value::Null)
                .await
                .status
        };
        assert_eq!(ask().await, 202);
        home.sql("DELETE FROM jobs").await;
        home.look().await;
        home.look().await;
        assert_eq!((home.one().await.1, count()), ("broken".to_owned(), 2));
        assert!(!home.is_wanted(tmdb::JOB).await);
        fs::remove_file(&no).unwrap();
        home.look().await;
        assert_eq!((home.one().await.1, count()), ("broken".to_owned(), 2));
        assert_eq!(ask().await, 202);
        home.look().await;
        assert_eq!((home.one().await.1, count()), ("yes".to_owned(), 3));

        // Another FFmpeg can know more.
        fs::write(&no, "").unwrap();
        home.add("Heat (1995).mkv", b"heat");
        home.look().await;
        home.look().await;
        assert_eq!(count(), 4);
        let programs = tempfile::tempdir().unwrap();
        fs::write(programs.path().join("version"), "newer").unwrap();
        let script = "[ ! -e \"$home/slow\" ] || { : >\"$home/began\"; exec sleep 1000; }";
        made_up_ffprobe(&mut home.server, programs.path(), script).await;
        home.look().await;
        let can_play = async || {
            let titles = home.titles().await;
            let each = titles.iter().map(|title| title["can_play"].clone());
            each.collect::<Vec<_>>()
        };
        assert_eq!(can_play().await, ["yes", "yes"]);

        // It took too long, maybe because the machine was busy: the next look tries it again by itself.
        let slow = programs.path().join("slow");
        fs::write(&slow, "").unwrap();
        home.add("Tron (1982).mkv", b"tron");
        let (app, library) = (home.server.app.clone(), home.library.clone());
        let looking = tokio::spawn(async move { look(&app, &library).await.unwrap() });
        // A test that hangs here has failed.
        while !programs.path().join("began").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        tokio::time::pause();
        tokio::time::advance(probe::LONGEST).await;
        tokio::time::resume();
        looking.await.unwrap();
        assert_eq!(can_play().await, ["yes", "yes", "broken"]);
        fs::remove_file(slow).unwrap();
        home.look().await;
        assert_eq!(can_play().await, ["yes"; 3]);
    }

    /// Each time ffprobe waits with a new film, and meanwhile something happens.
    #[tokio::test]
    async fn a_disk_or_a_library_that_goes_away_in_the_middle_of_a_look_loses_nothing() {
        let mut home = Home::new().await;
        let programs = tempfile::tempdir().unwrap();
        let script = "while [ ! -e \"$home/go\" ]; do sleep 0.01; done";
        made_up_ffprobe(&mut home.server, programs.path(), script).await;
        let go = programs.path().join("go");
        fs::write(&go, "").unwrap();
        home.add("Alien (1979).mkv", b"alien");
        home.add("Heat (1995).mkv", b"heat");
        home.look().await;
        let begin = || {
            fs::remove_file(&go).unwrap();
            let (app, library) = (home.server.app.clone(), home.library.clone());
            tokio::spawn(async move { look(&app, &library).await.unwrap() })
        };
        let is_waiting = async |done: u64| {
            let state = || {
                home.server
                    .app
                    .looking
                    .lock()
                    .unwrap()
                    .get(&home.library)
                    .copied()
            };
            while !state().is_some_and(|look| (look.found, look.done) == (done + 1, done)) {
                sleep(Duration::from_millis(5)).await;
            }
        };

        // One film was gone already when the disk went away. Then an empty folder is in its place.
        fs::remove_file(home.path("Heat (1995).mkv")).unwrap();
        home.add("Tron (1982).mkv", b"tron");
        let looking = begin();
        is_waiting(1).await;
        let away = home.server.media().join("away");
        fs::rename(&home.folder, &away).unwrap();
        fs::create_dir(&home.folder).unwrap();
        fs::write(&go, "").unwrap();
        looking.await.unwrap();
        for title in home.titles().await {
            assert_eq!(title["can_play"], "offline", "{title}");
        }
        assert_eq!(home.films().await[..2], ["Alien 1979", "Heat 1995"]);
        assert_eq!(home.offline().await.len(), 1);
        fs::remove_dir(&home.folder).unwrap();
        fs::rename(&away, &home.folder).unwrap();
        home.look().await;
        assert_eq!(home.films().await, ["Alien 1979", "Tron 1982"]);

        // Its folder is taken out of the library, so no film may come from there any more.
        home.add("Zodiac (2007).mkv", b"zodiac");
        let looking = begin();
        is_waiting(2).await;
        home.sql("DELETE FROM library_folders").await;
        fs::write(&go, "").unwrap();
        looking.await.unwrap();
        assert_eq!(
            home.list("SELECT name FROM titles WHERE name = 'Zodiac'")
                .await,
            [""; 0]
        );
        home.sql(
            "INSERT INTO library_folders SELECT library_id, folder, 1, NULL FROM files LIMIT 1",
        )
        .await;
        let looking = begin();
        is_waiting(2).await;
        let what = format!("DELETE /v1/libraries/{}", home.library);
        assert_eq!(
            home.server
                .ask(&home.admin, &what, Value::Null)
                .await
                .status,
            204
        );
        fs::write(&go, "").unwrap();
        looking.await.unwrap();
        assert_eq!(home.list("SELECT id FROM files").await, [""; 0]);
    }

    #[tokio::test]
    async fn a_folder_with_10_000_films_is_no_trouble() {
        let home = Home::new().await;
        for n in 0..10_000 {
            fs::write(
                home.path(&format!("Film number {n} (2001).mkv")),
                n.to_string(),
            )
            .unwrap();
        }
        home.look().await;
        let count = "SELECT count(DISTINCT title_id) || ' ' || count(*) FROM files";
        assert_eq!(home.list(count).await, ["10000 10000"]);
        fs::remove_file(home.path("Film number 5 (2001).mkv")).unwrap();
        home.look().await;
        assert_eq!(
            home.list("SELECT name FROM titles WHERE missing_since > 0")
                .await,
            ["Film number 5"]
        );
    }

    /// As with a network disk whose other end is off: what waits for it can't be ended.
    #[tokio::test]
    async fn a_disk_that_never_answers_holds_up_one_question_and_no_more() {
        let (answer, wait) = oneshot::channel();
        let short = Duration::from_millis(10);
        assert_eq!(ask_disk("/stuck", short, || wait).await, None);
        // Not even asked, and others are.
        let long = Duration::from_secs(1000);
        let mut is_started = false;
        let start = || {
            is_started = true;
            async { 1 }
        };
        assert_eq!(ask_disk("/stuck", long, start).await, None);
        assert!(!is_started);
        assert_eq!(ask_disk("/fine", long, || async { 1 }).await, Some(1));
        answer.send(()).unwrap();
        // A test that hangs here has failed.
        while ask_disk("/stuck", long, || async { 1 }).await.is_none() {
            sleep(Duration::from_millis(5)).await;
        }
    }
}
