//! Looking through the libraries for films: what is new, changed, moved and gone.

use std::{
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
    db, jobs,
    names::{self, Name},
    pictures,
    probe::{self, Broken, Inside, look_into},
    titles::{self, fold, sort_name},
    tmdb,
};

/// The job, for `jobs::want`.
pub const JOB: &str = "look through the libraries";

/// How long a film is kept whose files are gone, with what is known about it.
const KEPT_FOR: i64 = 90 * DAY;
/// How many files are looked into at once.
const AT_ONCE: usize = 4;
/// What was found is saved, and shown, when it is this much or this old.
const MOST_UNSAVED: usize = 200;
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

/// What a film's file is called. The formats inside are in `FORMATS` in `ffmpeg.rs`.
const ENDINGS: [&str; 28] = [
    "3g2", "3gp", "asf", "avi", "divx", "dv", "f4v", "flv", "m2ts", "m4v", "mk3d", "mkv", "mov",
    "mp4", "mpeg", "mpg", "mts", "mxf", "ogm", "ogv", "rm", "rmvb", "ts", "vob", "webm", "wmv",
    "wtv", "xvid",
];
/// Folders that hold no films, in lower case. The last two are copies of discs: a film there is in many pieces,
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
    /// How many films' files were found so far.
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
    // Nothing fills a library for series yet.
    let libraries: Vec<String> =
        sqlx::query_scalar("SELECT id FROM libraries WHERE kind = 'films' ORDER BY rowid")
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
    /// Of its title.
    key: String,
    is_matched: bool,
}

/// A film's file as it is in the folder.
#[derive(Clone)]
struct Found {
    folder: String,
    path: String,
    size: i64,
    modified_at: i64,
    name: Name,
    key: String,
}

/// Looks through one library, and saves what is new, changed and gone. Only `look_through_all` calls it, so
/// there are never two at once. Returns whether some file may still change, so that another look is needed soon.
async fn look(app: &App, library: &str) -> Result<bool> {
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
             f.missing_since IS NOT NULL AS is_missing, t.key, t.match = 'matched' AS is_matched
         FROM files f JOIN titles t ON t.id = f.title_id WHERE f.library_id = ?",
    )
    .bind(app.ffmpeg.id())
    .bind(library)
    .fetch_all(&app.db)
    .await?;
    let has_ffmpeg = app.ffmpeg.is_found();
    let (plan, known) =
        spawn_blocking(move || (Plan::new(walks, &known, has_ffmpeg), known)).await?;
    let mut leaving = save_plan(app, library, &plan).await?;
    progress.change(|look| {
        look.done = plan.settled as u64;
        look.found = look.done + plan.new.len() as u64;
    });
    app.live.libraries_changed();

    let (is_unsettled, has_news) =
        look_into_new(app, library, &progress, &plan, &known, &mut leaving).await?;
    finish(app, library, &plan, has_news || !plan.renamed.is_empty()).await?;
    Ok(is_unsettled)
}

