//! Films: who may see one, the lists and pages of them, their pictures, and opening their files.

use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

use axum::{
    Json,
    extract::{Query, State},
    http::header::{CACHE_CONTROL, CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection, types};
use tokio::task::spawn_blocking;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::wrong_input,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, QueryErrors},
    backup::open_plain,
    decide::{Device, Way, decide},
    pick,
    probe::Tracks,
    progress::{self, Progress},
    sessions::{OrKey, SignedIn, Viewer},
};

const PAGE: u32 = 100;
const LONGEST_PAGE: u32 = 200;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(one))
        .routes(routes!(poster))
        .routes(routes!(backdrop))
}

/// Reads titles that a person may see, and no others: `?1` is their ID. The one place that says who may see
/// what, so every query for a person starts with it. Takes what comes after, such as `AND t.id = ?2`.
macro_rules! select_titles {
    ($rest:literal) => {
        select_titles!("t.missing_since IS NULL", $rest)
    };
    ($is_there:literal, $rest:literal) => {
        concat!(
            "SELECT t.* FROM titles t WHERE ",
            $is_there,
            " AND EXISTS (
                 SELECT 1 FROM accounts a WHERE a.id = ?1
                 AND (a.role = 'admin' OR (a.id, t.library_id) IN (SELECT * FROM account_libraries))
                 -- Without a rating nobody knows, so not for someone with a cap: NULL is no yes.
                 AND (a.rating_cap IS NULL OR t.age_rating <= a.rating_cap)) ",
            $rest
        )
    };
}
pub(crate) use select_titles;

#[derive(FromRow)]
pub struct Title {
    pub id: String,
    pub library_id: String,
    pub name: String,
    sort_name: String,
    part: Option<u8>,
    year: Option<i32>,
    age_rating: Option<u8>,
    description: Option<String>,
    runtime_ms: Option<i64>,
    #[sqlx(rename = "match")]
    is_match: Match,
    poster: Option<String>,
    backdrop: Option<String>,
}

/// The title, if this person may see it.
pub async fn find(
    db: &mut SqliteConnection,
    person: &str,
    id: &str,
) -> sqlx::Result<Option<Title>> {
    sqlx::query_as(select_titles!("AND t.id = ?2"))
        .bind(person)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Whether this person may see a title whose files are all gone right now. Only for what goes on once they are
/// back: everyone else gets the answer for one that isn't there.
pub async fn is_away(db: &mut SqliteConnection, person: &str, id: &str) -> sqlx::Result<bool> {
    let title: Option<Title> = sqlx::query_as(select_titles!(
        "t.missing_since IS NOT NULL",
        "AND t.id = ?2"
    ))
    .bind(person)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(title.is_some())
}

/// The same for one that is hidden, or the answer would tell that it is there.
pub fn no_title() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such title in your libraries.")
}

/// What is known about a film.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = TitleMatch)]
pub enum Match {
    /// Nothing was found, or the server didn't ask yet. The name comes from the file.
    None,
    /// Something was found that may be another film, so the name comes from the file.
    Unsure,
    Matched,
}

/// Whether it can be played right now. The best that any of its files can do comes first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CanPlay {
    Yes,
    /// It has to be converted, and the server has no FFmpeg that can.
    NeedsFfmpeg,
    /// Its folder can't be reached, or an admin has to confirm it.
    Offline,
    /// The server can't read what is in it.
    Broken,
}

/// A file of a title that wasn't gone at the last look.
#[derive(Clone, FromRow)]
pub struct TitleFile {
    pub id: String,
    pub title_id: String,
    pub library_id: String,
    pub path: String,
    /// With `modified_at`: which version of the file all of this is about.
    pub size: i64,
    pub modified_at: i64,
    pub container: Option<String>,
    pub duration_ms: Option<i64>,
    tracks: Option<String>,
    pub is_broken: bool,
    /// Its folder is confirmed, and was there at the last look.
    pub is_ready: bool,
}

impl TitleFile {
    /// Another one once something else is in the file.
    pub fn version(&self) -> String {
        format!("{:x}.{:x}", self.size, self.modified_at)
    }

    pub fn tracks(&self) -> Tracks {
        Tracks::read(self.tracks.as_deref())
    }

    /// How it is played with the sound for someone without a language.
    fn way(&self) -> Way {
        let (tracks, container) = (self.tracks(), self.container.as_deref());
        let sound = pick::sound(&tracks, None);
        let container = container.unwrap_or_default();
        decide(&tracks, sound, container, Device::AnyBrowser).0
    }

    fn can_play(&self, has_ffmpeg: bool) -> CanPlay {
        if self.is_broken {
            CanPlay::Broken
        } else if !self.is_ready {
            CanPlay::Offline
        } else if has_ffmpeg || self.way() == Way::AsIs {
            CanPlay::Yes
        } else {
            CanPlay::NeedsFfmpeg
        }
    }
}

pub async fn files_of(db: &mut SqliteConnection, titles: &[&str]) -> sqlx::Result<Vec<TitleFile>> {
    sqlx::query_as(
        "SELECT id, title_id, library_id, path, size, modified_at, container, duration_ms, tracks, broken IS NOT NULL AS is_broken,
             (library_id, folder) IN (SELECT library_id, path FROM library_folders
                 WHERE confirmed AND offline_since IS NULL) AS is_ready
         FROM files WHERE missing_since IS NULL AND title_id IN (SELECT value FROM json_each(?))
         ORDER BY path",
    )
    .bind(types::Json(titles))
    .fetch_all(db)
    .await
}