/// What has to be done about a library, from what is in its folders and what is known.
struct Plan {
    folders: Vec<Folder>,
    /// Files that are as they were but for this: they were missing, or in another folder of the library.
    back: Vec<(String, String)>,
    /// Files that are as they were, of films without information, and what they are called now. That changes
    /// with what is beside them, and with a new version of the server.
    renamed: Vec<(String, Found)>,
    /// Files to look into, and the ID of each that is known.
    new: Vec<(Found, Option<usize>)>,
    /// Files that aren't where they were: the ID and the path of each. Some have moved.
    gone: Vec<(String, String)>,
    settled: usize,
}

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
    fn new(walks: Vec<(String, Option<Walk>)>, known: &[Known], has_ffmpeg: bool) -> Self {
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
            gone: Vec::new(),
            settled: 0,
        };
        let mut seen = HashSet::new();
        let mut unread = Vec::new();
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
            unread.extend(walk.unread);
            let below =
                |file: &OnDisk| file.path[folder.len()..].trim_start_matches('/').to_owned();
            let paths: Vec<String> = walk.files.iter().map(below).collect();
            let paths: Vec<&Path> = paths.iter().map(Path::new).collect();
            let named = walk.files.into_iter().zip(names::read(&paths, this_year));
            for (file, name) in named {
                let Some(name) = name else { continue };
                let found = Found {
                    folder: folder.clone(),
                    key: key(&name, &file.path),
                    path: file.path,
                    size: file.size,
                    modified_at: file.modified_at,
                    name,
                };
                let at = by_path.get(&*found.path).copied();
                let is_same = |at: &usize| {
                    let known = &known[*at];
                    seen.insert(*at);
                    (known.size, known.modified_at) == (found.size, found.modified_at)
                        // Then it couldn't be read, and maybe it can now.
                        && known.fingerprint.is_some()
                        && (known.is_looked_into || !has_ffmpeg)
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
                if known.key != found.key && !known.is_matched {
                    plan.renamed.push((known.id.clone(), found));
                }
            }
        }
        let is_there = |folder: &str| {
            let folder = plan.folders.iter().find(|is| is.path == folder);
            folder.is_some_and(|folder| folder.state == State::There)
        };
        let is_unread = |path: &str| {
            unread
                .iter()
                .any(|part: &String| Path::new(path).starts_with(part))
        };
        let gone = known.iter().enumerate().filter(|(at, known)| {
            !seen.contains(at)
                && !known.is_missing
                && is_there(&known.folder)
                && !is_unread(&known.path)
        });
        plan.gone = gone
            .map(|(_, known)| (known.id.clone(), known.path.clone()))
            .collect();
        plan
    }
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

/// The videos and the folders in one folder. It follows no link: what is inside the library is found without.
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
            if !ENDINGS.contains(&&*ending) {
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
            found.files.push(OnDisk {
                path,
                size,
                modified_at,
            });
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

/// Files that are about to get another name, so their title may get it too.
type Leaving = HashSet<String>;

/// Saves what is known without looking into any file.
async fn save_plan(app: &App, library: &str, plan: &Plan) -> Result<Leaving> {
    let renamed = plan.renamed.iter().map(|(id, _)| id);
    let mut leaving: Leaving = renamed
        .chain(plan.gone.iter().map(|(id, _)| id))
        .cloned()
        .collect();
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    let mut has_changed = !plan.back.is_empty() || !plan.renamed.is_empty();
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
        // Only what is beside it has changed.
        let before = own_name(&found.folder, &found.path);
        follow_name(&mut db, library, file, found, before, &mut leaving, now).await?;
    }
    titles::follow_files(&mut db, library, now).await?;
    if !plan.renamed.is_empty() {
        jobs::want(&mut *db, tmdb::JOB).await?;
    }
    db.commit().await?;
    if !plan.renamed.is_empty() {
        app.jobs.start_wanted(tmdb::JOB);
    }
    if has_changed {
        app.live.titles_changed();
        app.self_check.look(app).await;
    }
    Ok(leaving)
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
/// change, and whether anything was saved.
async fn look_into_new(
    app: &App,
    library: &str,
    progress: &Progress,
    plan: &Plan,
    known: &[Known],
    leaving: &mut Leaving,
) -> Result<(bool, bool)> {
    let gone = plan.gone.iter().map(|(id, _)| &**id);
    let gone: HashSet<&str> = gone.collect();
    let back = plan.back.iter().map(|(id, _)| &**id);
    // One whose place has another file now is that file.
    let new = plan
        .new
        .iter()
        .filter_map(|(_, at)| Some(&*known[(*at)?].id));
    let here: HashSet<&str> = back.chain(new).collect();
    let mut moving = HashMap::<_, Vec<_>>::new();
    for known in known {
        let is_free = gone.contains(&*known.id) || (known.is_missing && !here.contains(&*known.id));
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
    let (mut is_unsettled, mut has_news) = (false, false);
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
        let is_due = Instant::now() >= save_at || unsaved.len() >= MOST_UNSAVED;
        if (is_due || is_over) && !unsaved.is_empty() {
            has_news |= save_seen(app, library, plan, known, unsaved, leaving).await?;
            unsaved = Vec::new();
        }
        if is_over {
            return Ok((is_unsettled, has_news));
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
    leaving: &mut Leaving,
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
        // The same place, so the same name.
        let mut before = known.and_then(|_| own_name(&found.folder, &found.path));
        let file = match (&seen.inside, known) {
            (What::Moved(id), _) => {
                let place = "SELECT folder, path FROM files WHERE id = ?";
                let place: Option<(String, String)> = sqlx::query_as(place)
                    .bind(id)
                    .fetch_optional(&mut *db)
                    .await?;
                before = place.and_then(|(folder, path)| own_name(&folder, &path));
                id.clone()
            }
            (_, Some(known)) => known.id.clone(),
            (_, None) => {
                let title = title_for(&mut db, library, found, now).await?;
                let id = db::random_id();
                let add = sqlx::query(
                    "INSERT INTO files (id, title_id, library_id, folder, path, size, modified_at)
                     VALUES (?, ?, ?, '', ?, 0, 0)",
                );
                let add = add.bind(&id).bind(title).bind(library).bind(&found.path);
                add.execute(&mut *db).await?;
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
        // Another file at the same place is most often a better copy.
        follow_name(&mut db, library, &file, found, before, leaving, now).await?;
    }
    titles::follow_files(&mut db, library, now).await?;
    if has_news {
        jobs::want(&mut *db, tmdb::JOB).await?;
    }
    db.commit().await?;
    if has_news {
        app.jobs.start_wanted(tmdb::JOB);
        app.live.titles_changed();
    }
    Ok(has_news)
}

/// The title that a file with this name belongs to. Makes it if there is none. Never one that is another film by the
/// ID in the name.
async fn title_for(
    db: &mut SqliteConnection,
    library: &str,
    found: &Found,
    now: i64,
) -> sqlx::Result<String> {
    if let Some(title) = title_with_name(db, library, found).await? {
        if let Some(id) = found.name.tmdb_id {
            // The files before this one didn't say it.
            sqlx::query(
                "UPDATE titles SET tmdb_id = ?, tmdb_at = NULL
                 WHERE id = ? AND match <> 'matched' AND tmdb_id IS NULL",
            )
            .bind(id)
            .bind(&title)
            .execute(&mut *db)
            .await?;
        }
        return Ok(title);
    }
    let id = add_title(db, library, found, now).await?;
    if found.name.tmdb_id.is_some() {
        set_apart(db, library, &found.key, now).await?;
    }
    Ok(id)
}

async fn add_title(
    db: &mut SqliteConnection,
    library: &str,
    found: &Found,
    now: i64,
) -> sqlx::Result<String> {
    let id = db::random_id();
    sqlx::query(
        "INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
         VALUES (?, ?, '', '', '', '', ?)",
    )
    .bind(&id)
    .bind(library)
    .bind(now)
    .execute(&mut *db)
    .await?;
    name_title(db, &id, found).await?;
    Ok(id)
}

/// The title with the key of this file, and with the ID that is in its name, if one is. When only one of the two has
/// an ID they are the same film, but not when several titles have that key: nobody knows which of them it is then.
async fn title_with_name(
    db: &mut SqliteConnection,
    library: &str,
    found: &Found,
) -> sqlx::Result<Option<String>> {
    let titles: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT id, tmdb_id FROM titles WHERE library_id = ? AND key = ? ORDER BY added_at, id",
    )
    .bind(library)
    .bind(&found.key)
    .fetch_all(db)
    .await?;
    let told = found.name.tmdb_id;
    let same = titles.iter().find(|(_, id)| *id == told);
    let only = match &titles[..] {
        [only] if told.is_none() || only.1.is_none() => Some(only),
        _ => None,
    };
    Ok(same.or(only).map(|(title, _)| title.clone()))
}

/// Now there are two films with this key, told apart by the IDs in the names of their files. A file without one was
/// put with the first only because of its name, and can be either: it gets a title of its own, or it could have the
/// age rating of the wrong film. So it doesn't matter which file is found first.
async fn set_apart(
    db: &mut SqliteConnection,
    library: &str,
    key: &str,
    now: i64,
) -> sqlx::Result<()> {
    let files: Vec<(String, String, Option<i64>, String, String)> = sqlx::query_as(
        "SELECT f.id, t.id, t.tmdb_id, f.folder, f.path FROM titles t JOIN files f ON f.title_id = t.id
         WHERE t.library_id = ? AND t.key = ? ORDER BY f.path",
    )
    .bind(library)
    .bind(key)
    .fetch_all(&mut *db)
    .await?;
    let (mut told, mut untold) = (HashSet::new(), Vec::new());
    for (file, title, title_id, folder, path) in files {
        let Some(found) = by_own_name(folder, path) else {
            continue;
        };
        if found.name.tmdb_id.is_none() {
            // With another key it isn't here by its name: TMDb said that it is this film.
            if found.key == key {
                untold.push((file, title, found));
            }
        } else if found.name.tmdb_id == title_id {
            told.insert(title);
        }
    }
    // A title that has its ID from a search has it by the name alone, and that was sure.
    untold.retain(|(_, title, _)| told.contains(title));
    for (file, _, found) in untold {
        let title = match title_with_name(db, library, &found).await? {
            Some(title) => title,
            None => add_title(db, library, &found, now).await?,
        };
        move_file(db, &file, &title).await?;
    }
    Ok(())
}

/// Puts a file in another title. Whoever is watching it goes on.
async fn move_file(db: &mut SqliteConnection, file: &str, to: &str) -> sqlx::Result<()> {
    for query in [
        // What isn't from TMDb can be a picture from this file.
        "UPDATE titles SET poster = NULL, backdrop = NULL
         WHERE id <> ?1 AND id = (SELECT title_id FROM files WHERE id = ?2) AND match <> 'matched'",
        "UPDATE files SET title_id = ?1 WHERE id = ?2",
        "UPDATE playbacks SET title_id = ?1 WHERE file_id = ?2",
    ] {
        sqlx::query(query)
            .bind(to)
            .bind(file)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// Gives a title the name of its file back, when it isn't the film any more that TMDb said. Files of it whose names
/// say something else were only in it because of that, and go.
pub async fn name_by_files(db: &mut SqliteConnection, title: &str, now: i64) -> sqlx::Result<()> {
    let files: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT id, library_id, folder, path FROM files WHERE title_id = ?
         ORDER BY missing_since IS NOT NULL, path",
    )
    .bind(title)
    .fetch_all(&mut *db)
    .await?;
    let mut first: Option<Found> = None;
    for (file, library, folder, path) in files {
        let Some(found) = by_own_name(folder, path) else {
            continue;
        };
        let Some(first) = &first else {
            name_title(db, title, &found).await?;
            first = Some(found);
            continue;
        };
        let told = found.name.tmdb_id;
        if found.key != first.key || (told.is_some() && told != first.name.tmdb_id) {
            let to = title_for(db, &library, &found, now).await?;
            move_file(db, &file, &to).await?;
            titles::follow_files(db, &library, now).await?;
        }
    }
    Ok(())
}

/// Gives a title its name from the file. What it had from TMDb was about another name, so maybe about another
/// film: none of that may stay, and an age rating least of all.
async fn name_title(db: &mut SqliteConnection, id: &str, found: &Found) -> sqlx::Result<()> {
    let Name {
        name,
        year,
        part,
        tmdb_id,
    } = &found.name;
    sqlx::query(
        "UPDATE titles SET name = ?, sort_name = ?, search_name = ?, year = ?, part = ?, tmdb_id = ?, key = ?,
             match = 'none', tmdb_at = NULL, tmdb_got_at = NULL, age_rating = NULL, description = NULL, runtime_ms = NULL,
             poster = NULL, backdrop = NULL
         WHERE id = ?",
    )
    .bind(name)
    .bind(sort_name(name, *part))
    .bind(fold(name))
    .bind(year)
    .bind(part)
    .bind(tmdb_id)
    .bind(&found.key)
    .bind(id)
    .execute(db)
    .await
    .map(drop)
}

/// What the name of a file and its folder say, whatever else is there.
fn own_name(folder: &str, path: &str) -> Option<Name> {
    let path = Path::new(path);
    let below = path.strip_prefix(folder).unwrap_or(path);
    names::read(&[below], OffsetDateTime::now_utc().year()).remove(0)
}

/// A file as a look finds it that sees nothing else.
fn by_own_name(folder: String, path: String) -> Option<Found> {
    let name = own_name(&folder, &path)?;
    Some(Found {
        key: key(&name, &path),
        folder,
        path,
        size: 0,
        modified_at: 0,
        name,
    })
}

#[derive(FromRow)]
struct TitleOfFile {
    id: String,
    name: String,
    year: Option<i32>,
    part: Option<u8>,
    tmdb_id: Option<i64>,
    key: String,
    is_matched: bool,
}

/// After a file got another name: its title gets that name too, or the file goes to the title that has it.
/// `before`: what its own name said until now, if it isn't new. If it still says that, and only its folder or what is
/// beside it changed, it is still the film that TMDb knows, also when that is one with another name.
async fn follow_name(
    db: &mut SqliteConnection,
    library: &str,
    file: &str,
    found: &Found,
    before: Option<Name>,
    leaving: &mut Leaving,
    now: i64,
) -> sqlx::Result<()> {
    leaving.remove(file);
    let title: Option<TitleOfFile> = sqlx::query_as(
        "SELECT t.id, t.name, t.year, t.part, t.tmdb_id, t.key, t.match = 'matched' AS is_matched
         FROM files f JOIN titles t ON t.id = f.title_id WHERE f.id = ?",
    )
    .bind(file)
    .fetch_optional(&mut *db)
    .await?;
    let Some(title) = title else { return Ok(()) };
    let name = &found.name;
    // Asked now, and not when the look began: TMDb can have answered since.
    let stays = title.is_matched && before == own_name(&found.folder, &found.path);
    // Someone wrote it in the name to say which film it is. If they did before, TMDb has no such film.
    let is_told = !stays && name.tmdb_id.is_some() && name.tmdb_id != title.tmdb_id;
    let mut others: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, folder, path FROM files WHERE title_id = ? AND missing_since IS NULL",
    )
    .bind(&title.id)
    .fetch_all(&mut *db)
    .await?;
    others.retain(|(other, ..)| other != file && !leaving.contains(other));
    // They took out the ID that the title has from it: it was a mistake, unless a copy still says it.
    let told_before = before.and_then(|before| before.tmdb_id);
    let is_untold = name.tmdb_id.is_none()
        && told_before.is_some()
        && told_before == title.tmdb_id
        && !others.iter().any(|(_, folder, path)| {
            own_name(folder, path).is_some_and(|name| name.tmdb_id == told_before)
        });
    let other = title_with_name(db, library, found).await?;
    let has_other_title = other.is_some_and(|other| other != title.id);
    let is_same_key = title.key == found.key;
    if (is_told || is_untold || !is_same_key)
        && (has_other_title || !(is_untold || others.is_empty()))
    {
        if stays {
            return Ok(());
        }
        let other = title_for(db, library, found, now).await?;
        return move_file(db, file, &other).await;
    }
    if is_untold {
        return name_by_files(db, &title.id, now).await;
    }
    // Often it now has the name that TMDb gave it, or only its folder has another one, or its letters.
    let is_same =
        fold(&title.name) == fold(&name.name) && (title.year, title.part) == (name.year, name.part);
    if is_told || !(is_same || is_same_key || stays) {
        return name_title(db, &title.id, found).await;
    }
    sqlx::query(
        "UPDATE titles SET key = ?1, name = iif(match = 'matched', name, ?2),
             sort_name = iif(match = 'matched', sort_name, ?3),
             search_name = iif(match = 'matched', search_name, ?4)
         WHERE id = ?5",
    )
    .bind(&found.key)
    .bind(&name.name)
    .bind(sort_name(&name.name, name.part))
    .bind(fold(&name.name))
    .bind(&title.id)
    .execute(db)
    .await
    .map(drop)
}

/// Saves what is gone, and forgets what was gone for long.
async fn finish(app: &App, library: &str, plan: &Plan, has_news: bool) -> Result<()> {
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
             AND (id, path) IN (SELECT value ->> 0, value ->> 1 FROM json_each(?3))
             AND folder NOT IN (SELECT value FROM json_each(?4))",
    )
    .bind(now)
    .bind(library)
    .bind(types::Json(&plan.gone))
    .bind(types::Json(&away))
    .execute(&mut *db)
    .await?;
    titles::follow_files(&mut db, library, now).await?;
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
        app.jobs.start_wanted(pictures::JOB);
    }
    if gone.rows_affected() > 0 || !away.is_empty() {
        app.live.titles_changed();
    }
    if !away.is_empty() {
        app.self_check.look(app).await;
    }
    if forgotten > 0 {
        tracing::info!(
            forgotten,
            "forgot films and files that were gone for 90 days"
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
        // Nothing fills a library for series.
        home.sql("DELETE FROM titles; UPDATE libraries SET kind = 'series'")
            .await;
        look_through_all(home.server.app.clone()).await.unwrap();
        assert_eq!(home.films().await, [""; 0]);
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

        // A better copy with another name, beside it and then in its place.
        home.add("films/The.Matrix.1999.2160p.mkv", b"the matrix, larger");
        home.look().await;
        assert_eq!(home.one().await.0, id);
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

        // What is beside a file can change its name too, as long as nothing is known about the film.
        for folder in ["Best (1999)", "Known (2001)"] {
            home.add(&format!("{folder}/one.mkv"), folder.as_bytes());
        }
        home.look().await;
        for name in ["Best 1999", "Known 2001"] {
            assert!(home.films().await.contains(&name.to_owned()));
        }
        home.sql(
            "UPDATE titles SET match = 'matched', tmdb_id = 1, age_rating = 6 WHERE year = 2001",
        )
        .await;
        for folder in ["Best (1999)", "Known (2001)"] {
            home.add(&format!("{folder}/two.mkv"), b"two");
        }
        // Also when there is another copy in its place.
        home.add("Known (2001)/one.mkv", b"a better one");
        home.look().await;
        let expected = [
            "Alien 1979",
            "Aliens 1986",
            "Known 2001",
            "one",
            "two",
            "two",
        ];
        assert_eq!(home.films().await, expected);
        let known = "SELECT name FROM titles WHERE match = 'matched' AND age_rating = 6";
        assert_eq!(home.list(known).await, ["Known"]);
    }

    /// Two films can have the same name and year. Whichever is found first, neither may get what is known about the
    /// other, and a file that doesn't say which one it is belongs to neither.
    #[tokio::test]
    async fn files_with_different_ids_in_their_names_are_never_one_film() {
        let home = Home::new().await;
        const FILMS: &str = "SELECT group_concat(name, ' + ') FROM (
                 SELECT title_id, replace(path, folder || '/', '') || ifnull(' = ' || tmdb_id, '') AS name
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
                "UPDATE titles SET match = 'none', age_rating = NULL, poster = 'v1'",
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
        let found = by_own_name(folder, path).unwrap();
        let looked = look_at(&home.server.app, &home.library, 0, found, None).await;
        assert!(matches!(looked, Looked::CantTell));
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