fn can_play<'a>(files: impl Iterator<Item = &'a TitleFile>, has_ffmpeg: bool) -> CanPlay {
    files
        .map(|file| file.can_play(has_ffmpeg))
        .min()
        .unwrap_or(CanPlay::Offline)
}

/// The file that plays best: the cheapest way, then the largest picture up to 1080p. Otherwise why none does.
///
/// It is the same whatever sound someone wants, because an app names a sound by its number in this file.
// ponytail: so a language that only another file of the film has is never heard.
pub fn choose(files: Vec<TitleFile>, has_ffmpeg: bool) -> Result<TitleFile, CanPlay> {
    let found = can_play(files.iter(), has_ffmpeg);
    let playable = files
        .into_iter()
        .filter(|file| file.can_play(has_ffmpeg) == CanPlay::Yes);
    playable
        .min_by_key(|file| {
            let (width, height) = file
                .tracks()
                .video
                .map_or((0, 0), |is| (is.width, is.height));
            let size = u64::from(width) * u64::from(height);
            let is_larger = width > 1920 || height > 1920 || size > 1920 * 1080;
            // Of those above it, the smallest is the least work.
            let size = if is_larger { size } else { u64::MAX - size };
            (file.way(), is_larger, size)
        })
        .ok_or(found)
}

/// How long the film is that `choose` takes, or the longest when none can be played right now.
pub fn length(files: Vec<TitleFile>, has_ffmpeg: bool) -> Option<i64> {
    let longest = files.iter().filter_map(|file| file.duration_ms).max();
    choose(files, has_ffmpeg).map_or(longest, |file| file.duration_ms)
}

/// A title is there as long as one of its files is. After files came or went, call `group` in `scan.rs` and not this.
pub async fn follow_files(db: &mut SqliteConnection, library: &str, now: i64) -> sqlx::Result<()> {
    sqlx::query(
        "WITH here AS (SELECT title_id FROM files WHERE library_id = ?1 AND missing_since IS NULL)
         UPDATE titles SET missing_since = iif(id IN here, NULL, ?2)
         WHERE library_id = ?1 AND (id IN here) = (missing_since IS NOT NULL)",
    )
    .bind(library)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

/// Opens the file of a title. The one way to do that, because `files.path` can come from a backup that anyone
/// made, and whoever may write in a media folder can put a link there. An error unless it is a plain file inside
/// a confirmed folder of this library, and not in a folder of the server itself. Another program gets this file
/// as its standard input, and `/proc/self/fd/0` as its name: the path can lead elsewhere by then.
pub async fn open_path(app: &App, library: &str, path: &str) -> sqlx::Result<io::Result<File>> {
    let folders: Vec<String> =
        sqlx::query_scalar("SELECT path FROM library_folders WHERE library_id = ? AND confirmed")
            .bind(library)
            .fetch_all(&app.db)
            .await?;
    let own = app.restores.settings.folders.own();
    let path = PathBuf::from(path);
    // A disk can take any time to answer.
    let opened = spawn_blocking(move || {
        let file = open_plain(&path)?;
        // Of what was opened, with every link followed. The path could lead to another file by now.
        let real = fs::read_link(open_as_path(&file))?;
        let is_in = |folder: &String| real.starts_with(folder);
        if !folders.iter().any(is_in) || own.iter().any(|own| real.starts_with(own)) {
            let error = "it is not in a confirmed folder of its library";
            return Err(io::Error::new(ErrorKind::InvalidInput, error));
        }
        Ok(file)
    });
    Ok(opened.await.map_err(io::Error::other).flatten())
}

/// As `open_path`, for a file that was read from the database a while ago. An error if it is of another title by
/// now, or has something else in it: another film can be at its path since the last look.
pub async fn open_again(app: &App, file: &TitleFile) -> sqlx::Result<io::Result<File>> {
    let path: Option<String> = sqlx::query_scalar(
        "SELECT path FROM files
         WHERE id = ? AND title_id = ? AND size = ? AND modified_at = ? AND missing_since IS NULL",
    )
    .bind(&file.id)
    .bind(&file.title_id)
    .bind(file.size)
    .bind(file.modified_at)
    .fetch_optional(&app.db)
    .await?;
    match path {
        Some(path) => open_path(app, &file.library_id, &path).await,
        None => Ok(Err(io::Error::new(
            ErrorKind::NotFound,
            "it was removed, or changed since",
        ))),
    }
}

/// A path that leads to this open file and no other, for as long as it is open.
pub fn open_as_path(file: &File) -> PathBuf {
    format!("/proc/self/fd/{}", file.as_raw_fd()).into()
}

/// What titles are sorted by: lower case, without accents, punctuation and a leading article, and with numbers
/// so that 2 comes before 10. Then the part of a film that comes in parts.
pub fn sort_name(name: &str, part: Option<u8>) -> String {
    let name = name.trim().to_lowercase();
    let articles = ["the ", "a ", "an "];
    let rest = articles.iter().find_map(|is| name.strip_prefix(is));
    let rest = rest.unwrap_or(&name);
    let folded = fold(rest);
    // A name can be nothing but signs.
    let text = if folded.is_empty() { rest } else { &folded };
    let mut sorted = String::new();
    let is_digit = |c: char| c.is_ascii_digit();
    let mut left = text;
    while let Some(at) = left.find(is_digit) {
        let (before, number) = left.split_at(at);
        let end = number.find(|c| !is_digit(c)).unwrap_or(number.len());
        let digits = number[..end].trim_start_matches('0');
        sorted += &format!("{before}{:02}{digits}", digits.len());
        left = &number[end..];
    }
    // A sign that comes before the space, so that all parts come before a longer name.
    let part = part.map_or_else(String::new, |part| format!("\t{part:02}"));
    sorted + left + &part
}

/// A name for comparing and searching: lower case, without accents and punctuation, and with one space between
/// words. Empty if there is nothing else in it.
pub fn fold(name: &str) -> String {
    // Only the accents of Latin, Greek and Cyrillic: in other scripts such signs are letters.
    let is_accent = |c: &char| ('\u{300}'..='\u{36f}').contains(c);
    let plain = name.nfkd().filter(|c| !is_accent(c)).nfc();
    let plain: String = plain.collect::<String>().to_lowercase();
    let plain = plain.replace(['\'', '\u{2019}'], "");
    let is_between = |c: char| !c.is_alphanumeric() && !is_combining_mark(c);
    let words = plain.split(is_between).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, PartialEq)]
pub enum Picture {
    Poster,
    Backdrop,
}

impl Picture {
    pub fn name(self) -> &'static str {
        match self {
            Self::Poster => "poster",
            Self::Backdrop => "backdrop",
        }
    }

    /// The widths it is kept in, in pixels.
    pub fn widths(self) -> &'static [u32] {
        match self {
            Self::Poster => &[342, 780],
            Self::Backdrop => &[1280],
        }
    }
}

/// The folder with all pictures of a title. None: that can't be the ID of one. It can come from a backup that
/// anyone made, and must not lead to another folder.
pub fn picture_folder(cache: &Path, title: &str) -> Option<PathBuf> {
    is_plain(title).then(|| cache.join("pictures").join(title))
}

/// Where a picture is kept: a JPEG, PNG or WebP, without that in its name. None: as above.
pub fn picture_file(
    cache: &Path,
    title: &str,
    picture: Picture,
    version: &str,
    width: u32,
) -> Option<PathBuf> {
    let name = format!("{}-{version}-{width}", picture.name());
    let folder = picture_folder(cache, title).filter(|_| is_plain(version));
    folder.map(|folder| folder.join(name))
}

fn is_plain(text: &str) -> bool {
    let is_plain = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    (1..=64).contains(&text.len()) && text.bytes().all(is_plain)
}

/// The kind of picture by its first bytes. None: not one that every browser shows.
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

fn address(id: &str, picture: Picture, version: Option<&String>) -> Option<String> {
    version.map(|version| format!("/v1/titles/{id}/{}/{version}", picture.name()))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Wanted {
    /// Only from this library: an ID.
    library: Option<String>,
    /// Only with all of these words in the name, or the start or a part of them. Upper case, accents and
    /// punctuation don't matter.
    search: Option<String>,
    /// The `next` of the page before.
    after: Option<String>,
    /// How many on one page.
    #[serde(default = "page")]
    #[param(minimum = 1, maximum = 200, default = 100)]
    limit: u32,
}

fn page() -> u32 {
    PAGE
}

/// A title in a list.
#[derive(Serialize, ToSchema)]
#[schema(as = TitleInList)]
pub struct Listed {
    id: String,
    name: String,
    /// The film comes in parts, and this is the title of one of them. Show it beside the name.
    part: Option<u8>,
    year: Option<i32>,
    /// What comes after the server's address. Put `?width=342` or `?width=780` behind it. None: there is no
    /// picture.
    poster: Option<String>,
    can_play: CanPlay,
}

impl Listed {
    /// `files`: those of this title.
    pub fn new(title: Title, files: &[TitleFile], has_ffmpeg: bool) -> Self {
        Self {
            can_play: can_play(files.iter(), has_ffmpeg),
            poster: address(&title.id, Picture::Poster, title.poster.as_ref()),
            id: title.id,
            name: title.name,
            part: title.part,
            year: title.year,
        }
    }
}

#[derive(Serialize, ToSchema)]
struct TitlePage {
    titles: Vec<Listed>,
    /// Send it as `after` to get the next page. None: this was the last.
    next: Option<String>,
}

/// The titles you may see, by name and part. "The", "A" and "An" at the start don't count.
///
/// Someone with a rating cap only sees titles with a rating up to it. One whose files are all gone isn't in it.
#[utoipa::path(
    get,
    path = "/titles",
    operation_id = "listTitles",
    params(Wanted),
    responses(
        (status = 200, description = "One page of them", body = TitlePage),
        (status = 422, description = "`limit` is not from 1 to 200, or `after` is not a `next`", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn list(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Query(wanted): Query<Wanted>,
) -> Result<Json<TitlePage>, Failure> {
    let limit = wanted.limit;
    if !(1..=LONGEST_PAGE).contains(&limit) {
        return Err(wrong_input("A page has 1 to 200 titles."));
    }
    let after = match &wanted.after {
        Some(after) => read_next(after)
            .ok_or_else(|| wrong_input("Send `next` as it came, or leave it out."))?,
        None => Default::default(),
    };
    let words = fold(wanted.search.as_deref().unwrap_or_default());
    let words: Vec<&str> = words.split_whitespace().collect();
    let mut db = app.db.begin().await?;
    let mut titles: Vec<Title> = sqlx::query_as(select_titles!(
        "AND (?2 IS NULL OR t.library_id = ?2)
         AND NOT EXISTS (SELECT 1 FROM json_each(?3) WHERE instr(t.search_name, value) = 0)
         AND (t.sort_name, t.id) > (?4, ?5) ORDER BY t.sort_name, t.id LIMIT ?6"
    ))
    .bind(&by.account.id)
    .bind(&wanted.library)
    .bind(types::Json(words))
    .bind(&after.0)
    .bind(&after.1)
    .bind(limit + 1)
    .fetch_all(&mut *db)
    .await?;
    let has_more = titles.len() > limit as usize;
    titles.truncate(limit as usize);
    let last = titles.last().filter(|_| has_more);
    let next = last.map(|last| next_after(&last.sort_name, &last.id));
    let ids: Vec<&str> = titles.iter().map(|title| &*title.id).collect();
    let mut files = files_of(&mut db, &ids).await?;
    files.sort_by(|a, b| a.title_id.cmp(&b.title_id));
    let has_ffmpeg = app.ffmpeg.is_found();
    let titles = titles.into_iter().map(|title| {
        let start = files.partition_point(|file| file.title_id < title.id);
        let end = files.partition_point(|file| file.title_id <= title.id);
        Listed::new(title, &files[start..end], has_ffmpeg)
    });
    let titles = titles.collect();
    Ok(Json(TitlePage { titles, next }))
}

/// Both parts, because titles can have the same name.
fn next_after(sort_name: &str, id: &str) -> String {
    let place = serde_json::to_vec(&(sort_name, id)).expect("text is always valid JSON");
    BASE64URL_NOPAD.encode(&place)
}

fn read_next(next: &str) -> Option<(String, String)> {
    let place = BASE64URL_NOPAD.decode(next.as_bytes()).ok()?;
    serde_json::from_slice(&place).ok()
}

/// Everything about one title.
#[derive(Serialize, ToSchema)]
struct TitleDetails {
    id: String,
    library_id: String,
    name: String,
    /// The film comes in parts, and this is the title of one of them. Show it beside the name.
    part: Option<u8>,
    year: Option<i32>,
    description: Option<String>,
    /// For people of this age and up. None: nobody knows, and people with a rating cap don't see it.
    #[schema(minimum = 0, maximum = 18)]
    age_rating: Option<u8>,
    /// How long it is, in milliseconds.
    runtime_ms: Option<i64>,
    /// What comes after the server's address. Put `?width=342` or `?width=780` behind it. None: there is no
    /// picture.
    poster: Option<String>,
    /// The same, with `?width=1280`.
    backdrop: Option<String>,
    can_play: CanPlay,
    r#match: Match,
    /// How far you are. None: you never started it.
    progress: Option<Progress>,
    /// For admins: the names of its files, without their folders. None for everyone else.
    file_names: Option<Vec<String>>,
}

/// One title.
#[utoipa::path(
    get,
    path = "/titles/{id}",
    operation_id = "getTitle",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The title", body = TitleDetails),
        (status = 404, description = "No such title, or you may not see it", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn one(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<TitleDetails>, Failure> {
    let mut db = app.db.begin().await?;
    let title = find(&mut db, &by.account.id, &id).await?;
    let title = title.ok_or_else(no_title)?;
    let files = files_of(&mut db, &[&title.id]).await?;
    let name = |file: &TitleFile| {
        let name = Path::new(&file.path).file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    let names = || files.iter().map(name).collect();
    let longest = files.iter().filter_map(|file| file.duration_ms).max();
    let progress = progress::find(&mut db, &by.account.id, &title.id).await?;
    let has_ffmpeg = app.ffmpeg.is_found();
    Ok(Json(TitleDetails {
        can_play: can_play(files.iter(), has_ffmpeg),
        file_names: by.account.is_admin().then(names),
        poster: address(&title.id, Picture::Poster, title.poster.as_ref()),
        backdrop: address(&title.id, Picture::Backdrop, title.backdrop.as_ref()),
        id: title.id,
        library_id: title.library_id,
        name: title.name,
        part: title.part,
        year: title.year,
        description: title.description,
        age_rating: title.age_rating,
        runtime_ms: title.runtime_ms.or(longest),
        r#match: title.is_match,
        progress: progress.map(|is| is.in_file(length(files, has_ffmpeg))),
    }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Size {
    /// In pixels. A poster has 342 and 780, a backdrop 1280.
    width: u32,
}

/// The poster of a title, at the address that came with the title. It never changes, so keep it.
///
/// On a household's device it takes no `Rustfin-Switch-Number`, because a page can't send one with a picture. It
/// goes by who is watching right now, and doesn't count as use.
#[utoipa::path(
    get,
    path = "/titles/{id}/poster/{version}",
    operation_id = "getPoster",
    params(("id" = String, Path), ("version" = String, Path), Size),
    responses(
        (status = 200, description = "The picture", content(
            (Vec<u8> = "image/jpeg"), (Vec<u8> = "image/png"), (Vec<u8> = "image/webp")
        )),
        (status = 404, description = "No such title or picture, or you may not see it", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn poster(
    Viewer(by): Viewer,
    State(app): State<App>,
    Id(place): Id<(String, String)>,
    Query(size): Query<Size>,
) -> Result<Response, Failure> {
    send(&app, &by, place, Picture::Poster, size.width).await
}

/// The wide picture behind a title. Everything else is as with `getPoster`.
#[utoipa::path(
    get,
    path = "/titles/{id}/backdrop/{version}",
    operation_id = "getBackdrop",
    params(("id" = String, Path), ("version" = String, Path), Size),
    responses(
        (status = 200, description = "The picture", content(
            (Vec<u8> = "image/jpeg"), (Vec<u8> = "image/png"), (Vec<u8> = "image/webp")
        )),
        (status = 404, description = "No such title or picture, or you may not see it", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn backdrop(
    Viewer(by): Viewer,
    State(app): State<App>,
    Id(place): Id<(String, String)>,
    Query(size): Query<Size>,
) -> Result<Response, Failure> {
    send(&app, &by, place, Picture::Backdrop, size.width).await
}

async fn send(
    app: &App,
    by: &SignedIn,
    (id, version): (String, String),
    picture: Picture,
    width: u32,
) -> Result<Response, Failure> {
    let title = find(&mut *app.db.acquire().await?, &by.account.id, &id).await?;
    let title = title.ok_or_else(no_title)?;
    let is_now = match picture {
        Picture::Poster => title.poster,
        Picture::Backdrop => title.backdrop,
    };
    let cache = &app.restores.settings.folders.cache;
    let file = (is_now.as_ref() == Some(&version) && picture.widths().contains(&width))
        .then(|| picture_file(cache, &title.id, picture, &version, width))
        .flatten();
    let read = spawn_blocking(move || fs::read(file?).ok()).await;
    let bytes = read.ok().flatten().unwrap_or_default();
    let Some(kind) = picture_type(&bytes) else {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no such picture."));
    };
    let headers = [
        (CONTENT_TYPE, kind),
        // Another picture has another address. Only for this browser, because others may not see it. It stays there
        // after another profile is opened: whoever may not see the title never gets the address, and without this the
        // wall would load every poster again at each visit.
        (CACHE_CONTROL, "private, max-age=31536000, immutable"),
    ];
    Ok((headers, bytes).into_response())
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::symlink, process::Command, time::Duration};

    use serde_json::{Value, json};

    use super::*;
    use crate::testing::{Film, PASSWORD, TestServer};

    const JPEG: &[u8] = b"\xff\xd8\xff a picture";

    /// Gives a title a poster and a backdrop, with the version `v1`.
    async fn add_pictures(server: &TestServer, title: &str) {
        let cache = &server.app.restores.settings.folders.cache;
        fs::create_dir_all(picture_folder(cache, title).unwrap()).unwrap();
        for picture in [Picture::Poster, Picture::Backdrop] {
            for width in picture.widths() {
                let file = picture_file(cache, title, picture, "v1", *width).unwrap();
                fs::write(file, JPEG).unwrap();
            }
        }
        let set = sqlx::query("UPDATE titles SET poster = 'v1', backdrop = 'v1' WHERE id = ?");
        set.bind(title).execute(&server.app.db).await.unwrap();
    }

    fn names(page: &Value) -> Vec<&str> {
        let is_started = page.as_array();
        let titles = is_started.or(page["titles"].as_array()).unwrap().iter();
        titles
            .map(|title| title.get("title").unwrap_or(title))
            .map(|title| title["name"].as_str().unwrap())
            .collect()
    }

    /// A new route with a title in it goes in here.
    const ROUTES: [&str; 5] = [
        "GET /v1/titles/{id}",
        "GET /v1/titles/{id}/poster/v1?width=342",
        "GET /v1/titles/{id}/backdrop/v1?width=1280",
        "POST /v1/me/playback",
        "PUT /v1/titles/{id}/watched",
    ];
    /// And a new list here.
    const LISTS: [&str; 4] = [
        "GET /v1/titles",
        "GET /v1/titles?search=film",
        "GET /v1/titles?library={library}",
        "GET /v1/me/continue",
    ];

    #[tokio::test]
    async fn a_hidden_title_is_hidden_on_every_route_like_one_that_isnt_there() {
        let description: Value = serde_json::from_str(crate::api::openapi()).unwrap();
        for path in description["paths"].as_object().unwrap().keys() {
            let path = path.replace("{version}", "v1");
            let is_tested = |route: &&str| {
                let (_, tested) = route.split_once(' ').unwrap();
                tested.split('?').next() == Some(&path)
            };
            let is_listed = ROUTES.iter().chain(&LISTS).any(is_tested);
            assert!(!path.contains("/titles") || is_listed, "{path} isn't here");
        }

        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let others = server.add_library(&admin, "Others").await;
        for (library, id, rating) in [
            (&films, "film-6", Some(6)),
            (&films, "film-12", Some(12)),
            (&films, "film-unrated", None),
            (&films, "film-gone", Some(0)),
            (&others, "film-elsewhere", Some(0)),
        ] {
            server.add_title(library, id, rating, b"film").await;
            add_pictures(&server, id).await;
        }
        let gone = "UPDATE titles SET missing_since = 1 WHERE id = 'film-gone'";
        sqlx::query(gone).execute(&server.app.db).await.unwrap();
        let mut people = vec![(
            admin.clone(),
            vec!["film-12", "film-6", "film-elsewhere", "film-unrated"],
        )];
        for (name, rights, sees) in [
            (
                "sam",
                json!({"libraries": [films], "rating_cap": 6}),
                vec!["film-6"],
            ),
            (
                "robin",
                json!({"libraries": [films]}),
                vec!["film-12", "film-6", "film-unrated"],
            ),
            ("nobody", json!({}), vec![]),
        ] {
            let id = server.add(&admin, name, "regular").await;
            server.change(&admin, &id, rights).await;
            let token = server.sign_in(name, PASSWORD).await;
            let (key, _) = server.add_key(&token).await;
            people.push((token, sees.clone()));
            people.push((key, sees));
        }
        for (token, mut sees) in people {
            for title in [
                "film-6",
                "film-12",
                "film-unrated",
                "film-gone",
                "film-elsewhere",
            ] {
                for route in ROUTES {
                    let ask = async |id: &str| {
                        let body = match route {
                            "POST /v1/me/playback" => json!({"title_id": id}),
                            "PUT /v1/titles/{id}/watched" => json!({"is_watched": true}),
                            _ => Value::Null,
                        };
                        let answer = server.ask(&token, &route.replace("{id}", id), body).await;
                        (answer.status, answer.body)
                    };
                    let answer = ask(title).await;
                    if sees.contains(&title) {
                        assert!(answer.0 < 300, "{route} {title}: {}", answer.1);
                    } else {
                        assert_eq!(answer.0, 404, "{route} {title}");
                        assert_eq!(answer, ask("none").await, "{route} {title}");
                    }
                }
            }
            // Everyone is in every film, also from before they lost it.
            let started = "INSERT OR REPLACE INTO progress SELECT a.id, t.id, 60000, 0, 1 FROM accounts a, titles t";
            sqlx::query(started).execute(&server.app.db).await.unwrap();
            for route in LISTS {
                let in_one = route.contains("{library}");
                let what = route.replace("{library}", &films);
                let page = server.ask(&token, &what, Value::Null).await.body;
                let mut found = names(&page);
                let mut expected = sees.clone();
                expected.retain(|title| !in_one || *title != "film-elsewhere");
                found.sort_unstable();
                expected.sort_unstable();
                assert_eq!(found, expected, "{route}");
            }
            // The library of others stays empty, and says nothing more.
            sees.retain(|title| *title == "film-elsewhere");
            let what = format!("GET /v1/titles?library={others}");
            let page = server.ask(&token, &what, Value::Null).await;
            assert_eq!((page.status, names(&page.body)), (200, sees));
        }
    }

    #[tokio::test]
    async fn a_picture_needs_no_number_but_goes_by_who_is_watching_now() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        for (id, rating) in [("mild", 6), ("wild", 18)] {
            server.add_title(&films, id, Some(rating), b"film").await;
            add_pictures(&server, id).await;
        }
        let home = server.add_household(&admin, "home").await;
        let sam = server.add(&admin, "sam", "regular").await;
        let rights = json!({"household_id": home, "libraries": [films], "rating_cap": 6});
        server.change(&admin, &sam, rights).await;
        let mut tv = server.tv("home").await;
        let status = async |token: &str, title: &str| {
            let what = format!("GET /v1/titles/{title}/poster/v1?width=342");
            server.ask(token, &what, Value::Null).await.status
        };
        assert_eq!(status(&tv.token, "mild").await, 403);
        assert_eq!(server.switch(&mut tv, &sam, json!({})).await.status, 200);
        assert_eq!(status(&tv.token, "mild").await, 200);
        assert_eq!(status(&tv.token, "wild").await, 404);

        // A page that nobody closed doesn't keep a profile open.
        let home = server.add_household(&admin, "cabin").await;
        let robin = server.add(&admin, "robin", "regular").await;
        let rights = json!({"household_id": home, "libraries": [films]});
        server.change(&admin, &robin, rights).await;
        let mut tv = server.tv("cabin").await;
        let password = json!({"password": PASSWORD});
        assert_eq!(server.switch(&mut tv, &robin, password).await.status, 200);
        for expected in [200, 403] {
            server.app.clock.move_on(Duration::from_secs(130 * 60));
            assert_eq!(status(&tv.token, "wild").await, expected, "{expected}");
        }

        // The one before, which nobody removed yet.
        let cache = &server.app.restores.settings.folders.cache;
        let old = picture_file(cache, "mild", Picture::Poster, "v0", 342).unwrap();
        fs::write(old, JPEG).unwrap();
        let poster = "GET /v1/titles/mild/poster/v1?width=780";
        let answer = server.ask(&admin, poster, Value::Null).await;
        assert_eq!(answer.headers["content-type"], "image/jpeg");
        assert_eq!(
            answer.headers["cache-control"],
            "private, max-age=31536000, immutable"
        );
        for (what, expected) in [
            ("poster/v1?width=1280", 404),
            ("backdrop/v1?width=342", 404),
            ("poster/v0?width=342", 404),
            ("poster/v1", 400),
        ] {
            let what = format!("GET /v1/titles/mild/{what}");
            assert_eq!(
                server.ask(&admin, &what, Value::Null).await.status,
                expected,
                "{what}"
            );
        }
        // As a backup can have them.
        let cache = Path::new("/cache");
        assert!(picture_folder(cache, "../..").is_none());
        assert!(picture_file(cache, "mild", Picture::Poster, "/../../x", 342).is_none());
    }

    #[tokio::test]
    async fn pages_have_every_title_once_and_in_order_also_with_equal_names() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        for id in [
            "a1",
            "a2",
            "a3",
            "a4",
            "a5",
            "Part 10",
            "The Part 2",
            "Zo\u{eb}",
            "an \u{e9}t\u{e9}",
        ] {
            server.add_title(&films, id, None, b"film").await;
        }
        let same = "UPDATE titles SET name = 'Same', sort_name = 'same' WHERE id LIKE 'a_'";
        sqlx::query(same).execute(&server.app.db).await.unwrap();
        for limit in 1..=10 {
            let (mut found, mut ids, mut after) = (Vec::new(), Vec::new(), String::new());
            loop {
                let what = format!("GET /v1/titles?limit={limit}{after}");
                let page = server.ask(&admin, &what, Value::Null).await.body;
                let titles = page["titles"].as_array().unwrap();
                assert!(titles.len() <= limit && !titles.is_empty(), "{what}");
                found.extend(names(&page).into_iter().map(str::to_owned));
                ids.extend(titles.iter().map(|title| title["id"].clone()));
                let Some(next) = page["next"].as_str() else {
                    break;
                };
                after = format!("&after={next}");
            }
            let expected = [
                "an \u{e9}t\u{e9}",
                "The Part 2",
                "Part 10",
                "Same",
                "Same",
                "Same",
                "Same",
                "Same",
                "Zo\u{eb}",
            ];
            assert_eq!(found, expected, "{limit}");
            assert_eq!(ids[3..8], ["a1", "a2", "a3", "a4", "a5"], "{limit}");
        }
        for (what, status) in [
            ("limit=0", 422),
            ("limit=201", 422),
            ("limit=x", 400),
            ("after=x", 422),
            ("other=1", 400),
        ] {
            let what = format!("GET /v1/titles?{what}");
            assert_eq!(
                server.ask(&admin, &what, Value::Null).await.status,
                status,
                "{what}"
            );
        }
        for (search, expected) in [
            ("ZOE", vec!["Zo\u{eb}"]),
            ("2+part", vec!["The Part 2"]),
            ("par%20.%20t", vec!["The Part 2", "Part 10"]),
            (
                "%25",
                names(&server.ask(&admin, "GET /v1/titles", Value::Null).await.body),
            ),
            ("nothing", vec![]),
        ] {
            let what = format!("GET /v1/titles?search={search}");
            let page = server.ask(&admin, &what, Value::Null).await.body;
            assert_eq!(names(&page), expected, "{search}");
        }
    }

    #[test]
    fn names_are_sorted_and_compared_as_people_expect() {
        for (name, sorted, folded) in [
            ("The Matrix", "matrix", "the matrix"),
            ("A.I.", "a i", "a i"),
            ("An", "an", "an"),
            ("Am\u{e9}lie", "amelie", "amelie"),
            ("Ocean\u{2019}s 11", "oceans 0211", "oceans 11"),
            ("Alien 3: 007", "alien 013 017", "alien 3 007"),
            ("???", "???", ""),
            // In these, what is above or below a letter makes it another one.
            ("\u{304c}", "\u{304c}", "\u{304c}"),
            (
                "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}",
                "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}",
                "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}",
            ),
            ("\u{d55c}\u{ad6d}", "\u{d55c}\u{ad6d}", "\u{d55c}\u{ad6d}"),
        ] {
            assert_eq!(
                (&*sort_name(name, None), &*fold(name)),
                (sorted, folded),
                "{name}"
            );
        }
        // All parts of a film, before the next film.
        let mut sorted = [
            sort_name("Alien 2", None),
            sort_name("Alien", Some(10)),
            sort_name("Alien", None),
            sort_name("The Alien", Some(2)),
        ];
        sorted.sort();
        assert_eq!(sorted, ["alien", "alien\t02", "alien\t10", "alien 012"]);
    }

    #[tokio::test]
    async fn a_film_in_parts_is_a_title_for_each() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        for (id, part) in [("b", Some(2)), ("a", Some(1)), ("c", None)] {
            server.add_title(&films, id, None, b"film").await;
            let set = "UPDATE titles SET name = 'Film', part = ?, sort_name = ? WHERE id = ?";
            let set = sqlx::query(set).bind(part).bind(sort_name("Film", part));
            set.bind(id).execute(&server.app.db).await.unwrap();
        }
        let page = server.ask(&admin, "GET /v1/titles", Value::Null).await.body;
        let titles = page["titles"].as_array().unwrap().iter();
        let titles: Vec<_> = titles
            .map(|title| json!([title["id"], title["part"]]))
            .collect();
        assert_eq!(json!(titles), json!([["c", null], ["a", 1], ["b", 2]]));
        let one = server.ask(&admin, "GET /v1/titles/b", Value::Null).await;
        assert_eq!(one.body["part"], 2);
    }

    #[tokio::test]
    async fn only_plain_files_in_a_confirmed_folder_of_the_library_are_opened() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let others = server.add_library(&admin, "Others").await;
        let (folder, elsewhere) = (
            server.folder_of(&films).await,
            server.folder_of(&others).await,
        );
        let file = |name: &str| folder.join(name);
        let outside = server.media().join("outside.mp4");
        for path in [&outside, &elsewhere.join("other.mp4"), &file("film.mp4")] {
            fs::write(path, b"film").unwrap();
        }
        fs::create_dir(file("folder.mp4")).unwrap();
        let fifo = Command::new("mkfifo").arg(file("fifo.mp4")).status();
        assert!(fifo.unwrap().success());
        let database = server.config().canonicalize().unwrap().join("rustfin.db");
        for (name, to) in [
            ("inside.mp4", &file("film.mp4")),
            ("out.mp4", &outside),
            ("deeper", &server.media()),
            ("database.mp4", &database),
            ("device.mp4", &PathBuf::from("/dev/zero")),
        ] {
            symlink(to, file(name)).unwrap();
        }
        let opens = async |path: &Path| {
            let opened = open_path(&server.app, &films, path.to_str().unwrap()).await;
            opened.unwrap().is_ok()
        };
        for (path, expected) in [
            (file("film.mp4"), true),
            (file("inside.mp4"), true),
            (file("out.mp4"), false),
            (file("deeper/outside.mp4"), false),
            (file("database.mp4"), false),
            (file("device.mp4"), false),
            (file("folder.mp4"), false),
            (file("fifo.mp4"), false),
            (file("none.mp4"), false),
            (file("../outside.mp4"), false),
            (outside.clone(), false),
            (elsewhere.join("other.mp4"), false),
            (database.clone(), false),
        ] {
            assert_eq!(opens(&path).await, expected, "{}", path.display());
        }

        // Not even in a library that goes around the server's own folders.
        let set = async |query| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        set("UPDATE library_folders SET path = '/' WHERE path LIKE '%'
                 AND library_id = (SELECT id FROM libraries WHERE name = 'Films')")
        .await;
        assert!(opens(&outside).await);
        assert!(!opens(&database).await);
        set("UPDATE library_folders SET confirmed = 0").await;
        assert!(!opens(&outside).await);
    }

    #[tokio::test]
    async fn a_file_that_is_another_one_by_now_isnt_opened_again() {
        let server = TestServer::new().await;
        let films = server.add_library(&server.admin().await, "Films").await;
        for name in ["film", "other"] {
            server.add_title(&films, name, None, b"film").await;
        }
        let mut db = server.app.db.acquire().await.unwrap();
        let file = files_of(&mut db, &["film"]).await.unwrap().remove(0);
        drop(db);
        let opens = async || open_again(&server.app, &file).await.unwrap().is_ok();
        assert!(opens().await);
        for (change, back) in [
            ("title_id = 'other'", "title_id = 'film'"),
            ("size = size + 1", "size = size - 1"),
            (
                "modified_at = modified_at + 1",
                "modified_at = modified_at - 1",
            ),
            ("missing_since = 1", "missing_since = NULL"),
        ] {
            for (change, expected) in [(change, false), (back, true)] {
                let change = format!("UPDATE files SET {change} WHERE id = 'film'");
                let change = sqlx::raw_sql(sqlx::AssertSqlSafe(change));
                change.execute(&server.app.db).await.unwrap();
                assert_eq!(opens().await, expected, "{back}");
            }
        }
    }

    /// Between the look and the opening someone puts a link where the file was.
    #[tokio::test]
    async fn a_file_that_was_swapped_for_a_link_is_not_sent() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_title(&films, "film", None, b"film").await;
        let start = json!({"title_id": "film"});
        let started = server
            .ask(&admin, "POST /v1/me/playback", start.clone())
            .await;
        let address = format!("GET {}", started.body["address"].as_str().unwrap());
        assert_eq!(
            server.ask_with(&address, Value::Null, &[]).await.status,
            200
        );

        let path = server.folder_of(&films).await.join("film.mp4");
        let open = open_path(&server.app, &films, path.to_str().unwrap()).await;
        let open = open.unwrap().unwrap();
        let outside = server.media().join("outside");
        fs::write(&outside, b"MARKED").unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&outside, &path).unwrap();
        // What was opened stays what it was.
        assert_eq!(fs::read(open_as_path(&open)).unwrap(), b"film");
        assert_eq!(
            server.ask_with(&address, Value::Null, &[]).await.status,
            404
        );
        let refused = server.ask(&admin, "POST /v1/me/playback", start).await;
        assert_eq!(
            (refused.status, &refused.body["error"]),
            (409, &json!("file_not_there"))
        );
    }

    #[tokio::test]
    async fn a_title_says_whether_it_plays_and_the_best_file_counts() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let set = async |query| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        let broken = || Film {
            broken: Some("unreadable"),
            ..Film::default()
        };
        server
            .add_film(&films, "film", None, b"film", broken())
            .await;
        let states = async || {
            let one = server
                .ask(&admin, "GET /v1/titles/film", Value::Null)
                .await
                .body;
            let list = server.ask(&admin, "GET /v1/titles", Value::Null).await.body;
            assert_eq!(one["can_play"], list["titles"][0]["can_play"]);
            let start = json!({"title_id": "film"});
            let started = server.ask(&admin, "POST /v1/me/playback", start).await.body;
            let known = ["error", "way", "kind", "reasons", "duration_ms"];
            let started = known.map(|name| started[name].clone());
            (one["can_play"].clone(), json!(started))
        };
        let refused =
            |state: &str, code: &str| (json!(state), json!([code, null, null, null, null]));
        assert_eq!(states().await, refused("broken", "file_broken"));

        // A second file, which plays.
        server.add_title(&films, "better", None, b"film").await;
        set("UPDATE files SET title_id = 'film'; DELETE FROM titles WHERE id = 'better'").await;
        let plays = (json!("yes"), json!([null, "as_is", "file", [], 6_000_000]));
        assert_eq!(states().await, plays);
        let one = server
            .ask(&admin, "GET /v1/titles/film", Value::Null)
            .await
            .body;
        assert_eq!(one["file_names"], json!(["better.mp4", "film.mp4"]));
        assert_eq!(one["runtime_ms"], 6_000_000);

        set("UPDATE library_folders SET offline_since = 1").await;
        assert_eq!(states().await, refused("offline", "file_not_there"));
        set("UPDATE library_folders SET offline_since = NULL, confirmed = 0").await;
        assert_eq!(states().await, refused("offline", "file_not_there"));
        set("UPDATE library_folders SET confirmed = 1").await;
        assert_eq!(states().await, plays);

        // For everyone else no names of files.
        let sam = server.add(&admin, "sam", "regular").await;
        server
            .change(&admin, &sam, json!({"libraries": [films]}))
            .await;
        let sam = server.sign_in("sam", PASSWORD).await;
        let one = server
            .ask(&sam, "GET /v1/titles/film", Value::Null)
            .await
            .body;
        assert_eq!(one["file_names"], Value::Null);

        let mut db = server.app.db.acquire().await.unwrap();
        for (files, expected) in [
            ([(1280, 720), (1920, 1080), (3840, 2160)], (1920, 1080)),
            ([(3840, 2160), (7680, 4320), (2560, 1440)], (2560, 1440)),
        ] {
            let mut found = files_of(&mut db, &["film"]).await.unwrap();
            let file = found.swap_remove(0);
            let sizes = files.map(|(width, height)| TitleFile {
                tracks: Some(json!({"video": {"width": width, "height": height}}).to_string()),
                id: width.to_string(),
                title_id: "film".to_owned(),
                library_id: films.clone(),
                path: file.path.clone(),
                size: 0,
                modified_at: 0,
                container: None,
                duration_ms: None,
                is_broken: false,
                is_ready: true,
            });
            let best = choose(sizes.into(), true).ok().unwrap();
            assert_eq!(best.id, expected.0.to_string());
        }
    }
}
