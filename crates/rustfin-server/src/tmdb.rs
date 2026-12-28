//! Films' names, descriptions and pictures from TMDb, and the key the owner has for it.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    fmt, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{Json, extract::State, http::StatusCode};
use futures_util::{StreamExt, stream};
use reqwest::{Client, Url, header::RETRY_AFTER, redirect::Policy};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{FromRow, SqliteConnection};
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    task::spawn_blocking,
    time::{Instant, sleep, sleep_until, timeout},
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{Change, wrong_input},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    backup::{remove_file, remove_folder},
    clock::DAY,
    db, https, jobs,
    logging::Secret,
    pictures::{self, Source},
    progress,
    ratings::{self, Release},
    scan,
    sessions::{Admin, ConfirmedAdmin},
    settings::Settings,
    titles::{Picture, fold, follow_files, picture_folder, picture_type, sort_name},
};

/// The job, for `jobs::want`.
pub const JOB: &str = "get film information";
const KEY: &str = "tmdb-key";
const SEARCH: &str = "search/movie";
const LONGEST_KEY: usize = 512;

/// Fixed, and not settings: whoever can change settings could make the server call any address, with the key.
#[cfg(not(test))]
const ADDRESSES: [&str; 2] = ["https://api.themoviedb.org/3", "https://image.tmdb.org/t/p"];
/// Nobody is there, so a test that forgets to hand in its own reaches nothing.
#[cfg(test)]
const ADDRESSES: [&str; 2] = ["http://127.0.0.1:9", "http://127.0.0.1:9"];

/// TMDb asks for no more than about 40 a second.
const BETWEEN: Duration = Duration::from_millis(25);
const AT_ONCE: usize = 4;
const WHOLE_ANSWER: Duration = Duration::from_secs(30);
/// After each of these it asks once more.
const WAITS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// When TMDb says "too many" and not for how long.
const UNTOLD: Duration = Duration::from_secs(10);
const LONGEST_TOLD: Duration = Duration::from_secs(60 * 60);
/// Someone is waiting for the answer.
const KEY_CHECK: Duration = Duration::from_secs(15);
/// One film is about 50 KB, and one with every translation there is a few times that.
const LARGEST_ANSWER: usize = 4 * 1024 * 1024;
/// A page of a search has 20 films without all that.
const LARGEST_PAGE: usize = 256 * 1024;
/// So many films in a row without an answer, and the run is over.
const MOST_FAILURES: usize = 5;

/// How often to ask again for a film that wasn't found: new ones come in every day.
const NOT_FOUND_COUNTS_FOR: i64 = 7 * DAY;
/// TMDb's terms allow 6 months, so there is a month to try.
const COUNTS_FOR: i64 = 150 * DAY;
const MAY_BE_KEPT_FOR: i64 = 180 * DAY;

const LONGEST_NAME: usize = 300;
const LONGEST_DESCRIPTION: usize = 5000;
/// Of what a search finds, so many films are looked at more closely.
const MOST_CANDIDATES: usize = 5;
/// Of the films of one year. A page has 20.
const MOST_PAGES: u32 = 3;
/// Votes at TMDb. A name without a year only counts for a film that very many people know.
const WELL_KNOWN: i64 = 1000;
/// Of several films with one name it is the one with so many times the votes of each other.
const BY_FAR: i64 = 100;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(show))
        .routes(routes!(set_key, remove_key))
}

/// What keeps the server from getting film information.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = TmdbProblemCode)]
pub enum Problem {
    KeyRefused,
    NoAnswer,
}

impl Problem {
    /// Says what to do. It goes in the log too, so never the key.
    pub fn message(self) -> &'static str {
        match self {
            Self::KeyRefused => {
                "TMDB doesn't take this key. Copy it again from the page \"API\" in your settings at TMDB. Both kinds there work."
            }
            Self::NoAnswer => {
                "The server gets no useful answer from TMDB. It tries again by itself. Check that it can reach api.themoviedb.org."
            }
        }
    }
}

pub struct Tmdb {
    secrets: PathBuf,
    /// Whose age ratings count.
    country: String,
    /// What the job ran into. Not known after a start until it runs.
    problem: Mutex<Option<Problem>>,
    /// The IDs of titles without an answer the last time. The others get their turn before them.
    unanswered: Mutex<HashSet<String>>,
    addresses: [String; 2],
    waits: [Duration; 3],
    pace: Pace,
}

impl Tmdb {
    pub fn new(settings: &Settings) -> Self {
        Self {
            secrets: https::secrets(&settings.folders.config),
            country: settings.films.country.clone(),
            problem: Mutex::default(),
            unanswered: Mutex::default(),
            addresses: ADDRESSES.map(ToOwned::to_owned),
            waits: WAITS,
            pace: Pace::new(),
        }
    }

    pub fn has_key(&self) -> bool {
        has_key_in(&self.secrets)
    }

    pub fn problem(&self) -> Option<Problem> {
        *self.problem.lock().expect("no panic while locked")
    }

    fn set_problem(&self, problem: Option<Problem>) {
        *self.problem.lock().expect("no panic while locked") = problem;
    }

    /// Read again for each request: the owner can take it back while a run goes on.
    fn key(&self) -> Result<Option<Secret>> {
        match fs::read_to_string(self.secrets.join(KEY)) {
            // Someone can have written it there, and editors end a line.
            Ok(key) => Ok(Some(key.trim().into())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("can't read the TMDb key in the folder secrets"),
        }
    }

    /// One request to TMDb, with the key.
    async fn ask(
        &self,
        client: &Client,
        path: &str,
        with: &[(&str, &str)],
        key: &Secret,
    ) -> Result<Vec<u8>, Refused> {
        let largest = if path == SEARCH {
            LARGEST_PAGE
        } else {
            LARGEST_ANSWER
        };
        let mut address = Url::parse(&format!("{}/{path}", self.addresses[0]));
        if let Ok(address) = &mut address {
            address.query_pairs_mut().extend_pairs(with);
        }
        let mut address = address.context("an address that can't be")?;
        #[expect(clippy::disallowed_methods, reason = "TMDb wants to see it")]
        let key = key.expose_secret();
        let request = if is_short(key) {
            address.query_pairs_mut().append_pair("api_key", key);
            client.get(address)
        } else {
            client.get(address).bearer_auth(key)
        };
        self.send(request, largest).await
    }

    /// Sends one request when its turn comes. What it fails with never has the address, which can have the key,
    /// or anything of the answer.
    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        largest: usize,
    ) -> Result<Vec<u8>, Refused> {
        let silent = |error: reqwest::Error| Refused::Silent(error.without_url().to_string());
        let _turn = self.pace.turn().await;
        let mut answer = request.send().await.map_err(silent)?;
        let status = answer.status();
        match status.as_u16() {
            200 => {}
            401 => return Err(Refused::Key),
            404 => return Err(Refused::NotThere),
            429 => {
                let told = answer.headers().get(RETRY_AFTER);
                let told = told.and_then(|told| told.to_str().ok()?.parse().ok());
                let told = told.map_or(UNTOLD, Duration::from_secs);
                self.pace.hold(told.min(LONGEST_TOLD));
                return Err(Refused::Silent(format!("it answered {status}")));
            }
            500..=599 => return Err(Refused::Silent(format!("it answered {status}"))),
            400 | 422 => return Err(Refused::Useless(format!("it answered {status}"))),
            // Also when it leads elsewhere: nothing there may see the key, or give us a picture.
            _ => return Err(Refused::Blocked(format!("it answered {status}"))),
        }
        let mut bytes = Vec::new();
        while let Some(piece) = answer.chunk().await.map_err(silent)? {
            if bytes.len() + piece.len() > largest {
                return Err(Refused::Useless("its answer is too long".to_owned()));
            }
            bytes.extend_from_slice(&piece);
        }
        Ok(bytes)
    }

    /// Asks again after a while as long as nothing comes back.
    async fn insist<F>(&self, ask: impl Fn() -> F) -> Result<Vec<u8>, Refused>
    where
        F: Future<Output = Result<Vec<u8>, Refused>>,
    {
        for wait in self.waits {
            match ask().await {
                Err(Refused::Silent(_)) => sleep(wait).await,
                done => return done,
            }
        }
        ask().await
    }
}

/// Lets requests go out at most `AT_ONCE` and one every `between`.
struct Pace {
    between: Duration,
    next: Mutex<Instant>,
    at_once: Semaphore,
}

impl Pace {
    fn new() -> Self {
        Self {
            between: BETWEEN,
            next: Mutex::new(Instant::now()),
            at_once: Semaphore::new(AT_ONCE),
        }
    }

    async fn turn(&self) -> SemaphorePermit<'_> {
        let permit = self.at_once.acquire().await.expect("it is never closed");
        let turn = {
            let mut next = self.next.lock().expect("no panic while locked");
            let turn = Instant::now().max(*next);
            *next = turn + self.between;
            turn
        };
        sleep_until(turn).await;
        permit
    }

    /// Nobody's turn comes before this time is over.
    fn hold(&self, time: Duration) {
        let mut next = self.next.lock().expect("no panic while locked");
        *next = (Instant::now() + time).max(*next);
    }
}

/// Why a request brought nothing.
#[derive(Debug)]
enum Refused {
    /// TMDb doesn't take the key.
    Key,
    /// There is no key any more.
    NoKey,
    NotThere,
    /// Later it can work.
    Silent(String),
    /// It answered what we asked for, and asking again brings the same.
    Useless(String),
    /// TMDb, or something on the way to it, refuses whatever we ask for. Later it can work, but not in a moment.
    Blocked(String),
    /// Our own database or disk.
    Own(anyhow::Error),
}

impl fmt::Display for Refused {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key => to.write_str(Problem::KeyRefused.message()),
            Self::NoKey => to.write_str("there is no key"),
            Self::NotThere => to.write_str("it isn't there"),
            Self::Silent(why) | Self::Useless(why) | Self::Blocked(why) => to.write_str(why),
            Self::Own(error) => write!(to, "{error:#}"),
        }
    }
}

impl From<anyhow::Error> for Refused {
    fn from(error: anyhow::Error) -> Self {
        Self::Own(error)
    }
}

impl From<sqlx::Error> for Refused {
    fn from(error: sqlx::Error) -> Self {
        Self::Own(error.into())
    }
}

/// Whether there is a key for TMDb. Also if the server can't tell: then the job says why.
pub fn has_key(config: &Path) -> bool {
    has_key_in(&https::secrets(config))
}

fn has_key_in(secrets: &Path) -> bool {
    secrets.join(KEY).try_exists().unwrap_or(true)
}

/// The short one goes in the address, the long one in a header.
fn is_short(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Made for each run: this fails on a machine without a list of certificates, and one may be there by the next.
fn client() -> Result<Client> {
    let client = Client::builder()
        .user_agent("Rustfin")
        .referer(false)
        .redirect(Policy::none())
        .timeout(WHOLE_ANSWER);
    client.build().context("can't make requests over HTTPS")
}

/// Whether TMDb takes this key.
async fn check_key(tmdb: &Tmdb, key: &Secret) -> Result<(), Problem> {
    #[expect(clippy::disallowed_methods, reason = "only looks at its form")]
    let text = key.expose_secret();
    // TMDb has no others, so it doesn't have to see what someone pasted by mistake.
    let is_long = text.starts_with("eyJ") && text.split('.').count() == 3;
    if !is_short(text) && !is_long {
        return Err(Problem::KeyRefused);
    }
    let client = client().map_err(|error| {
        tracing::error!(error = format!("{error:#}"), "can't check the TMDb key");
        Problem::NoAnswer
    })?;
    let asked = tmdb.ask(&client, "authentication", &[], key);
    match timeout(KEY_CHECK, asked).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(Refused::Key)) => Err(Problem::KeyRefused),
        Ok(Err(error)) => {
            tracing::warn!(%error, "can't check the TMDb key");
            Err(Problem::NoAnswer)
        }
        Err(_) => Err(Problem::NoAnswer),
    }
}

/// A film as TMDb tells it. A search leaves the lists at the end out.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Film {
    id: i64,
    adult: bool,
    title: Option<String>,
    original_title: Option<String>,
    /// Such as `1999-03-31`. Empty when nobody knows.
    release_date: Option<String>,
    overview: Option<String>,
    /// In minutes. 0 when nobody knows.
    runtime: Option<i64>,
    vote_count: i64,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    release_dates: Countries,
    alternative_titles: Names,
    translations: Translations,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Countries {
    results: Vec<Country>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Country {
    iso_3166_1: String,
    release_dates: Vec<ReleaseDate>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct ReleaseDate {
    certification: Option<String>,
    r#type: u8,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Names {
    titles: Vec<Name>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Name {
    title: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Translations {
    translations: Vec<Translation>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Translation {
    data: Name,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Found {
    results: Vec<Film>,
    total_pages: u32,
}

impl Film {
    fn year(&self) -> Option<i32> {
        self.release_date.as_deref()?.get(..4)?.parse().ok()
    }

    /// The official names in other languages are only among the translations: TMDb keeps them out of the
    /// alternative titles.
    fn names(&self) -> impl Iterator<Item = &str> {
        let others = self.alternative_titles.titles.iter();
        let translated = self.translations.translations.iter().map(|is| &is.data);
        let others = others.chain(translated).map(|name| &name.title);
        let names = [&self.title, &self.original_title].into_iter();
        names.chain(others).filter_map(|name| name.as_deref())
    }

    fn is_near(&self, year: i32) -> bool {
        self.year().is_some_and(|is| is.abs_diff(year) <= 1)
    }

    fn age_rating(&self, country: &str) -> Option<u8> {
        let countries = self.release_dates.results.iter();
        let releases = countries.flat_map(|there| {
            there.release_dates.iter().map(|release| Release {
                country: &there.iso_3166_1,
                kind: release.r#type,
                rating: release.certification.as_deref().unwrap_or_default(),
            })
        });
        ratings::age(country, &releases.collect::<Vec<_>>())
    }
}

/// What a file says about its film.
#[derive(Debug, Default)]
struct Wanted {
    /// As `plain` writes it.
    name: String,
    year: Option<i32>,
    /// None also for one part of a film.
    duration_ms: Option<i64>,
}

impl Wanted {
    fn is_name_of(&self, film: &Film) -> bool {
        !self.name.is_empty() && film.names().any(|name| plain(name) == self.name)
    }

    /// Not when one is twice as long as the other, or more: longer cuts aren't, and a short film is no feature. Yes when
    /// nobody knows.
    fn fits_length(&self, film: &Film) -> bool {
        let runtime = film.runtime.unwrap_or(0).saturating_mul(60_000);
        let known = self.duration_ms.filter(|is| *is > 0 && runtime > 0);
        known.is_none_or(|is| is < runtime.saturating_mul(2) && runtime < is.saturating_mul(2))
    }

    /// The IDs of those that have to be looked at more closely: the ones with this name, and the ones that more
    /// people know, because they can have it too in another language or country.
    fn candidates(&self, films: &[Film]) -> Vec<i64> {
        let is_near = |film: &&Film| self.year.is_none_or(|year| film.is_near(year));
        let near = films.iter().filter(is_near).filter(|film| film.id > 0);
        let (mut same, mut others): (Vec<_>, Vec<_>) = near.partition(|film| self.is_name_of(film));
        if self.year.is_none() && same.len() > 1 && by_far(&same).is_none() {
            return Vec::new();
        }
        for films in [&mut same, &mut others] {
            films.sort_by_key(|film| Reverse(film.vote_count));
        }
        let best = same.first().map_or(-1, |film| film.vote_count);
        others.retain(|film| film.vote_count > best);
        // Those that nobody knows come last: they change the least.
        let rest = same.split_off(same.len().min(1));
        let all = same.into_iter().chain(others).chain(rest);
        all.take(MOST_CANDIDATES).map(|film| film.id).collect()
    }

    /// The film that it is, if that is sure. A wrong one is worse than none.
    fn choose<'a>(&self, films: &'a [Film]) -> Answer<&'a Film> {
        let mut same: Vec<_> = films.iter().filter(|film| self.is_name_of(film)).collect();
        let Some(year) = self.year else {
            return match by_far(&same).filter(|film| self.fits_length(film)) {
                Some(film) => Answer::Sure(film),
                None if films.is_empty() => Answer::Nothing,
                None => Answer::Unsure,
            };
        };
        same.retain(|film| film.is_near(year) && self.fits_length(film));
        let in_year = same.iter().filter(|film| film.year() == Some(year));
        let sure = match in_year.collect::<Vec<_>>()[..] {
            // Countries see a film in different years, and files say either. So one that is a year off and that
            // more people know can be it too.
            [only] => {
                let is_better =
                    |film: &&Film| film.id == only.id || film.vote_count < only.vote_count;
                same.iter().all(is_better).then_some(*only)
            }
            [] if same.len() == 1 => Some(same[0]),
            [] => by_far(&same),
            // Not one of another year: then the file would say that year.
            _ => by_far(&same).filter(|film| film.year() == Some(year)),
        };
        if let Some(film) = sure {
            return Answer::Sure(film);
        }
        let may_be = |film: &Film| film.year().is_none() || film.is_near(year);
        if films.iter().any(may_be) {
            Answer::Unsure
        } else {
            Answer::Nothing
        }
    }
}

/// The one of these that very many people know, when next to nobody knows the others.
fn by_far<'a>(films: &[&'a Film]) -> Option<&'a Film> {
    let best = films.iter().max_by_key(|film| film.vote_count)?;
    let is_less = |film: &&Film| film.vote_count.saturating_mul(BY_FAR) <= best.vote_count;
    let mut others = films.iter().filter(|film| film.id != best.id);
    (best.vote_count >= WELL_KNOWN && others.all(is_less)).then_some(best)
}

#[derive(Debug, PartialEq)]
enum Answer<T> {
    Sure(T),
    Unsure,
    Nothing,
}

/// A name for telling whether two are the same. People write `&` or `and`, `2`, `II` or `Two`, `Spider-Man` or
/// `Spiderman`, and leave out accents and signs.
fn plain(name: &str) -> String {
    let mut plain = String::new();
    for (place, word) in fold(name).split(' ').enumerate() {
        let is_number = |is: &(usize, &str)| is.1 == word;
        // The first word is no number of a sequel: `X`, `I, Robot`.
        let roman = ROMAN
            .split(' ')
            .enumerate()
            .find(|is| place > 0 && is_number(is));
        let number = NUMBERS.split(' ').enumerate().find(is_number).or(roman);
        let word = match (word, number) {
            ("and", _) => continue,
            ("vol", _) => "volume".to_owned(),
            ("pt", _) => "part".to_owned(),
            (_, Some((at, _))) => (at + 1).to_string(),
            _ => word.to_owned(),
        };
        // Or `Part 2 1` would be `Part 21`.
        if plain.ends_with(|c: char| c.is_ascii_digit())
            && word.starts_with(|c: char| c.is_ascii_digit())
        {
            plain.push(' ');
        }
        for c in word.chars() {
            // These letters don't come apart into one and an accent.
            match c {
                '\u{f8}' => plain.push('o'),
                '\u{142}' => plain.push('l'),
                '\u{111}' => plain.push('d'),
                '\u{131}' => plain.push('i'),
                '\u{e6}' => plain.push_str("ae"),
                '\u{153}' => plain.push_str("oe"),
                '\u{df}' => plain.push_str("ss"),
                c => plain.push(c),
            }
        }
    }
    if plain.is_empty() {
        // Nothing but signs, or the word "and".
        return name.trim().to_lowercase();
    }
    plain
}

const NUMBERS: &str = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";
const ROMAN: &str = "i ii iii iv v vi vii viii ix x xi xii xiii xiv xv xvi xvii xviii xix xx";

/// A title that TMDb has to be asked about.
#[derive(FromRow)]
struct Due {
    id: String,
    library_id: String,
    name: String,
    part: Option<u8>,
    year: Option<i32>,
    /// While nothing is matched it comes from the name of the file or its folder.
    tmdb_id: Option<i64>,
    search_name: String,
    key: String,
    is_matched: bool,
    duration_ms: Option<i64>,
}

macro_rules! select_due {
    ($rest:literal) => {
        concat!(
            "SELECT id, library_id, name, part, year, tmdb_id, search_name, key, \"match\" = 'matched' AS is_matched,
                 (SELECT max(duration_ms) FROM files WHERE title_id = titles.id) AS duration_ms
             FROM titles ",
            $rest
        )
    };
}

impl Due {
    /// Whether the title is still what it was when the run began. A look can have given it the name of another
    /// film since, and then it has to be asked for again.
    async fn is_unchanged(&self, db: &mut SqliteConnection) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM titles
                 WHERE id = ? AND key = ? AND tmdb_id IS ? AND (\"match\" = 'matched') = ?)",
        )
        .bind(&self.id)
        .bind(&self.key)
        .bind(self.tmdb_id)
        .bind(self.is_matched)
        .fetch_one(db)
        .await
    }
}

/// Takes away the age ratings of another country than the one in the settings, and asks for new ones. Until those are
/// here, people with a rating cap don't see these films: what is for 13 in one country can be for 16 in another. The
/// same for a rating that doesn't say from which country it is or since when it is here, because it would never go. At
/// each start, before anyone is answered. A restore can bring such ratings too.
pub async fn follow_country(app: &App) -> sqlx::Result<()> {
    let cleared = sqlx::query(
        "UPDATE titles SET age_rating = NULL, rated_for = NULL, tmdb_at = NULL
         WHERE rated_for <> ? OR age_rating >= 0 AND (rated_for IS NULL OR tmdb_got_at IS NULL OR \"match\" <> 'matched')",
    )
    .bind(&app.tmdb.country)
    .execute(&app.db)
    .await?;
    if cleared.rows_affected() > 0 {
        jobs::want(&app.db, JOB).await?;
    }
    Ok(())
}

/// Gets what is missing or old. The job.
///
/// `titles.tmdb_at` is written last, when the pictures are there too. So whatever a stop cuts off is done again.
pub async fn get_information(app: App) -> Result<()> {
    let now = app.clock.now();
    forget_old(&app, now).await?;
    if !app.tmdb.has_key() {
        return Ok(());
    }
    let mut due: Vec<Due> = sqlx::query_as(
        // One in the future is from a clock that was wrong.
        select_due!(
            "WHERE tmdb_at IS NULL OR tmdb_at > ?1 OR tmdb_at <= ?1 - iif(\"match\" = 'none', ?2, ?3)
             ORDER BY tmdb_at IS NOT NULL, added_at, id"
        ),
    )
    .bind(now)
    .bind(NOT_FOUND_COUNTS_FOR)
    .bind(COUNTS_FOR)
    .fetch_all(&app.db)
    .await?;
    if due.is_empty() {
        return Ok(());
    }
    {
        let unanswered = app.tmdb.unanswered.lock().expect("no panic while locked");
        due.sort_by_key(|title| unanswered.contains(&title.id));
    }
    let done = get_all(&app, due).await;
    // Also when it went wrong: then films get a picture from themselves until it works.
    jobs::want(&app.db, pictures::JOB).await?;
    app.jobs.start_wanted(pictures::JOB);
    done
}

/// What wasn't asked for again in time has to go, by TMDb's terms. The name stays, because the file has it too.
async fn forget_old(app: &App, now: i64) -> Result<()> {
    // Or a picture that comes between the two would go too, and the title would name it.
    let _keeping = pictures::KEEPING.lock().await;
    let old: Vec<String> = sqlx::query_scalar(
        "UPDATE titles SET description = NULL, runtime_ms = NULL, age_rating = NULL, poster = NULL,
             poster_from = NULL, backdrop = NULL, backdrop_from = NULL, tmdb_at = NULL, tmdb_got_at = NULL
         WHERE \"match\" = 'matched' AND tmdb_got_at <= ? RETURNING id",
    )
    .bind(now - MAY_BE_KEPT_FOR)
    .fetch_all(&app.db)
    .await?;
    if !old.is_empty() {
        app.live.titles_changed();
        remove_pictures(app, old).await?;
    }
    Ok(())
}

async fn remove_pictures(app: &App, titles: Vec<String>) -> Result<()> {
    let cache = app.restores.settings.folders.cache.clone();
    let remove = move || {
        let mut folders = titles.iter().filter_map(|id| picture_folder(&cache, id));
        folders.try_for_each(|folder| remove_folder(&folder))
    };
    let removed = spawn_blocking(remove).await?;
    removed.context("can't remove old pictures in folders.cache")
}

async fn get_all(app: &App, due: Vec<Due>) -> Result<()> {
    let run = &Run {
        app,
        client: client()?,
    };
    let tmdb = &app.tmdb;
    // Then no more begin, but those that did can end: they are the ones that get through.
    let has_given_up = AtomicBool::new(false);
    let due = due.into_iter().take_while(|_| !has_given_up.load(SeqCst));
    let asked = stream::iter(due).map(|title| async move {
        let done = run.get(&title).await;
        let mut unanswered = tmdb.unanswered.lock().expect("no panic while locked");
        if let Err(Refused::Silent(_) | Refused::Blocked(_)) = done {
            unanswered.insert(title.id);
        } else {
            unanswered.remove(&title.id);
        }
        done
    });
    let mut asked = asked.buffer_unordered(AT_ONCE);
    let (mut failed, mut in_a_row, mut why) = (0, 0, String::new());
    let mut has_worked = false;
    while let Some(done) = asked.next().await {
        match done {
            Ok(()) => {
                (in_a_row, has_worked) = (0, true);
                tmdb.set_problem(None);
            }
            Err(Refused::Key) => {
                tmdb.set_problem(Some(Problem::KeyRefused));
                bail!(Problem::KeyRefused.message());
            }
            // Someone took it out. There is nothing to do until there is another.
            Err(Refused::NoKey) => return Ok(()),
            Err(Refused::Own(error)) => return Err(error),
            // It does answer, only this film has no luck.
            Err(refused @ (Refused::Useless(_) | Refused::NotThere)) => {
                (failed, in_a_row, has_worked) = (failed + 1, 0, true);
                why = refused.to_string();
                tmdb.set_problem(None);
            }
            Err(refused) => {
                (failed, in_a_row, why) = (failed + 1, in_a_row + 1, refused.to_string());
                if in_a_row == MOST_FAILURES {
                    has_given_up.store(true, SeqCst);
                }
            }
        }
    }
    if failed == 0 {
        return Ok(());
    }
    if !has_worked || has_given_up.load(SeqCst) {
        tmdb.set_problem(Some(Problem::NoAnswer));
        bail!("{} The last time: {why}", Problem::NoAnswer.message());
    }
    bail!("TMDb gave no usable answer for {failed} films. The last time: {why}");
}

/// One run of the job.
struct Run<'a> {
    app: &'a App,
    client: Client,
}

impl Run<'_> {
    async fn ask<T: DeserializeOwned>(
        &self,
        path: &str,
        with: &[(&str, &str)],
    ) -> Result<T, Refused> {
        let tmdb = &self.app.tmdb;
        let ask = async || {
            let key = tmdb.key()?.ok_or(Refused::NoKey)?;
            tmdb.ask(&self.client, path, with, &key).await
        };
        let answer = tmdb.insist(ask).await?;
        // Without the error, which can repeat the answer.
        serde_json::from_slice(&answer).map_err(|error| {
            let why = "its answer makes no sense".to_owned();
            // Something else than JSON isn't from TMDb.
            if error.is_data() {
                Refused::Useless(why)
            } else {
                Refused::Blocked(why)
            }
        })
    }

    /// One page of what TMDb finds, or of what it finds from this year.
    async fn search(&self, name: &str, year: Option<i32>, page: u32) -> Result<Found, Refused> {
        let (year, page) = (year.map(|year| year.to_string()), page.to_string());
        let mut with = vec![
            ("query", name),
            ("include_adult", "false"),
            ("language", "en-US"),
            ("page", &page),
        ];
        with.extend(year.as_deref().map(|year| ("primary_release_year", year)));
        self.ask(SEARCH, &with).await
    }

    /// Everything about one film. None: there is none, or it is none for us.
    async fn film(&self, id: i64) -> Result<Option<Film>, Refused> {
        let with = [
            ("language", "en-US"),
            (
                "append_to_response",
                "release_dates,alternative_titles,translations",
            ),
        ];
        match self.ask::<Film>(&format!("movie/{id}"), &with).await {
            // Someone else's name and age rating would count as sure.
            Ok(film) if film.id != id => {
                let why = "it answered about another film, or didn't say which";
                Err(Refused::Useless(why.to_owned()))
            }
            Ok(film) => {
                let is_ours = !film.adult && text(&film.title, LONGEST_NAME).is_some();
                Ok(is_ours.then_some(film))
            }
            Err(Refused::NotThere) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The film with the name of this title.
    async fn find(&self, title: &Due) -> Result<Answer<Film>, Refused> {
        let wanted = Wanted {
            name: plain(&title.name),
            year: title.year,
            duration_ms: title.duration_ms.filter(|_| title.part.is_none()),
        };
        let name = text(&Some(title.name.clone()), LONGEST_NAME);
        let Some(name) = name else {
            return Ok(Answer::Nothing);
        };
        // Without the year first, so that films a year off are in it too.
        let Found {
            results: mut films,
            total_pages,
        } = self.search(&name, None, 1).await?;
        let is_it = |film: &Film| film.year() == title.year && wanted.is_name_of(film);
        if title.year.is_some() && total_pages > 1 && !films.iter().any(is_it) {
            // A well-known film can be on a later page, because a word in more of the names counts for more.
            let (mut page, mut pages) = (1, 1);
            while page <= pages.min(MOST_PAGES) {
                let more = self.search(&name, title.year, page).await?;
                for film in more.results {
                    if films.iter().all(|known| known.id != film.id) {
                        films.push(film);
                    }
                }
                (page, pages) = (page + 1, more.total_pages);
            }
        }
        films.retain(|film| !film.adult);
        let candidates = wanted.candidates(&films);
        for id in candidates.iter().copied() {
            let whole = self.film(id).await?;
            films.retain(|film| film.id != id);
            films.extend(whole);
        }
        Ok(match wanted.choose(&films) {
            // Of the others only what the search said is known, and that isn't enough.
            Answer::Sure(film) if candidates.contains(&film.id) => Answer::Sure(film.clone()),
            Answer::Sure(_) | Answer::Unsure => Answer::Unsure,
            Answer::Nothing => Answer::Nothing,
        })
    }

    async fn get(&self, title: &Due) -> Result<(), Refused> {
        let by_id = match title.tmdb_id {
            Some(id) => self.film(id).await,
            None => Ok(None),
        };
        let answer = match by_id {
            Ok(Some(film)) => Ok(Answer::Sure(film)),
            Ok(None) if title.is_matched => {
                // Then what its files say counts again.
                return match self.drop_match(title).await? {
                    Some(title) => Box::pin(self.get(&title)).await,
                    None => Ok(()),
                };
            }
            Ok(None) => self.find(title).await,
            Err(refused) => Err(refused),
        };
        let app = self.app;
        let now = app.clock.now();
        let film = match answer {
            Ok(Answer::Sure(film)) => film,
            Ok(Answer::Unsure) => return self.save_none(title, "unsure", now).await,
            Ok(Answer::Nothing) => return self.save_none(title, "none", now).await,
            // It counts as asked, or it would be asked for again at every run. One that has its information keeps
            // that for as long as it may.
            Err(refused @ (Refused::Useless(_) | Refused::NotThere)) if !title.is_matched => {
                self.save_none(title, "none", now).await?;
                return Err(refused);
            }
            Err(refused) => return Err(refused),
        };
        let mut change = db::change(&app.db).await?;
        if !title.is_unchanged(&mut change).await? {
            return Ok(());
        }
        save(&mut change, title, &film, &app.tmdb.country, now).await?;
        let is_there = merge(&mut change, title, film.id, now).await?;
        change.commit().await?;
        app.live.titles_changed();
        if !is_there {
            return Ok(());
        }
        for (picture, path) in [
            (Picture::Poster, &film.poster_path),
            (Picture::Backdrop, &film.backdrop_path),
        ] {
            let got = self.get_picture(&title.id, film.id, picture, path.as_deref());
            match got.await {
                Err(
                    error @ (Refused::NotThere
                    | Refused::Useless(_)
                    | Refused::Blocked(_)
                    | Refused::Key),
                ) => {
                    let kind = picture.name();
                    tracing::warn!(%error, title = title.id, kind, "no picture from TMDb");
                }
                done => done?,
            }
        }
        // It can have got another name again, and then nothing was asked about that yet.
        let done = "UPDATE titles SET tmdb_at = ?1, tmdb_got_at = ?1 WHERE id = ?2 AND \"match\" = 'matched' AND tmdb_id = ?3";
        sqlx::query(done)
            .bind(now)
            .bind(&title.id)
            .bind(film.id)
            .execute(&app.db)
            .await?;
        Ok(())
    }

    /// TMDb doesn't have this film any more. So everything from there goes, and its files are what their names say:
    /// two that were one film only because of TMDb come apart. Returns the title as it is now. None: it is gone, or was
    /// another film already.
    async fn drop_match(&self, title: &Due) -> Result<Option<Due>, Refused> {
        let app = self.app;
        // See `forget_old`.
        let _keeping = pictures::KEEPING.lock().await;
        let mut change = db::change(&app.db).await?;
        if !title.is_unchanged(&mut change).await? {
            return Ok(None);
        }
        scan::forget(&mut change, &title.id).await?;
        let now = app.clock.now();
        scan::group(&mut change, &title.library_id, &HashMap::new(), now).await?;
        change.commit().await?;
        app.live.titles_changed();
        // For those that are titles of their own now.
        app.jobs.start_wanted(JOB);
        remove_pictures(app, vec![title.id.clone()]).await?;
        let title = sqlx::query_as(select_due!("WHERE id = ?")).bind(&title.id);
        Ok(title.fetch_optional(&app.db).await?)
    }

    /// Nothing was found, or something that may be another film. So the title stays as its files say.
    async fn save_none(&self, title: &Due, found: &str, now: i64) -> Result<(), Refused> {
        let app = self.app;
        let mut change = db::change(&app.db).await?;
        if !title.is_unchanged(&mut change).await? {
            return Ok(());
        }
        sqlx::query("UPDATE titles SET \"match\" = ?, tmdb_at = ? WHERE id = ?")
            .bind(found)
            .bind(now)
            .bind(&title.id)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        app.live.titles_changed();
        Ok(())
    }

    async fn get_picture(
        &self,
        title: &str,
        film: i64,
        picture: Picture,
        path: Option<&str>,
    ) -> Result<(), Refused> {
        let Some(path) = path else {
            return Ok(());
        };
        let is_plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_');
        let name = path.strip_prefix('/').unwrap_or_default();
        if name.is_empty() || !name.bytes().all(is_plain) {
            return Err(Refused::Useless("that is no name of a picture".to_owned()));
        }
        let app = self.app;
        let mut sizes = Vec::new();
        for width in picture.widths() {
            let address = format!("{}/w{width}/{name}", app.tmdb.addresses[1]);
            let get = async || {
                let request = self.client.get(&address);
                app.tmdb.send(request, pictures::LARGEST).await
            };
            let bytes = app.tmdb.insist(get).await?;
            if picture_type(&bytes).is_none() {
                return Err(Refused::Useless("that is no picture".to_owned()));
            }
            sizes.push((*width, bytes));
        }
        let from = Source::Tmdb(film);
        if let Err(error) = pictures::keep(app, title, picture, sizes, from).await {
            let is_there: Option<i64> = sqlx::query_scalar("SELECT 1 FROM titles WHERE id = ?")
                .bind(title)
                .fetch_optional(&app.db)
                .await?;
            // It can go at any time, with its library or into another one that is the same film.
            if is_there.is_some() {
                return Err(error.into());
            }
        }
        Ok(())
    }
}

/// Without space around it, and not longer than it may be. None: nothing is left.
fn text(text: &Option<String>, longest: usize) -> Option<String> {
    let text = text.as_deref()?.trim();
    let text: String = text.chars().take(longest).collect();
    Some(text).filter(|text| !text.is_empty())
}

async fn save(
    db: &mut SqliteConnection,
    title: &Due,
    film: &Film,
    country: &str,
    now: i64,
) -> sqlx::Result<()> {
    let name = text(&film.title, LONGEST_NAME).unwrap_or_else(|| title.name.clone());
    // People also look for it by its original name, and by the one that its file has.
    let original = text(&film.original_title, LONGEST_NAME).unwrap_or_default();
    let mut names = vec![fold(&name), fold(&original)];
    names.extend(title.search_name.lines().map(ToOwned::to_owned));
    let mut search_name: Vec<String> = Vec::new();
    for name in names {
        if !name.is_empty() && !search_name.contains(&name) {
            search_name.push(name);
        }
    }
    let runtime = film
        .runtime
        .filter(|minutes| (1..=100_000).contains(minutes));
    sqlx::query(
        "UPDATE titles SET name = ?, sort_name = ?, search_name = ?, year = coalesce(?, year), description = ?,
             runtime_ms = ?, age_rating = ?, rated_for = ?, \"match\" = 'matched', tmdb_id = ?,
             -- The pictures of the last time are still here.
             tmdb_got_at = coalesce(tmdb_got_at, ?)
         WHERE id = ?",
    )
    .bind(&name)
    .bind(sort_name(&name, title.part))
    .bind(search_name.join("\n"))
    .bind(film.year())
    .bind(text(&film.overview, LONGEST_DESCRIPTION))
    .bind(runtime.map(|minutes| minutes * 60_000))
    .bind(film.age_rating(country))
    .bind(country)
    .bind(film.id)
    .bind(now)
    .bind(&title.id)
    .execute(db)
    .await?;
    Ok(())
}

/// Makes one title of all in this library that are this film, the one that was there first. Returns whether
/// `title` is still there. Parts of a film stay apart, or half of it would be gone.
async fn merge(db: &mut SqliteConnection, title: &Due, film: i64, now: i64) -> sqlx::Result<bool> {
    let same: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM titles
         WHERE library_id = ? AND tmdb_id = ? AND \"match\" = 'matched' AND part IS ? ORDER BY added_at, rowid",
    )
    .bind(&title.library_id)
    .bind(film)
    .bind(title.part)
    .fetch_all(&mut *db)
    .await?;
    let Some((first, others)) = same.split_first() else {
        return Ok(false);
    };
    for other in others {
        for query in [
            "UPDATE files SET title_id = ? WHERE title_id = ?",
            "UPDATE playbacks SET title_id = ? WHERE title_id = ?",
        ] {
            sqlx::query(query)
                .bind(first)
                .bind(other)
                .execute(&mut *db)
                .await?;
        }
        progress::bring_along(db, other, first).await?;
        sqlx::query("DELETE FROM titles WHERE id = ?")
            .bind(other)
            .execute(&mut *db)
            .await?;
    }
    if !others.is_empty() {
        follow_files(db, &title.library_id, now).await?;
    }
    Ok(*first == title.id)
}

/// Whether films get their information from TMDb.
#[derive(Serialize, ToSchema)]
#[schema(as = Tmdb)]
struct TmdbState {
    has_key: bool,
    /// Why there is none right now. Also none until the server has asked, after a start.
    problem: Option<TmdbProblem>,
}

#[derive(Serialize, ToSchema)]
struct TmdbProblem {
    code: Problem,
    /// What to do about it, in English.
    message: &'static str,
}

/// Whether there is a key for TMDb, and whether it works. The key itself is in no answer. For admins.
#[utoipa::path(
    get,
    path = "/tmdb",
    operation_id = "getTmdb",
    responses((status = 200, description = "How it is", body = TmdbState), GuardErrors, CommonErrors)
)]
async fn show(_by: Admin, State(app): State<App>) -> Json<TmdbState> {
    let has_key = app.tmdb.has_key();
    // Without a key there is nothing to do about it. A run that was under way can still find one.
    let problem = app.tmdb.problem().filter(|_| has_key);
    let problem = problem.map(|code| TmdbProblem {
        code,
        message: code.message(),
    });
    Json(TmdbState { has_key, problem })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewTmdbKey {
    /// From the page "API" in the settings at TMDb. The short key and the long token both work.
    #[schema(value_type = String, format = Password, min_length = 1, max_length = 512)]
    key: Secret,
}

/// Save the key for TMDb, if TMDb takes it. For admins, after their own password.
///
/// The server then gets information for films that have none. The key is in no answer, no log and no backup.
#[utoipa::path(
    put,
    path = "/tmdb/key",
    operation_id = "setTmdbKey",
    request_body = NewTmdbKey,
    responses(
        (status = 204, description = "Saved"),
        (status = 409, description = "TMDb refuses the key, or doesn't answer. An old key stays", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn set_key(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(sent): Input<NewTmdbKey>,
) -> Result<StatusCode, Failure> {
    let key = clean_key(&sent.key).ok_or_else(|| {
        wrong_input("This is no key: it has up to 512 letters, digits and signs, without spaces.")
    })?;
    let checked = check_key(&app.tmdb, &key).await;
    checked.map_err(|problem| Failure::from(ErrorCode::Conflict).message(problem.message()))?;
    let mut change = Change::start(&app, &by).await?;
    jobs::want(&mut **change, JOB).await?;
    save_key(&app.tmdb, &key).map_err(cant_change)?;
    change.save(What::TmdbKeySet, ("", "")).await?;
    app.tmdb.set_problem(None);
    app.jobs.start_wanted(JOB);
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the key for TMDb from this server. For admins, after their own password.
///
/// What films have already stays.
#[utoipa::path(
    delete,
    path = "/tmdb/key",
    operation_id = "removeTmdbKey",
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "There is none", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_key(by: ConfirmedAdmin, State(app): State<App>) -> Result<StatusCode, Failure> {
    let change = Change::start(&app, &by).await?;
    if !app.tmdb.has_key() {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no key."));
    }
    let removed = remove_file(&app.tmdb.secrets.join(KEY)).context("can't remove it");
    removed.map_err(cant_change)?;
    change.save(What::TmdbKeyRemoved, ("", "")).await?;
    app.tmdb.set_problem(None);
    Ok(StatusCode::NO_CONTENT)
}

#[expect(clippy::disallowed_methods, reason = "it has to be saved for TMDb")]
pub fn save_key(tmdb: &Tmdb, key: &Secret) -> Result<()> {
    https::save(&tmdb.secrets, KEY, key.expose_secret())
}

/// A key as people paste it. None: it can't be one.
#[expect(clippy::disallowed_methods, reason = "only looks at its form")]
fn clean_key(typed: &Secret) -> Option<Secret> {
    let key = typed.expose_secret().trim();
    let is_key =
        (1..=LONGEST_KEY).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic());
    is_key.then(|| key.into())
}

fn cant_change(error: anyhow::Error) -> Failure {
    tracing::error!(error = format!("{error:#}"), "can't change the TMDb key");
    ErrorCode::InternalServerError.into()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        slice,
        sync::{Arc, atomic::AtomicUsize},
    };

    use axum::{
        Router,
        body::Body,
        extract::Request,
        response::{IntoResponse, Response},
    };
    use serde_json::{Value, json};
    use tokio::{net::TcpListener, sync::Notify};

    use super::*;
    use crate::testing::{Film as File, PASSWORD, TestServer, run_ffmpeg};

    const LONG_KEY: &str = "eyJMARKED.MARKED.MARKED";
    const SHORT_KEY: &str = "0123456789abcdef0123456789abcdef";

    /// What the stand-in says instead of what it would. None: as always.
    type Says = Box<dyn FnMut(&str) -> Option<Response> + Send>;

    /// Stands in for both of TMDb's hosts, with made-up films in answers of TMDb's form.
    struct Stand {
        address: String,
        films: Arc<Vec<Value>>,
        /// The address of each request, and its `Authorization`.
        heard: Arc<Mutex<Vec<(String, String)>>>,
        says: Arc<Mutex<Option<Says>>>,
        news: Arc<Notify>,
        /// Lets one answer go out that waits.
        go: Arc<Notify>,
        /// How long the server waits between its requests.
        between: Duration,
    }

    impl Stand {
        async fn with(films: Vec<Value>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stand = Self {
                address: format!("http://{}", listener.local_addr().unwrap()),
                films: Arc::new(films),
                heard: Arc::default(),
                says: Arc::default(),
                news: Arc::default(),
                go: Arc::default(),
                between: BETWEEN,
            };
            let (films, heard, says) =
                (stand.films.clone(), stand.heard.clone(), stand.says.clone());
            let (news, go) = (stand.news.clone(), stand.go.clone());
            let answer = move |request: Request| {
                let what = request.uri().to_string();
                let key = request.headers().get("authorization");
                let key = key.map_or("", |key| key.to_str().unwrap()).to_owned();
                heard.lock().unwrap().push((what.clone(), key));
                news.notify_one();
                let said = says.lock().unwrap().as_mut().and_then(|says| says(&what));
                let mut answer = said.unwrap_or_else(|| usual(&films, &what));
                let (go, films) = (go.clone(), films.clone());
                async move {
                    if answer.status() == StatusCode::ACCEPTED {
                        go.notified().await;
                        answer = usual(&films, &what);
                    }
                    // Stands for no answer at all.
                    if answer.status() == StatusCode::NO_CONTENT {
                        std::future::pending::<()>().await;
                    }
                    answer
                }
            };
            let router = Router::new().fallback(answer);
            tokio::spawn(axum::serve(listener, router).into_future());
            stand
        }

        fn says(&self, says: impl FnMut(&str) -> Option<Response> + Send + 'static) {
            *self.says.lock().unwrap() = Some(Box::new(says));
        }

        fn is_itself(&self) {
            *self.says.lock().unwrap() = None;
        }

        /// Until someone asked for this. A test that hangs here has failed.
        async fn until_asked(&self, what: &str) {
            let is_it = |(asked, _): &(String, String)| asked.contains(what);
            while !self.heard.lock().unwrap().iter().any(is_it) {
                self.news.notified().await;
            }
        }

        /// What was asked since the last time.
        fn heard(&self) -> Vec<String> {
            let heard = std::mem::take(&mut *self.heard.lock().unwrap());
            heard.into_iter().map(|(what, _)| what).collect()
        }

        /// A server that asks this stand-in, with the long key, and a library for films.
        async fn server(&self) -> (TestServer, String, String) {
            let mut server = TestServer::new().await;
            self.stand_in(&mut server, "US");
            save_key(&server.app.tmdb, &LONG_KEY.into()).unwrap();
            let admin = server.admin().await;
            let films = server.add_library(&admin, "Films").await;
            (server, admin, films)
        }

        fn stand_in(&self, server: &mut TestServer, country: &str) {
            let mut tmdb = Tmdb::new(&server.app.restores.settings);
            tmdb.addresses = [self.address.clone(), self.address.clone()];
            tmdb.waits = [Duration::ZERO; 3];
            tmdb.pace.between = self.between;
            tmdb.country = country.to_owned();
            server.app.tmdb = Arc::new(tmdb);
            let (db, app) = (server.app.db.clone(), server.app.clone());
            server.router = crate::http::router(db, app, Vec::new());
        }
    }

    fn usual(films: &[Value], what: &str) -> Response {
        let address = Url::parse(&format!("http://tmdb{what}")).unwrap();
        let query: HashMap<_, _> = address.query_pairs().into_owned().collect();
        let place = address.path();
        if place == "/authentication" {
            return Json(json!({"success": true})).into_response();
        }
        if place == "/search/movie" {
            return Json(search(films, &query)).into_response();
        }
        if let Some(id) = place.strip_prefix("/movie/") {
            let film = films
                .iter()
                .find(|film| film["id"].as_i64() == id.parse().ok());
            let none = || (StatusCode::NOT_FOUND, "{}").into_response();
            return film.map_or_else(none, |film| Json(film).into_response());
        }
        [b"\xff\xd8\xff", place.as_bytes()].concat().into_response()
    }

    /// As TMDb: by single words, in all names, the best known first, and in pages. Here a page has 4.
    fn search(films: &[Value], query: &HashMap<String, String>) -> Value {
        let words = |name: &str| fold(name).split(' ').map(str::to_owned).collect::<Vec<_>>();
        let wanted = words(&query["query"]);
        let mut found = Vec::new();
        for film in films {
            let read: Film = serde_json::from_value(film.clone()).unwrap();
            let has_word = |name: &str| words(name).iter().any(|word| wanted.contains(word));
            let year = query.get("primary_release_year");
            let is_year = year.is_none_or(|year| read.year() == year.parse().ok());
            if is_year && read.names().any(has_word) {
                let mut film = film.clone();
                for left_out in [
                    "runtime",
                    "release_dates",
                    "alternative_titles",
                    "translations",
                ] {
                    film.as_object_mut().unwrap().remove(left_out);
                }
                found.push(film);
            }
        }
        found.sort_by_key(|film| Reverse(film["vote_count"].as_i64()));
        let (pages, all) = (found.len().div_ceil(4), found.len());
        let page: usize = query["page"].parse().unwrap();
        let found: Vec<_> = found.into_iter().skip(4 * (page - 1)).take(4).collect();
        json!({"page": page, "results": found, "total_pages": pages, "total_results": all})
    }

    fn film(id: i64, title: &str, date: &str, votes: i64) -> Value {
        json!({
            "id": id, "adult": false, "video": false, "title": title, "original_title": title,
            "original_language": "en", "release_date": date, "vote_count": votes, "popularity": 1.5,
            "overview": format!("About {title}."), "runtime": 100, "genre_ids": [18],
            "poster_path": format!("/poster{id}.jpg"), "backdrop_path": format!("/backdrop{id}.jpg"),
            "release_dates": {"results": [
                {"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3, "note": ""}]},
                {"iso_3166_1": "DE", "release_dates": [{"certification": "16", "type": 3}]},
            ]},
            "alternative_titles": {"titles": []},
            "translations": {"translations": []},
        })
    }

    fn with(mut film: Value, changes: Value) -> Value {
        for (name, value) in changes.as_object().unwrap() {
            film[name] = value.clone();
        }
        film
    }

    fn says(status: u16, body: &str) -> Option<Response> {
        let answer = Response::builder().status(status);
        Some(answer.body(Body::from(body.to_owned())).unwrap())
    }

    fn silence() -> Option<Response> {
        says(204, "")
    }

    /// As always, but only after `Stand::go`.
    fn later() -> Option<Response> {
        says(202, "")
    }

    /// Adds a title as a look leaves it: named by its file, which has 100 minutes. Its ID is its name with `-` for
    /// each space.
    async fn add(server: &TestServer, library: &str, name: &str, year: Option<i32>) {
        let id = name.replace(' ', "-");
        server.add_title(library, &id, None, b"film").await;
        let set = sqlx::query("UPDATE titles SET name = ?, year = ? WHERE id = ?");
        let set = set.bind(name).bind(year).bind(id).execute(&server.app.db);
        set.await.unwrap();
    }

    async fn run(server: &TestServer) -> Result<()> {
        get_information(server.app.clone()).await
    }

    /// `[match, tmdb_id, whether it was asked]` of a title.
    async fn state(server: &TestServer, id: &str) -> Value {
        let state =
            "SELECT json_array(\"match\", tmdb_id, tmdb_at IS NOT NULL) FROM titles WHERE id = ?";
        let state = sqlx::query_scalar(state)
            .bind(id)
            .fetch_optional(&server.app.db);
        let state: Option<String> = state.await.unwrap();
        state.map_or(Value::Null, |state| serde_json::from_str(&state).unwrap())
    }

    async fn sql(server: &TestServer, query: &'static str) {
        sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
    }

    fn days(count: i64) -> Duration {
        Duration::from_millis((count * DAY) as u64)
    }

    #[tokio::test]
    async fn a_poster_only_for_what_is_surely_that_film() {
        let named = |names: &[&str]| {
            let names: Vec<_> = names
                .iter()
                .map(|name| json!({"iso_3166_1": "US", "title": name}))
                .collect();
            json!({"alternative_titles": {"titles": names}})
        };
        let translated = |name: &str| {
            json!({"translations": {"translations": [
                {"iso_639_1": "fr", "data": {"title": ""}}, {"iso_639_1": "de", "data": {"title": name}},
            ]}})
        };
        let films = vec![
            film(1, "Harbour Lights", "1994-05-01", 9000),
            film(2, "Harbour Lights", "2011-05-01", 300),
            film(3, "Harbour Lights", "2012-05-01", 4),
            film(4, "Harbour Lights", "", 0),
            film(5, "Harbour Lights Forever", "1994-01-01", 20),
            film(6, "Harbour Lights", "1931-01-01", 1),
            film(10, "Night Train", "1979-01-01", 5000),
            film(11, "Night Train II", "1981-01-01", 4000),
            film(12, "Night Train: Part Three", "1984-01-01", 3000),
            film(20, "Salt & Stone", "2003-01-01", 50),
            film(30, "Se\u{f1}or \u{141}ukasz: Vol. 2", "2006-01-01", 50),
            with(
                film(40, "Silent Gate", "1952-01-01", 2000),
                json!({"original_title": "\u{9759}\u{304b}\u{306a}\u{9580}"}),
            ),
            // One is better known under a name that is also that of another.
            with(
                film(50, "Undertow", "1994-01-01", 16000),
                named(&["The Diver"]),
            ),
            film(51, "The Diver", "1981-01-01", 600),
            film(52, "The Diver", "2003-01-01", 2),
            with(film(53, "Below", "2004-01-01", 900), named(&["The Diver"])),
            with(
                film(60, "The Baker", "1972-01-01", 20000),
                translated("Der B\u{e4}cker"),
            ),
            film(70, "Twelve Lanterns", "1957-01-01", 10),
            with(film(80, "Pebble", "2010-01-01", 900), json!({"runtime": 7})),
            film(90, "Comet", "2009-01-01", 8000),
            film(91, "Moth", "2009-01-01", 900),
            with(
                film(92, "Harlequin", "1999-01-01", 5000),
                json!({"adult": true}),
            ),
            film(93, "Twins", "2005-01-01", 2000),
            // More of them than fit on a page.
            film(100, "Moon Song", "1960-01-01", 50),
            film(101, "Moon River", "1960-01-01", 50),
            film(102, "Moon Dance", "1960-01-01", 50),
            film(103, "Moon Child", "1960-01-01", 50),
            film(104, "Moon", "1960-01-01", 3),
            film(94, "Twins", "2005-06-01", 20),
            // A well-known one and others that nobody knows, and the same but not by as much.
            film(110, "Glacier", "1998-01-01", 1000),
            film(111, "Glacier", "1998-06-01", 10),
            film(112, "Glacier", "1970-01-01", 0),
            film(113, "Ember", "1998-01-01", 999),
            film(114, "Ember", "1998-06-01", 9),
            film(115, "Willow Bay", "1998-01-01", 1099),
            film(116, "Willow Bay", "1998-06-01", 11),
            film(117, "Old Mill", "2005-01-01", 9000),
            film(118, "Old Mill", "2005-06-01", 5000),
            film(119, "Tin Roof", "2004-01-01", 9000),
            film(120, "Tin Roof", "2005-01-01", 2),
            film(121, "Tin Roof", "2005-06-01", 1),
            film(122, "Paper Sun", "2004-01-01", 9000),
            film(123, "Paper Sun", "2006-01-01", 2),
            with(
                film(124, "North Pier", "2004-01-01", 90_000),
                named(&["Glass Hill"]),
            ),
            film(125, "Glass Hill", "2010-01-01", 5000),
            film(126, "Glass Hill", "2011-01-01", 5),
            film(127, "Glass Hill", "2012-01-01", 4),
            film(128, "Glass Hill", "2013-01-01", 3),
            film(129, "Glass Hill", "2014-01-01", 2),
            film(95, "Spider-Clan", "2002-01-01", 2000),
            with(
                film(96, "Odd", "2001-01-01", 2000),
                json!({"release_date": null, "runtime": null}),
            ),
        ];
        let stand = Stand::with(films).await;
        let (server, _, _) = stand.server().await;
        let run = Run {
            app: &server.app,
            client: client().unwrap(),
        };
        let (sure, unsure, nothing) = (Answer::Sure, || Answer::Unsure, || Answer::Nothing);
        for (name, year, minutes, expected) in [
            // The same name with another year, and a year that is one off.
            ("Harbour Lights", Some(1994), 100, sure(1)),
            ("HARBOUR LIGHTS", Some(1995), 100, sure(1)),
            ("Harbour Lights", Some(1993), 100, sure(1)),
            ("Harbour Lights", Some(1931), 100, sure(6)),
            ("Harbour Lights", Some(2011), 100, sure(2)),
            // It can be the one of a year before, which more people know.
            ("Harbour Lights", Some(2012), 100, unsure()),
            ("Harbour Lights", Some(2013), 100, sure(3)),
            ("Harbour Lights", Some(1996), 100, nothing()),
            ("Harbour Lights", None, 100, unsure()),
            ("Harbour", Some(1994), 100, unsure()),
            ("Lights Harbour", Some(1994), 100, unsure()),
            // Numbers of a sequel.
            ("Night Train 2", Some(1981), 100, sure(11)),
            ("Night Train II", Some(1981), 100, sure(11)),
            ("Night Train Two", Some(1981), 100, sure(11)),
            ("Night Train", Some(1979), 100, sure(10)),
            ("Night Train", Some(1981), 100, unsure()),
            ("Night Train 2", Some(1979), 100, unsure()),
            ("Night Train pt 3", Some(1984), 100, sure(12)),
            ("12 Lanterns", Some(1957), 100, sure(70)),
            // Signs and accents.
            ("Salt and Stone", Some(2003), 100, sure(20)),
            ("Salt & Stone", Some(2003), 100, sure(20)),
            ("Salt Stone", Some(2003), 100, sure(20)),
            ("Senor Lukasz Volume 2", Some(2006), 100, sure(30)),
            ("Spider Clan", Some(2002), 100, sure(95)),
            // Names from elsewhere.
            (
                "\u{9759}\u{304b}\u{306a}\u{9580}",
                Some(1952),
                100,
                sure(40),
            ),
            ("Silent Gate", Some(1952), 100, sure(40)),
            ("Der Backer", Some(1972), 100, sure(60)),
            ("Der Backer", None, 100, sure(60)),
            ("The Diver", Some(1994), 100, sure(50)),
            ("The Diver", Some(1981), 100, sure(51)),
            ("The Diver", Some(2003), 100, unsure()),
            // How long the file is.
            ("Pebble", Some(2010), 7, sure(80)),
            ("Pebble", Some(2010), 0, sure(80)),
            ("Pebble", Some(2010), 90, unsure()),
            // Exactly twice, exactly half, and a minute less than that.
            ("Harbour Lights", Some(1994), 200, unsure()),
            ("Harbour Lights", Some(1994), 50, unsure()),
            ("Harbour Lights", Some(1994), 199, sure(1)),
            ("Harbour Lights", Some(1994), 51, sure(1)),
            ("Harbour Lights", Some(1994), 190, sure(1)),
            ("Harbour Lights", Some(1994), 7, unsure()),
            // Without a year only what everyone knows.
            ("Comet", None, 100, sure(90)),
            ("Comet", None, 10, unsure()),
            ("Moth", None, 100, unsure()),
            ("Moth", Some(2009), 100, sure(91)),
            // Two in one year.
            ("Twins", Some(2005), 100, sure(93)),
            ("Glacier", Some(1998), 100, sure(110)),
            ("Glacier", Some(1999), 100, sure(110)),
            ("Glacier", None, 100, sure(110)),
            ("Glacier", None, 10, unsure()),
            ("Glacier", Some(1998), 10, unsure()),
            ("Ember", Some(1998), 100, unsure()),
            ("Ember", None, 100, unsure()),
            ("Willow Bay", Some(1998), 100, unsure()),
            ("Willow Bay", None, 100, unsure()),
            ("Old Mill", Some(2005), 100, unsure()),
            ("Old Mill", None, 100, unsure()),
            // Its year says that it is one of the others.
            ("Tin Roof", Some(2005), 100, unsure()),
            ("Paper Sun", Some(2005), 100, sure(122)),
            // More people know another one by this name, which only a closer look shows.
            ("Glass Hill", None, 100, unsure()),
            ("Moon", Some(1960), 100, sure(104)),
            // Nobody knows when.
            ("Odd", Some(2001), 100, unsure()),
            ("Odd", None, 100, sure(96)),
            // Nothing there, or nothing for us.
            ("Harlequin", Some(1999), 100, nothing()),
            ("Nothing Like It", Some(2001), 100, nothing()),
            ("Comet", Some(1950), 100, nothing()),
            ("  ", Some(1950), 100, nothing()),
        ] {
            let title = Due {
                id: String::new(),
                library_id: String::new(),
                name: name.to_owned(),
                part: None,
                year,
                tmdb_id: None,
                search_name: String::new(),
                key: String::new(),
                is_matched: false,
                duration_ms: Some(minutes * 60_000),
            };
            let found = match run.find(&title).await.unwrap() {
                Answer::Sure(film) => Answer::Sure(film.id),
                Answer::Unsure => Answer::Unsure,
                Answer::Nothing => Answer::Nothing,
            };
            assert_eq!(found, expected, "{name} {year:?} {minutes}");
            // One part of a film has only a part of its length.
            if minutes == 7 && name == "Harbour Lights" {
                let title = Due {
                    part: Some(1),
                    ..title
                };
                let found = run.find(&title).await.unwrap();
                assert!(matches!(found, Answer::Sure(film) if film.id == 1));
            }
        }
        let asked = stand.heard();
        let never =
            |what: &String| what.contains("/search/") && !what.contains("include_adult=false");
        assert!(
            !asked.iter().any(never) && !asked.iter().any(|what| what.starts_with("/movie/92"))
        );
    }

    /// There can be more than it looks at, and the well-known ones decide.
    #[test]
    fn the_films_that_more_people_know_are_looked_at_before_the_rest() {
        let mut films: Vec<Film> = Vec::new();
        for (id, title, votes) in (1..=9)
            .map(|id| (id, "Glass Hill", id))
            .chain([(10, "Glass Hill", 5000), (11, "North Pier", 90_000)])
        {
            let film = film(id, title, "2010-01-01", votes);
            films.push(serde_json::from_value(film).unwrap());
        }
        for year in [None, Some(2010)] {
            let wanted = Wanted {
                name: plain("Glass Hill"),
                year,
                duration_ms: None,
            };
            assert_eq!(wanted.candidates(&films), [10, 11, 9, 8, 7]);
        }
    }

    #[test]
    fn names_are_the_same_however_people_write_them() {
        for (one, other) in [
            ("Rocky II", "rocky 2"),
            ("Part One", "Pt. I"),
            ("Fast & Slow", "Fast and Slow"),
            ("Twenty Days", "20 Days"),
            ("Film\u{b3}", "Film 3"),
            ("H\u{f8}st \u{e6}ble", "Host Aeble"),
            ("\u{131}\u{df}", "iss"),
            ("???", " ??? "),
        ] {
            assert_eq!(plain(one), plain(other), "{one} {other}");
        }
        for (one, other) in [
            ("X", "10"),
            ("Part 2 1", "Part 21"),
            ("Film", "Film 2"),
            ("The Film", "Film"),
            ("???", "!!!"),
            ("Film II", "Film III"),
        ] {
            assert_ne!(plain(one), plain(other), "{one} {other}");
        }
    }

    #[tokio::test]
    async fn a_found_film_gets_everything_and_is_asked_for_again_in_time() {
        let changes = json!({
            "original_title": "Hafenlichter", "translations": {"translations": [{"data": {"title": "Feux du port"}}]},
        });
        let stand = Stand::with(vec![with(
            film(1, "The Harbour Lights 2", "1994-05-01", 9),
            changes,
        )])
        .await;
        let (server, _, films) = stand.server().await;
        add(&server, &films, "feux du port", Some(1995)).await;
        add(&server, &films, "holiday", Some(2020)).await;
        run(&server).await.unwrap();
        // A sign-in doesn't last for months.
        let get = async |what: &str| {
            let admin = server.admin().await;
            server
                .ask(&admin, &format!("GET {what}"), Value::Null)
                .await
        };
        let shown = get("/v1/titles/feux-du-port").await.body;
        for (name, expected) in [
            ("name", json!("The Harbour Lights 2")),
            ("year", json!(1994)),
            ("description", json!("About The Harbour Lights 2.")),
            ("age_rating", json!(13)),
            ("runtime_ms", json!(6_000_000)),
            ("match", json!("matched")),
        ] {
            assert_eq!(shown[name], expected, "{name}");
        }
        for (picture, width) in [("poster", 342), ("poster", 780), ("backdrop", 1280)] {
            let address = shown[picture].as_str().unwrap();
            let answer = get(&format!("{address}?width={width}")).await;
            assert_eq!(answer.status, 200, "{picture}");
        }
        let sorted: String = sqlx::query_scalar("SELECT sort_name FROM titles WHERE tmdb_id = 1")
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(sorted, sort_name("The Harbour Lights 2", None));
        let found = async |search: &str| {
            let page = get(&format!("/v1/titles?search={search}")).await;
            page.body["titles"].as_array().unwrap().len()
        };
        for name in ["harbour", "hafen", "feux"] {
            assert_eq!(found(name).await, 1, "{name}");
        }
        assert_eq!(state(&server, "holiday").await, json!(["none", null, 1]));

        // As much as possible at once, and the key only where it belongs.
        let mut heard = std::mem::take(&mut *stand.heard.lock().unwrap());
        heard.sort_unstable();
        for (what, key) in &heard {
            let is_picture = what.starts_with("/w");
            let expected = if is_picture {
                ""
            } else {
                "Bearer eyJMARKED.MARKED.MARKED"
            };
            assert_eq!(key, expected, "{what}");
            assert!(!what.contains("MARKED"));
        }
        let heard: Vec<_> = heard.iter().map(|(what, _)| &**what).collect();
        let all =
            "?language=en-US&append_to_response=release_dates%2Calternative_titles%2Ctranslations";
        let expected = [
            &*format!("/movie/1{all}"),
            "/search/movie?query=feux+du+port&include_adult=false&language=en-US&page=1",
            "/search/movie?query=holiday&include_adult=false&language=en-US&page=1",
            "/w1280/backdrop1.jpg",
            "/w342/poster1.jpg",
            "/w780/poster1.jpg",
        ];
        assert_eq!(heard, expected);

        run(&server).await.unwrap();
        assert_eq!(stand.heard(), [""; 0]);
        // One that wasn't found after a week, and one that was after 5 months, by its ID.
        server.app.clock.move_on(days(8));
        run(&server).await.unwrap();
        let heard = stand.heard();
        assert!(
            heard.len() == 1 && heard[0].contains("holiday"),
            "{heard:?}"
        );
        server.app.clock.move_on(days(143));
        run(&server).await.unwrap();
        let heard = stand.heard();
        assert!(
            !heard.iter().any(|what| what.contains("query=feux")),
            "{heard:?}"
        );
        assert!(heard.contains(&format!("/movie/1{all}")), "{heard:?}");
        // It can still be found by the name of its file.
        assert_eq!(found("feux").await, 1);

        // Nobody answers for a month: what came from TMDb may not stay longer.
        server.app.clock.move_on(days(179));
        stand.says(|_| says(500, ""));
        run(&server).await.unwrap_err();
        assert!(get("/v1/titles/feux-du-port").await.body["poster"].is_string());
        server.app.clock.move_on(days(2));
        run(&server).await.unwrap_err();
        let shown = get("/v1/titles/feux-du-port").await.body;
        assert_eq!(shown["name"], "The Harbour Lights 2");
        for name in ["description", "age_rating", "poster", "backdrop"] {
            assert_eq!(shown[name], Value::Null, "{name}");
        }
        let cache = &server.app.restores.settings.folders.cache;
        assert!(!picture_folder(cache, "feux-du-port").is_some_and(|folder| folder.exists()));

        // The film is gone from TMDb.
        stand.is_itself();
        run(&server).await.unwrap();
        stand.says(|what| {
            what.starts_with("/movie/")
                .then(|| says(404, "{}"))
                .flatten()
        });
        server.app.clock.move_on(days(151));
        run(&server).await.unwrap();
        assert_eq!(
            state(&server, "feux-du-port").await,
            json!(["none", null, 1])
        );
        let shown = get("/v1/titles/feux-du-port").await.body;
        for name in ["description", "age_rating", "poster", "backdrop"] {
            assert_eq!(shown[name], Value::Null, "{name}");
        }
    }

    #[tokio::test]
    async fn an_id_in_the_name_of_a_file_counts_if_there_is_such_a_film() {
        let stand = Stand::with(vec![
            film(1, "Harbour Lights", "1994-05-01", 9000),
            film(2, "Something Else", "2001-05-01", 1),
            with(
                film(3, "Harlequin", "1999-01-01", 5),
                json!({"adult": true}),
            ),
        ])
        .await;
        let (server, _, films) = stand.server().await;
        for (name, year) in [
            ("by-id", None),
            ("Harbour Lights", Some(1994)),
            ("Harlequin", Some(1999)),
        ] {
            add(&server, &films, name, year).await;
        }
        sql(
            &server,
            "UPDATE titles SET tmdb_id = 2 WHERE id = 'by-id';
             UPDATE titles SET tmdb_id = 777 WHERE id = 'Harbour-Lights';
             UPDATE titles SET tmdb_id = 3 WHERE id = 'Harlequin'",
        )
        .await;
        run(&server).await.unwrap();
        for (title, expected) in [
            ("by-id", json!(["matched", 2, 1])),
            ("Harbour-Lights", json!(["matched", 1, 1])),
            ("Harlequin", json!(["none", 3, 1])),
        ] {
            assert_eq!(state(&server, title).await, expected, "{title}");
        }
    }

    #[tokio::test]
    async fn an_unsure_match_shows_nothing_of_the_other_film() {
        let stand = Stand::with(vec![film(1, "Harbour Lights", "2001-05-01", 9000)]).await;
        let (server, admin, films) = stand.server().await;
        add(&server, &films, "Harbour", Some(2001)).await;
        // Taken from the film.
        let taken = vec![(1280, b"\xff\xd8\xff".to_vec())];
        let taken = pictures::keep(
            &server.app,
            "Harbour",
            Picture::Backdrop,
            taken,
            Source::File("Harbour", "Harbour"),
        )
        .await;
        run(&server).await.unwrap();
        let shown = server.ask(&admin, "GET /v1/titles/Harbour", Value::Null);
        let shown = shown.await.body;
        assert_eq!(state(&server, "Harbour").await, json!(["unsure", null, 1]));
        assert_eq!(
            (&shown["name"], &shown["year"]),
            (&json!("Harbour"), &json!(2001))
        );
        for name in ["description", "age_rating", "poster"] {
            assert_eq!(shown[name], Value::Null, "{name}");
        }
        let backdrop = shown["backdrop"].as_str().unwrap();
        assert!(backdrop.ends_with(&taken.unwrap().unwrap()));
    }

    #[tokio::test]
    async fn two_titles_that_are_one_film_become_one_and_nobody_is_stopped() {
        let film = film(1, "Harbour Lights", "1994-05-01", 9000);
        let film = with(
            film,
            json!({"alternative_titles": {"titles": [{"title": "Hafenlichter"}]}}),
        );
        let stand = Stand::with(vec![film]).await;
        let (server, admin, films) = stand.server().await;
        let others = server.add_library(&admin, "Others").await;
        add(&server, &films, "Harbour Lights", Some(1994)).await;
        add(&server, &films, "Hafenlichter", Some(1994)).await;
        add(&server, &others, "harbour lights", Some(1994)).await;
        for (id, part) in [
            ("harbour_lights", 1),
            ("harbour__lights", 2),
            ("Harbour_Lights", 1),
        ] {
            add(&server, &films, id, Some(1994)).await;
            let set = sqlx::query("UPDATE titles SET part = ? WHERE id = ?");
            set.bind(part)
                .bind(id)
                .execute(&server.app.db)
                .await
                .unwrap();
        }
        // The older one has no file right now.
        sql(
            &server,
            "UPDATE titles SET added_at = rowid; UPDATE files SET missing_since = 1 WHERE id = 'Harbour-Lights';
             UPDATE titles SET missing_since = 1 WHERE id = 'Harbour-Lights'",
        )
        .await;
        let started = server
            .ask(
                &admin,
                "POST /v1/me/playback",
                json!({"title_id": "Hafenlichter"}),
            )
            .await;
        let address = format!("GET {}", started.body["address"].as_str().unwrap());
        // For someone who has a place in both, the one that changed last stays, whichever title that is from.
        for name in ["sam", "robin"] {
            server.add(&admin, name, "regular").await;
        }
        sql(
            &server,
            "INSERT INTO progress SELECT a.id, t.id, 60000, 0, iif(a.name = 'sam', 1, 3), 1 FROM accounts a, titles t
                 WHERE t.id = 'Harbour-Lights' AND a.name <> 'alex';
             INSERT INTO progress SELECT id, 'Hafenlichter', 0, 1, 2, 1 FROM accounts",
        )
        .await;
        run(&server).await.unwrap();

        let places: Vec<(String, String, i64, bool)> = sqlx::query_as(
            "SELECT name, title_id, position_ms, is_watched FROM progress JOIN accounts ON id = account_id ORDER BY 1",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        let place = |name: &str, position, is| (name.into(), "Harbour-Lights".into(), position, is);
        let expected = [
            place("alex", 0, true),
            place("robin", 60000, false),
            place("sam", 0, true),
        ];
        assert_eq!(places, expected);
        let left: Vec<(String, i64, bool)> = sqlx::query_as(
            "SELECT id, (SELECT count(*) FROM files WHERE title_id = titles.id), missing_since IS NULL
             FROM titles ORDER BY added_at",
        )
        .fetch_all(&server.app.db)
        .await
        .unwrap();
        let left: Vec<_> = left
            .iter()
            .map(|(id, files, is)| (&**id, *files, *is))
            .collect();
        let expected = [
            ("Harbour-Lights", 2, true),
            ("harbour-lights", 1, true),
            ("harbour_lights", 2, true),
            ("harbour__lights", 1, true),
        ];
        assert_eq!(left, expected);
        assert_eq!(
            state(&server, "Harbour-Lights").await,
            json!(["matched", 1, 1])
        );
        let film = server.ask_with(&address, Value::Null, &[]).await;
        assert_eq!(film.status, 200);
    }

    #[tokio::test]
    async fn another_country_gives_other_age_ratings() {
        let stand = Stand::with(vec![film(1, "Harbour Lights", "1994-05-01", 9000)]).await;
        let (mut server, admin, films) = stand.server().await;
        add(&server, &films, "Harbour Lights", Some(1994)).await;
        for (country, expected) in [("US", 13), ("DE", 16), ("FR", 13)] {
            stand.stand_in(&mut server, country);
            // As at the start.
            follow_country(&server.app).await.unwrap();
            run(&server).await.unwrap();
            let what = "GET /v1/titles/Harbour-Lights";
            let shown = server.ask(&admin, what, Value::Null).await.body;
            assert_eq!(shown["age_rating"], expected, "{country}");
        }
    }

    /// The owner took the key away, or restored a backup on a machine that has none.
    #[tokio::test]
    async fn without_a_key_no_old_age_rating_stays() {
        for is_restored in [false, true] {
            let stand = Stand::with(vec![film(1, "Comet", "1994-05-01", 9000)]).await;
            let (mut server, admin, library) = stand.server().await;
            add(&server, &library, "Comet", Some(1994)).await;
            let sam = server.add(&admin, "sam", "regular").await;
            let rights = json!({"libraries": [library], "rating_cap": 13});
            server.change(&admin, &sam, rights).await;
            let sees = async |server: &TestServer| {
                let sam = server.sign_in("sam", PASSWORD).await;
                let page = server.ask(&sam, "GET /v1/titles", Value::Null).await;
                page.body["titles"].as_array().unwrap().len()
            };
            let rating = async |server: &TestServer| {
                let shown = "SELECT age_rating FROM titles";
                let shown: Option<u8> = sqlx::query_scalar(shown)
                    .fetch_one(&server.app.db)
                    .await
                    .unwrap();
                shown
            };
            run(&server).await.unwrap();
            assert_eq!(sees(&server).await, 1);
            fs::remove_file(server.config().join("secrets").join(KEY)).unwrap();
            if is_restored {
                // As a restore does.
                sql(
                    &server,
                    "UPDATE titles SET tmdb_at = NULL; DELETE FROM jobs",
                )
                .await;
            }
            // The same country again takes nothing.
            follow_country(&server.app).await.unwrap();
            run(&server).await.unwrap();
            assert_eq!(rating(&server).await, Some(13));

            server.app.clock.move_on(days(179));
            run(&server).await.unwrap();
            assert_eq!(rating(&server).await, Some(13));
            server.app.clock.move_on(days(2));
            run(&server).await.unwrap();
            assert_eq!(rating(&server).await, None);

            // Another country, where 13 can be too young: at once, before anyone asks.
            save_key(&server.app.tmdb, &LONG_KEY.into()).unwrap();
            run(&server).await.unwrap();
            assert_eq!(sees(&server).await, 1);
            fs::remove_file(server.config().join("secrets").join(KEY)).unwrap();
            stand.stand_in(&mut server, "DE");
            follow_country(&server.app).await.unwrap();
            assert_eq!((sees(&server).await, rating(&server).await), (0, None));
            let wanted: bool = sqlx::query_scalar("SELECT is_wanted FROM jobs WHERE name = ?")
                .bind(JOB)
                .fetch_one(&server.app.db)
                .await
                .unwrap();
            assert!(wanted);
        }
    }

    /// Everything about it would be about the other film, the age rating too.
    #[tokio::test]
    async fn an_answer_about_another_film_than_the_one_asked_for_is_no_answer() {
        for other in [
            film(2, "Comet", "1994-05-01", 9000),
            with(film(1, "Comet", "1994-05-01", 9000), json!({"id": null})),
            {
                let mut film = film(1, "Comet", "1994-05-01", 9000);
                film.as_object_mut().unwrap().remove("id");
                film
            },
        ] {
            let stand = Stand::with(vec![film(1, "Comet", "1994-05-01", 9000)]).await;
            let (server, _, library) = stand.server().await;
            add(&server, &library, "by-id", None).await;
            add(&server, &library, "Comet", Some(1994)).await;
            sql(&server, "UPDATE titles SET tmdb_id = 1 WHERE id = 'by-id'").await;
            let body = other.to_string();
            stand.says(move |what| {
                what.starts_with("/movie/")
                    .then(|| says(200, &body))
                    .flatten()
            });
            run(&server).await.unwrap_err();
            assert_eq!(state(&server, "by-id").await, json!(["none", 1, 1]));
            assert_eq!(state(&server, "Comet").await, json!(["none", null, 1]));
        }
    }

    /// The search has films whose details don't come, and one more than are looked at closely.
    #[tokio::test]
    async fn what_only_a_search_said_about_a_film_is_not_enough() {
        for id in [6, 0, -6] {
            let mut all: Vec<_> = (1..=5)
                .map(|id| film(id, "Comet", "1994-05-01", 9))
                .collect();
            all.push(with(film(6, "Comet", "1994-05-01", 1), json!({"id": id})));
            let stand = Stand::with(Vec::new()).await;
            stand.says(move |what| {
                if what.starts_with("/movie/") {
                    return says(404, "{}");
                }
                what.starts_with("/search/")
                    .then(|| says(200, &json!({"results": all, "total_pages": 1}).to_string()))
                    .flatten()
            });
            let (server, _, library) = stand.server().await;
            add(&server, &library, "Comet", Some(1994)).await;
            run(&server).await.unwrap();
            assert_eq!(
                state(&server, "Comet").await,
                json!(["unsure", null, 1]),
                "{id}"
            );
        }
    }

    #[tokio::test]
    async fn a_key_that_is_taken_back_in_the_middle_ends_the_run() {
        let films = |count| (1..=count).map(|n| film(n, &format!("Film{n}"), "1994-05-01", 9));
        let stand = Stand::with(films(20).collect()).await;
        let (server, admin, library) = stand.server().await;
        for n in 1..=20 {
            add(&server, &library, &format!("Film{n}"), Some(1994)).await;
        }
        let asked = async || server.ask(&admin, "GET /v1/tmdb", Value::Null).await.body;
        let count = async |what: &'static str| {
            let count: i64 = sqlx::query_scalar(what)
                .fetch_one(&server.app.db)
                .await
                .unwrap();
            count
        };
        const MATCHED: &str =
            "SELECT count(*) FROM titles WHERE \"match\" = 'matched' AND tmdb_at IS NOT NULL";

        let key = server.config().join("secrets/tmdb-key");

        // By TMDb, after a few films.
        let answers = AtomicUsize::new(0);
        stand.says(move |what| {
            let is_over = !what.starts_with("/w") && answers.fetch_add(1, SeqCst) >= 12;
            is_over.then(|| says(401, "MARKED")).flatten()
        });
        let error = run(&server).await.unwrap_err().to_string();
        assert_eq!(error, Problem::KeyRefused.message());
        assert_eq!(asked().await["problem"]["code"], "key_refused");
        fs::rename(&key, key.with_extension("away")).unwrap();
        let gone = json!({"has_key": false, "problem": null});
        assert_eq!(asked().await, gone);
        fs::rename(key.with_extension("away"), &key).unwrap();
        let before = count(MATCHED).await;
        assert!((1..20).contains(&before), "{before}");
        // No more than were under way.
        assert!(stand.heard().len() < 12 + 3 * 6 + AT_ONCE);
        let wanted = "SELECT is_wanted FROM jobs WHERE name = 'take pictures from films'";
        assert_eq!(count(wanted).await, 1);

        // By the owner. It is no problem, and it goes on with the next one.
        let answers = AtomicUsize::new(0);
        stand.says(move |_| {
            if answers.fetch_add(1, SeqCst) == 6 {
                fs::remove_file(&key).unwrap();
            }
            None
        });
        run(&server).await.unwrap();
        assert!((before..20).contains(&count(MATCHED).await));
        assert_eq!(asked().await, gone);
        save_key(&server.app.tmdb, &SHORT_KEY.into()).unwrap();
        stand.is_itself();
        stand.heard();
        run(&server).await.unwrap();
        assert_eq!(count(MATCHED).await, 20);
        assert_eq!(asked().await, json!({"has_key": true, "problem": null}));
        // The short key goes in the address, and not to the host of the pictures.
        for what in stand.heard() {
            let has_key = what.contains(&format!("&api_key={SHORT_KEY}"));
            assert_eq!(has_key, !what.starts_with("/w"), "{what}");
        }
    }

    #[tokio::test]
    async fn no_answer_is_tried_again_and_then_left_for_later() {
        let films = |count| (1..=count).map(|n| film(n, &format!("Film{n}"), "1994-05-01", 9));
        let stand = Stand::with(films(20).collect()).await;
        let (server, admin, library) = stand.server().await;
        for n in 1..=20 {
            add(&server, &library, &format!("Film{n}"), Some(1994)).await;
        }
        let problem = async || {
            let answer = server.ask(&admin, "GET /v1/tmdb", Value::Null).await;
            answer.body["problem"]["code"].clone()
        };
        // Nothing works: it doesn't ask for all of them.
        stand.says(|_| says(503, "MARKED"));
        let error = run(&server).await.unwrap_err().to_string();
        assert!(
            error.contains("503") && !error.contains("MARKED"),
            "{error}"
        );
        assert_eq!(problem().await, "no_answer");
        let heard = stand.heard().len();
        let each = WAITS.len() + 1;
        assert!((MOST_FAILURES * each..=(MOST_FAILURES + AT_ONCE) * each).contains(&heard));

        // One film goes wrong each time, and one picture. The others get everything.
        stand.says(|what| {
            let is_wrong = what.starts_with("/movie/7?") || what == "/w780/poster9.jpg";
            is_wrong.then(|| says(500, "")).flatten()
        });
        run(&server).await.unwrap_err();
        assert_eq!(problem().await, Value::Null);
        assert_eq!(state(&server, "Film7").await, json!(["none", null, 0]));
        assert_eq!(state(&server, "Film9").await, json!(["matched", 9, 0]));
        assert_eq!(state(&server, "Film8").await, json!(["matched", 8, 1]));

        // Nobody is there. What the job says is in the log and in the list of jobs.
        save_key(&server.app.tmdb, &SHORT_KEY.into()).unwrap();
        let mut tmdb = Tmdb::new(&server.app.restores.settings);
        tmdb.waits = [Duration::ZERO; 3];
        let mut app = server.app.clone();
        app.tmdb = Arc::new(tmdb);
        let error = format!("{:#}", get_information(app).await.unwrap_err());
        assert!(
            !error.contains(SHORT_KEY) && !error.contains("127.0.0.1"),
            "{error}"
        );

        // The third try works.
        stand.heard();
        let tries = AtomicUsize::new(0);
        stand.says(move |_| {
            (tries.fetch_add(1, SeqCst) < 2)
                .then(|| says(500, ""))
                .flatten()
        });
        run(&server).await.unwrap();
        for title in ["Film7", "Film9"] {
            assert_eq!(state(&server, title).await[2], 1, "{title}");
        }
        // Only the two that were missing.
        let heard = stand.heard();
        assert!(
            !heard.iter().any(|what| what.contains("Film8")),
            "{heard:?}"
        );
    }

    #[tokio::test]
    async fn too_many_questions_means_waiting_as_long_as_told() {
        let stand = Stand::with(Vec::new()).await;
        let (server, _, _) = stand.server().await;
        let tmdb = &server.app.tmdb;
        for (told, expected) in [
            (Some("70"), 70),
            (None, 10),
            (Some("soon"), 10),
            (Some("999999999"), 3600),
        ] {
            stand.says(move |_| {
                let answer = Response::builder().status(429);
                let answer = match told {
                    Some(told) => answer.header("retry-after", told),
                    None => answer,
                };
                Some(answer.body(Body::empty()).unwrap())
            });
            *tmdb.pace.next.lock().unwrap() = Instant::now();
            let before = Instant::now();
            let (client, key) = (client().unwrap(), LONG_KEY.into());
            let asked = tmdb.ask(&client, "movie/1", &[], &key).await;
            assert!(matches!(asked, Err(Refused::Silent(_))));
            let next = *tmdb.pace.next.lock().unwrap();
            assert!(next >= before + Duration::from_secs(expected), "{told:?}");
            assert!(
                next <= Instant::now() + Duration::from_secs(expected),
                "{told:?}"
            );
        }

        // Nothing goes out before that. Otherwise this request would give up by itself long before.
        stand.is_itself();
        stand.heard();
        let (client, key) = (client().unwrap(), LONG_KEY.into());
        tokio::time::pause();
        let asked = tmdb.ask(&client, "movie/1", &[], &key);
        let too_early = Duration::from_secs(3000);
        assert!(timeout(too_early, asked).await.is_err());
        assert_eq!(stand.heard(), [""; 0]);
    }

    /// The first in line must not keep the others from getting their turn.
    #[tokio::test]
    async fn films_that_tmdb_has_no_good_answer_for_hold_up_no_other() {
        for (status, body, runs) in [
            (400, "{}", 1),
            (422, "{}", 1),
            (200, "[1]", 1),
            (200, "{\"results\": 1}", 1),
            // Nobody knows whose fault that is, so it ends the first run.
            (500, "", 2),
            (403, "", 2),
        ] {
            let stand = Stand::with(vec![film(1, "Comet", "2009-01-01", 9)]).await;
            let (server, admin, library) = stand.server().await;
            // More than one run asks for before it gives up.
            const ODD: usize = MOST_FAILURES + AT_ONCE;
            for n in 1..=ODD {
                add(&server, &library, &format!("Odd{n}"), Some(1994)).await;
            }
            add(&server, &library, "Comet", Some(2009)).await;
            sql(&server, "UPDATE titles SET added_at = rowid").await;
            stand.says(move |what| what.contains("Odd").then(|| says(status, body)).flatten());
            for _ in 0..runs {
                run(&server).await.unwrap_err();
            }
            let comet = state(&server, "Comet").await;
            assert_eq!(comet, json!(["matched", 1, 1]), "{status} {body}");
            if runs > 1 {
                continue;
            }
            // Later they get another try, and TMDb does answer.
            assert_eq!(state(&server, "Odd1").await, json!(["none", null, 1]));
            stand.heard();
            run(&server).await.unwrap();
            assert_eq!(stand.heard(), [""; 0]);
            let shown = server.ask(&admin, "GET /v1/tmdb", Value::Null).await.body;
            assert_eq!(shown["problem"], Value::Null);
            server.app.clock.move_on(days(8));
            server.app.tmdb.set_problem(Some(Problem::NoAnswer));
            run(&server).await.unwrap_err();
            assert_eq!(stand.heard().len(), ODD);
            let shown = server.app.tmdb.problem();
            assert_eq!(shown, None, "{status} {body}");
        }
    }

    #[tokio::test]
    async fn a_film_that_has_everything_keeps_it_when_its_answer_is_no_use() {
        let stand = Stand::with(vec![film(1, "Comet", "2009-01-01", 9)]).await;
        let (server, _, library) = stand.server().await;
        add(&server, &library, "Comet", Some(2009)).await;
        run(&server).await.unwrap();
        server.app.clock.move_on(days(151));
        stand.says(|_| says(200, "{\"adult\": null}"));
        for _ in 0..2 {
            run(&server).await.unwrap_err();
        }
        assert_eq!(server.app.tmdb.problem(), None);
        let left = "SELECT count(*) FROM titles WHERE \"match\" = 'matched' AND poster <> ''
             AND age_rating = 13";
        let left: i64 = sqlx::query_scalar(left)
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(left, 1);
        // TMDb's terms still count.
        server.app.clock.move_on(days(30));
        run(&server).await.unwrap_err();
        let rating: Option<i64> = sqlx::query_scalar("SELECT age_rating FROM titles")
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(rating, None);
    }

    #[tokio::test(start_paused = true)]
    async fn requests_go_out_one_after_another_and_never_too_many() {
        let pace = Pace::new();
        let start = Instant::now();
        for _ in 0..=40 {
            drop(pace.turn().await);
        }
        assert!(start.elapsed() >= Duration::from_secs(1));
        // Everyone waits, also who asks later.
        pace.hold(Duration::from_secs(70));
        let start = Instant::now();
        let mut at_once = Vec::new();
        for _ in 0..AT_ONCE {
            at_once.push(pace.turn().await);
        }
        assert!(start.elapsed() >= Duration::from_secs(70));
        assert!(timeout(days(1), pace.turn()).await.is_err());
        at_once.pop();
        assert!(timeout(days(1), pace.turn()).await.is_ok());
    }

    #[tokio::test]
    async fn an_answer_that_never_ends_is_given_up() {
        let stand = Stand::with(Vec::new()).await;
        stand.says(|_| silence());
        let (server, _, _) = stand.server().await;
        let tmdb = server.app.tmdb.clone();
        let asked = tokio::spawn(async move {
            let client = client().unwrap();
            tmdb.ask(&client, "movie/1", &[], &LONG_KEY.into()).await
        });
        stand.news.notified().await;
        // From here the clock jumps ahead whenever nothing else is left to do.
        tokio::time::pause();
        let given_up = timeout(2 * WHOLE_ANSWER, asked).await;
        let given_up = given_up.expect("it still waits").unwrap();
        assert!(matches!(given_up, Err(Refused::Silent(_))));
    }

    #[tokio::test]
    async fn a_stop_in_the_middle_loses_nothing_and_does_nothing_twice() {
        let films = |count| (1..=count).map(|n| film(n, &format!("Film{n}"), "1994-05-01", 9));
        let stand = Stand::with(films(10).collect()).await;
        let (server, _, library) = stand.server().await;
        for n in 1..=10 {
            let name = format!("Film{n}");
            add(&server, &library, &name, Some(1994)).await;
            let set = sqlx::query("UPDATE titles SET added_at = ? WHERE id = ?");
            set.bind(n)
                .bind(name)
                .execute(&server.app.db)
                .await
                .unwrap();
        }
        // Two get everything, one no backdrop yet, and the others hang at once.
        stand.says(|what| {
            let ends = [
                "Film1&", "Film2&", "Film3&", "/1?", "/2?", "/3?", "r1.", "r2.", "r3.", "p1.",
                "p2.",
            ];
            let goes_on = ends.iter().any(|end| what.contains(end));
            if goes_on { None } else { silence() }
        });
        let going = tokio::spawn(get_information(server.app.clone()));
        let hangs = || {
            let heard = stand.heard.lock().unwrap();
            let is = |what: &str| {
                what.contains("p3.") || (4..=10).any(|n| what.contains(&format!("Film{n}&")))
            };
            heard.iter().filter(|(what, _)| is(what)).count()
        };
        while hangs() < AT_ONCE || state(&server, "Film2").await[2] == 0 {
            stand.news.notified().await;
        }
        going.abort();
        assert!(going.await.unwrap_err().is_cancelled());
        assert_eq!(hangs(), AT_ONCE);
        assert_eq!(state(&server, "Film1").await, json!(["matched", 1, 1]));
        assert_eq!(state(&server, "Film3").await, json!(["matched", 3, 0]));
        stand.is_itself();
        stand.heard();
        run(&server).await.unwrap();
        for n in 1..=10 {
            assert_eq!(
                state(&server, &format!("Film{n}")).await,
                json!(["matched", n, 1])
            );
        }
        let heard = stand.heard();
        let is_again = |what: &String| {
            ["Film1&", "Film2&", "/1?", "/2?"]
                .iter()
                .any(|is| what.contains(is))
        };
        assert!(!heard.iter().any(is_again), "{heard:?}");
    }

    #[tokio::test]
    async fn an_answer_that_is_no_use_changes_nothing_and_goes_nowhere_else() {
        let stand = Stand::with(vec![film(1, "Harbour Lights", "1994-05-01", 9000)]).await;
        let elsewhere = Stand::with(Vec::new()).await;
        let (server, admin, library) = stand.server().await;
        add(&server, &library, "Harbour Lights", Some(1994)).await;
        let redirect = |to: &str| {
            let to = format!("{to}/movie/1?MARKED");
            move || {
                let answer = Response::builder().status(302).header("location", &to);
                Some(answer.body(Body::empty()).unwrap())
            }
        };
        let (away, back) = (redirect(&elsewhere.address), redirect(&stand.address));
        let long = " ".repeat(300 * 1024);
        type Answers = Box<dyn Fn() -> Option<Response> + Send>;
        // Whether it is about this film, so that it counts as asked.
        let answers: [(&str, bool, Answers); 6] = [
            ("makes no sense", false, Box::new(|| says(200, "{\"MARKED"))),
            (
                "makes no sense",
                true,
                Box::new(|| says(200, "[\"MARKED\"]")),
            ),
            ("too long", true, Box::new(move || says(200, &long))),
            ("403", false, Box::new(|| says(403, "MARKED"))),
            ("302", false, Box::new(away)),
            ("302", false, Box::new(back)),
        ];
        for (expected, is_asked, answer) in answers {
            sql(&server, "UPDATE titles SET tmdb_at = NULL").await;
            stand.says(move |_| answer());
            stand.heard();
            let error = format!("{:#}", run(&server).await.unwrap_err());
            assert!(error.contains(expected), "{error}");
            assert!(
                !error.contains("MARKED") && !error.contains("http"),
                "{error}"
            );
            // Asking again brings the same.
            assert_eq!(stand.heard().len(), 1, "{expected}");
            assert_eq!(
                state(&server, "Harbour-Lights").await,
                json!(["none", null, i32::from(is_asked)])
            );
        }

        // A picture that is none. The film gets all the rest.
        let picture = |answer: fn() -> Option<Response>| {
            move |what: &str| what.starts_with("/w780/").then(answer).flatten()
        };
        for answer in [
            (|| says(200, "<svg>")) as fn() -> _,
            || says(200, ""),
            || says(404, ""),
            || says(200, &" ".repeat(pictures::LARGEST + 1)),
        ] {
            sql(&server, "UPDATE titles SET tmdb_at = NULL, poster = NULL").await;
            stand.says(picture(answer));
            run(&server).await.unwrap();
            let what = "GET /v1/titles/Harbour-Lights";
            let shown = server.ask(&admin, what, Value::Null).await.body;
            assert_eq!(shown["poster"], Value::Null);
            assert!(shown["backdrop"].is_string());
            assert_eq!(
                state(&server, "Harbour-Lights").await,
                json!(["matched", 1, 1])
            );
        }
        let away = elsewhere.address.clone();
        sql(&server, "UPDATE titles SET tmdb_at = NULL").await;
        stand.says(move |what| {
            let answer = Response::builder().status(302).header("location", &away);
            what.starts_with("/w")
                .then(|| answer.body(Body::empty()).unwrap())
        });
        run(&server).await.unwrap();
        assert_eq!(elsewhere.heard(), [""; 0]);

        for path in [
            "",
            "/",
            "poster.jpg",
            "/../poster.jpg",
            "//example.com/a.jpg",
            "/a.jpg?b",
            "/a%2f.jpg",
        ] {
            let run = Run {
                app: &server.app,
                client: client().unwrap(),
            };
            stand.heard();
            let got = run
                .get_picture("Harbour-Lights", 1, Picture::Backdrop, Some(path))
                .await;
            assert!(matches!(got, Err(Refused::Useless(_))), "{path}");
            assert_eq!(stand.heard(), [""; 0], "{path}");
        }
    }

    #[tokio::test]
    async fn a_key_is_saved_apart_and_only_when_tmdb_takes_it() {
        let stand = Stand::with(Vec::new()).await;
        let mut server = TestServer::new().await;
        stand.stand_in(&mut server, "US");
        let admin = server.admin().await;
        let state = async || server.ask(&admin, "GET /v1/tmdb", Value::Null).await.body;
        let none = json!({"has_key": false, "problem": null});
        assert_eq!(state().await, none);
        let file = server.config().join("secrets/tmdb-key");
        let set = async |key: &str| {
            let answer = server.ask(&admin, "PUT /v1/tmdb/key", json!({"key": key}));
            let answer = answer.await;
            assert!(!answer.body.to_string().contains("MARKED"));
            answer.status
        };
        for (key, status) in [
            ("two words", 422),
            ("", 422),
            ("MARKED", 409),
            ("eyJ.MARKED", 409),
        ] {
            assert_eq!(set(key).await, status, "{key}");
        }
        // TMDb sees nothing that can't be a key.
        assert_eq!(stand.heard(), [""; 0]);
        for status in [401, 500, 429, 302] {
            stand.says(move |_| says(status, "MARKED"));
            *server.app.tmdb.pace.next.lock().unwrap() = Instant::now();
            assert_eq!(set(LONG_KEY).await, 409, "{status}");
        }
        assert!(!file.exists());
        stand.is_itself();
        *server.app.tmdb.pace.next.lock().unwrap() = Instant::now();
        for key in [LONG_KEY, SHORT_KEY] {
            assert_eq!(set(&format!(" {key}\n")).await, 204);
            assert_eq!(fs::read_to_string(&file).unwrap(), key);
        }
        // As an editor saves it.
        for key in [LONG_KEY, SHORT_KEY] {
            fs::write(&file, format!("{key}\r\n")).unwrap();
            let key = server.app.tmdb.key().unwrap().unwrap();
            assert_eq!(check_key(&server.app.tmdb, &key).await, Ok(()));
        }
        assert_eq!(state().await, json!({"has_key": true, "problem": null}));

        // A backup only says that there was one.
        let backup = server.back_up().await;
        let plan = async || {
            let choice = crate::testing::choice(&backup);
            let plan = server.ask(&admin, "POST /v1/restore", choice.clone()).await;
            assert_eq!(plan.status, 200, "{}", plan.body);
            let attempt = choice["attempt"].as_str().unwrap();
            let cancel = format!("DELETE /v1/restore?attempt={attempt}");
            let cancelled = server.ask(&admin, &cancel, Value::Null).await;
            assert_eq!(cancelled.status, 204, "{}", cancelled.body);
            plan.body["plan"]["type_again"].clone()
        };
        assert_eq!(plan().await, json!([]));
        for status in [204, 404] {
            let removed = server.ask(&admin, "DELETE /v1/tmdb/key", Value::Null);
            assert_eq!(removed.await.status, status);
        }
        assert_eq!(state().await, none);
        assert_eq!(plan().await, json!(["tmdb_key"]));
    }

    #[tokio::test]
    async fn people_with_a_rating_cap_see_a_film_once_its_rating_is_known() {
        let mut unrated = film(2, "Moth", "1994-05-01", 9);
        unrated["release_dates"]["results"][0]["release_dates"][0]["certification"] = json!("NR");
        unrated["release_dates"]["results"][1] = json!({"iso_3166_1": "XX"});
        let stand = Stand::with(vec![film(1, "Comet", "1994-05-01", 9), unrated]).await;
        let (server, admin, library) = stand.server().await;
        add(&server, &library, "Comet", Some(1994)).await;
        add(&server, &library, "Moth", Some(1994)).await;
        let sam = server.add(&admin, "sam", "regular").await;
        let rights = json!({"libraries": [library], "rating_cap": 13});
        server.change(&admin, &sam, rights).await;
        let sam = server.sign_in("sam", PASSWORD).await;
        let sees = async || {
            let page = server.ask(&sam, "GET /v1/titles", Value::Null).await.body;
            let titles = page["titles"].as_array().unwrap().iter();
            titles
                .map(|title| title["name"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(sees().await, [""; 0]);
        run(&server).await.unwrap();
        assert_eq!(sees().await, ["Comet"]);
    }

    /// Real files, a look, and then TMDb.
    struct Films {
        stand: Stand,
        server: TestServer,
        admin: String,
        library: String,
        folder: PathBuf,
    }

    impl Films {
        async fn new() -> Self {
            let german = json!({"alternative_titles": {"titles": [{"title": "Hafenlichter"}]}, "runtime": 0});
            let stand = Stand::with(vec![
                with(film(1, "Harbour Lights", "1994-05-01", 9000), german),
                with(
                    film(2, "Night Train", "1979-05-01", 9000),
                    json!({"runtime": 0}),
                ),
            ])
            .await;
            let (server, admin, library) = stand.server().await;
            let folder = server.folder_of(&library).await;
            Self {
                stand,
                server,
                admin,
                library,
                folder,
            }
        }

        /// As if it was copied here an hour ago.
        fn add(&self, name: &str, bytes: &[u8]) {
            let path = self.folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            let file = fs::File::options().write(true).open(path).unwrap();
            let before = std::time::SystemTime::now() - Duration::from_secs(60 * 60);
            file.set_modified(before).unwrap();
        }

        fn rename(&self, from: &str, to: &str) {
            let to = self.folder.join(to);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::rename(self.folder.join(from), to).unwrap();
        }

        async fn look(&self) {
            scan::look_through_all(self.server.app.clone())
                .await
                .unwrap();
        }

        async fn run(&self) {
            run(&self.server).await.unwrap();
        }

        /// Everything about each film that this person sees.
        async fn seen_by(&self, token: &str) -> Vec<Value> {
            let get = async |what: &str| self.server.ask(token, what, Value::Null).await.body;
            let mut all = Vec::new();
            for title in get("GET /v1/titles").await["titles"].as_array().unwrap() {
                let id = title["id"].as_str().unwrap();
                all.push(get(&format!("GET /v1/titles/{id}")).await);
            }
            all
        }

        /// Name, year, age rating and `match` of each.
        async fn films(&self) -> Vec<Value> {
            let all = self.seen_by(&self.admin).await;
            let show = |film: Value| {
                json!([
                    film["name"],
                    film["year"],
                    film["age_rating"],
                    film["match"]
                ])
            };
            all.into_iter().map(show).collect()
        }

        async fn has_picture(&self, address: &Value) -> bool {
            let Some(address) = address.as_str() else {
                return false;
            };
            let width = if address.contains("poster") {
                780
            } else {
                1280
            };
            let what = format!("GET {address}?width={width}");
            self.server
                .ask(&self.admin, &what, Value::Null)
                .await
                .status
                == 200
        }

        /// Someone who may only see films for 13 years and younger.
        async fn sam(&self) -> String {
            let sam = self.server.add(&self.admin, "sam", "regular").await;
            let rights = json!({"libraries": [self.library], "rating_cap": 13});
            self.server.change(&self.admin, &sam, rights).await;
            self.server.sign_in("sam", PASSWORD).await
        }

        /// So that every browser plays all of them.
        async fn all_play(&self) {
            let film = File::default();
            let set = sqlx::query("UPDATE files SET container = ?, tracks = ?")
                .bind(film.container)
                .bind(serde_json::to_string(&film.tracks).unwrap());
            set.execute(&self.server.app.db).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_film_that_was_found_follows_the_name_of_its_file() {
        let films = Films::new().await;
        let sam = films.sam().await;
        films.add("Hafenlichter.1994.1080p.WEB.x264-MADEUP.mkv", b"film");
        films.look().await;
        // Until its age rating is known.
        assert_eq!(films.seen_by(&sam).await, [Value::Null; 0]);
        assert_eq!(
            films.films().await,
            [json!(["Hafenlichter", 1994, null, "none"])]
        );
        films.run().await;
        let harbour = json!(["Harbour Lights", 1994, 13, "matched"]);
        assert_eq!(films.films().await, slice::from_ref(&harbour));
        let seen = films.seen_by(&sam).await;
        assert_eq!(seen.len(), 1);
        assert!(films.has_picture(&seen[0]["poster"]).await);

        // It says the same as before, or what TMDb says: nothing has to be asked again.
        films.stand.heard();
        let mut before = "Hafenlichter.1994.1080p.WEB.x264-MADEUP.mkv";
        for name in [
            "German/Hafenlichter.1994.1080p.WEB.x264-MADEUP.mkv",
            "Hafenlichter (1994)/Hafenlichter (1994).mkv",
            "Hafenlichter (1994).mkv",
            "Harbour Lights (1994)/film.mkv",
        ] {
            films.rename(before, name);
            films.look().await;
            assert_eq!(films.seen_by(&sam).await, seen, "{name}");
            films.run().await;
            assert_eq!(films.stand.heard(), [""; 0], "{name}");
            before = name;
        }

        // Without a year only files in one folder are the same film, but this one was known already.
        films.add("Hafenlichter.mkv", b"without a year");
        films.look().await;
        films.run().await;
        assert_eq!(films.films().await, slice::from_ref(&harbour));
        fs::remove_file(films.folder.join(before)).unwrap();
        films.look().await;
        films.stand.heard();
        films.rename("Hafenlichter.mkv", "Films/Hafenlichter.mkv");
        films.look().await;
        assert_eq!(films.seen_by(&sam).await.len(), 1);
        assert_eq!(films.films().await, [harbour]);
        films.run().await;
        assert_eq!(films.stand.heard(), [""; 0]);
        before = "Films/Hafenlichter.mkv";

        // Another film: nothing of the first may stay, its age rating least of all.
        films.rename(before, "Night Train (1979).mkv");
        films.look().await;
        assert_eq!(films.seen_by(&sam).await, [Value::Null; 0]);
        assert_eq!(
            films.films().await,
            [json!(["Night Train", 1979, null, "none"])]
        );
        films.run().await;
        assert_eq!(
            films.films().await,
            [json!(["Night Train", 1979, 13, "matched"])]
        );
        let now = films.seen_by(&sam).await;
        assert_eq!(now[0]["id"], seen[0]["id"]);
        assert!(films.has_picture(&now[0]["poster"]).await);
        assert!(!films.has_picture(&seen[0]["poster"]).await);
    }

    #[tokio::test]
    async fn two_files_that_tmdb_calls_one_film_stay_one_and_go_on_playing() {
        let films = Films::new().await;
        let sam = films.sam().await;
        films.add("Harbour Lights (1994).mkv", b"english");
        films.add("Hafenlichter (1994).mkv", b"german");
        films.look().await;
        assert_eq!(films.films().await.len(), 2);
        films.run().await;
        films.all_play().await;
        let seen = films.seen_by(&sam).await;
        assert_eq!(seen.len(), 1);
        let start = json!({"title_id": seen[0]["id"]});
        let mut passes = Vec::new();
        for file in ["Harbour", "Hafen"] {
            let started = films
                .server
                .ask(&sam, "POST /v1/me/playback", start.clone());
            let started = started.await;
            assert_eq!(started.status, 201, "{}", started.body);
            let set = "UPDATE playbacks SET file_id = (SELECT id FROM files WHERE path LIKE '%' || ? || '%')
                 WHERE id = ?";
            let set = sqlx::query(set)
                .bind(file)
                .bind(started.body["id"].as_str());
            set.execute(&films.server.app.db).await.unwrap();
            passes.push(format!("GET {}", started.body["address"].as_str().unwrap()));
        }
        let is_one = async |when: &str| {
            assert_eq!(films.seen_by(&sam).await, seen, "{when}");
            for pass in &passes {
                let answer = films.server.ask_with(pass, Value::Null, &[]).await;
                assert_eq!(answer.status, 200, "{when}");
            }
        };
        is_one("after TMDb").await;
        films.look().await;
        is_one("after another look").await;
        films.add("Hafenlichter (1994).mkv", b"a better german one");
        films.look().await;
        films.all_play().await;
        is_one("with a better copy").await;
        for name in ["Harbour Lights (1994).mkv", "Hafenlichter (1994).mkv"] {
            films.rename(name, &format!("1994/{name}"));
            films.look().await;
            is_one(name).await;
        }
        for name in ["Harbour Lights (1994).mkv", "Hafenlichter (1994).mkv"] {
            films.rename(&format!("1994/{name}"), &format!("Films/{name}"));
        }
        films.look().await;
        is_one("with both somewhere else").await;
        // One of them turns out to be another film.
        films.rename(
            "Films/Hafenlichter (1994).mkv",
            "Films/Night Train (1979).mkv",
        );
        films.look().await;
        assert_eq!(films.seen_by(&sam).await[0]["name"], "Harbour Lights");
        assert_eq!(films.films().await.len(), 2);
    }

    /// So its name went by. A better copy says the same again, and that is nothing new.
    #[tokio::test]
    async fn an_id_that_tmdb_doesnt_have_changes_nothing_later() {
        let films = Films::new().await;
        for bytes in [&b"film"[..], b"a better film"] {
            films.add("Harbour Lights (1994) {tmdb-777}.mkv", bytes);
            films.look().await;
            films.run().await;
            let harbour = json!(["Harbour Lights", 1994, 13, "matched"]);
            assert_eq!(films.films().await, [harbour]);
            let is_first = bytes.len() == 4;
            assert_eq!(films.stand.heard().is_empty(), !is_first);
        }
    }

    /// The look has begun when TMDb says that two of the films are one.
    #[tokio::test]
    async fn films_that_become_one_during_a_look_stay_one() {
        let mut films = Films::new().await;
        films.add("Harbour Lights (1994).mkv", b"english");
        films.add("Hafenlichter (1994).mkv", b"german");
        films.look().await;
        let programs = tempfile::tempdir().unwrap();
        let script = ": >\"$home/began\"; while [ ! -e \"$home/go\" ]; do sleep 0.01; done; exec \"$real\" \"$@\"";
        films
            .server
            .use_script(programs.path(), "ffprobe", script)
            .await;
        films.add("Hafenlichter (1994).mkv", b"a better german one");
        let looking = tokio::spawn(scan::look_through_all(films.server.app.clone()));
        // A test that hangs here has failed.
        while !programs.path().join("began").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        films.run().await;
        fs::write(programs.path().join("go"), "").unwrap();
        looking.await.unwrap().unwrap();
        let harbour = json!(["Harbour Lights", 1994, 13, "matched"]);
        assert_eq!(films.films().await, [harbour]);
    }

    /// It was matched under another name, and then TMDb takes that film out.
    #[tokio::test]
    async fn a_film_that_tmdb_no_longer_has_gets_its_files_name_back() {
        let mut films = Films::new().await;
        for name in [
            "Hafenlichter (1994) {tmdb-777}.mkv",
            "Hafenlichter (1994) {tmdb-888}.mkv",
            "Harbour Lights (1995).mkv",
        ] {
            films.add(name, name.as_bytes());
        }
        films.look().await;
        assert_eq!(films.films().await.len(), 3);
        films.run().await;
        // TMDb has no film with one of those IDs, and is sure by the names.
        assert_eq!(
            films.films().await,
            [json!(["Harbour Lights", 1994, 13, "matched"])]
        );
        films.stand.says(|what| {
            what.starts_with("/movie/")
                .then(|| says(404, "{}"))
                .flatten()
        });
        films.server.app.clock.move_on(days(151));
        films.admin = films.server.admin().await;
        films.run().await;
        // What only TMDb had put together comes apart.
        let all =
            "SELECT concat_ws(' ', name, year, sort_name, search_name, tmdb_id, match) FROM titles
             WHERE missing_since IS NULL ORDER BY 1";
        let all: Vec<String> = sqlx::query_scalar(all)
            .fetch_all(&films.server.app.db)
            .await
            .unwrap();
        let expected = [
            "Hafenlichter 1994 hafenlichter hafenlichter 777 none",
            "Hafenlichter 1994 hafenlichter hafenlichter 888 none",
            "Harbour Lights 1995 harbour lights harbour lights none",
        ];
        assert_eq!(all, expected);
        films.look().await;
        assert_eq!(films.films().await.len(), 3);
    }

    /// Programs that tidy up write it there. Nothing new is said by that, so nothing goes, not even for a moment.
    #[tokio::test]
    async fn the_id_that_tmdb_found_changes_nothing_when_it_comes_in_the_name() {
        let films = Films::new().await;
        films.add("Hafenlichter (1994).mkv", b"film");
        films.look().await;
        films.run().await;
        films.stand.heard();
        let harbour = json!(["Harbour Lights", 1994, 13, "matched"]);
        films.rename(
            "Hafenlichter (1994).mkv",
            "Hafenlichter (1994) {tmdb-1}.mkv",
        );
        films.look().await;
        assert_eq!(films.films().await, slice::from_ref(&harbour));
        films.add("Any name (2005) {tmdb-1}.mkv", b"a copy");
        films.look().await;
        assert_eq!(films.films().await, slice::from_ref(&harbour));
        films.run().await;
        assert_eq!(films.stand.heard(), [""; 0]);
    }

    #[tokio::test]
    async fn the_parts_of_a_film_get_the_same_and_stay_apart() {
        let films = Films::new().await;
        for part in [2, 1] {
            let name = format!("Hafenlichter (1994)/Hafenlichter (1994) CD{part}.avi");
            films.add(&name, name.as_bytes());
        }
        films.look().await;
        films.run().await;
        let all = films.seen_by(&films.admin).await;
        for (film, part) in all.iter().zip([1, 2]) {
            assert_eq!(film["name"], "Harbour Lights");
            assert_eq!(
                (&film["part"], &film["age_rating"]),
                (&json!(part), &json!(13))
            );
            assert!(films.has_picture(&film["poster"]).await);
        }
        films.stand.heard();
        films.look().await;
        films.run().await;
        films.rename("Hafenlichter (1994)", "Films/Hafenlichter (1994)");
        films.look().await;
        assert_eq!(films.seen_by(&films.admin).await, all);
        assert_eq!((all.len(), films.stand.heard().len()), (2, 0));
    }

    /// Whatever TMDb is about to say is about the name before.
    #[tokio::test]
    async fn a_film_that_gets_another_name_while_tmdb_is_asked_is_asked_for_again() {
        for (name, while_asking) in [
            ("Harbour Lights (1994).mkv", "/movie/1?"),
            ("Harbour Lights (1994).mkv", "/w342/poster1"),
            ("Harbour Lights (1994).mkv", "/w1280/backdrop1"),
            ("Nobody Knows (1994).mkv", "query=Nobody"),
        ] {
            let films = Films::new().await;
            films.add(name, b"film");
            films.look().await;
            films
                .stand
                .says(move |what| what.contains(while_asking).then(later).flatten());
            let running = tokio::spawn(get_information(films.server.app.clone()));
            films.stand.until_asked(while_asking).await;
            films.rename(name, "Night Train (1979).mkv");
            films.look().await;
            films.stand.go.notify_one();
            running.await.unwrap().unwrap();
            let expected = json!(["Night Train", 1979, null, "none"]);
            assert_eq!(films.films().await, [expected], "{while_asking}");
            let shown = films.seen_by(&films.admin).await;
            assert_eq!(shown[0]["poster"], Value::Null, "{while_asking}");
            assert_eq!(shown[0]["backdrop"], Value::Null, "{while_asking}");
            films.run().await;
            let expected = json!(["Night Train", 1979, 13, "matched"]);
            assert_eq!(films.films().await, [expected], "{while_asking}");
        }
    }

    #[tokio::test]
    async fn tmdbs_pictures_take_the_place_of_those_from_the_film_and_never_the_other_way_round() {
        let mut films = Films::new().await;
        let film = films.server.media().join("film.mp4");
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "testsrc2=s=320x240:d=2", "-c:v", "libx264", "-preset", "ultrafast",
            "-pix_fmt", "yuv420p", film.to_str().unwrap(),
        ]);
        let programs = tempfile::tempdir().unwrap();
        // Only as long as there is a file `hold`.
        let script = "while [ -e \"$home/hold\" ]; do : >\"$home/began\"; sleep 0.01; done; exec \"$real\" \"$@\"";
        films
            .server
            .use_script(programs.path(), "ffmpeg", script)
            .await;
        films.add("Harbour Lights (1994).mp4", &fs::read(film).unwrap());
        films.look().await;
        let key = films.server.config().join("secrets").join(KEY);
        fs::remove_file(&key).unwrap();
        let take = || pictures::take_from_films(films.server.app.clone());
        let shown = async || films.seen_by(&films.admin).await.remove(0);

        // Without a key there is nothing else.
        take().await.unwrap();
        let taken = shown().await;
        assert!(
            films.has_picture(&taken["poster"]).await
                && films.has_picture(&taken["backdrop"]).await
        );
        save_key(&films.server.app.tmdb, &LONG_KEY.into()).unwrap();
        films.run().await;
        let from_tmdb = shown().await;
        for name in ["poster", "backdrop"] {
            assert_ne!(taken[name], from_tmdb[name]);
            assert!(films.has_picture(&from_tmdb[name]).await);
            assert!(!films.has_picture(&taken[name]).await);
        }
        take().await.unwrap();
        assert_eq!(shown().await, from_tmdb);

        // The key comes while FFmpeg works.
        sql(
            &films.server,
            "UPDATE titles SET \"match\" = 'none', tmdb_id = NULL, tmdb_at = NULL, poster = NULL, backdrop = NULL",
        )
        .await;
        fs::remove_file(&key).unwrap();
        fs::write(programs.path().join("hold"), "").unwrap();
        let taking = tokio::spawn(take());
        // A test that hangs here has failed.
        while !programs.path().join("began").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        save_key(&films.server.app.tmdb, &LONG_KEY.into()).unwrap();
        films.run().await;
        fs::remove_file(programs.path().join("hold")).unwrap();
        taking.await.unwrap().unwrap();
        let now = shown().await;
        for name in ["poster", "backdrop"] {
            assert_eq!(now[name], from_tmdb[name]);
            assert!(films.has_picture(&now[name]).await, "{name}");
        }
    }

    /// xorshift64*, so that a seed always gives the same.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % end
        }

        fn pick<T: Copy>(&mut self, all: &[T]) -> T {
            all[self.below(all.len())]
        }

        /// Few enough names that they often are the same film, or would be if it weren't for the ID.
        fn path(&mut self) -> String {
            let folder = self.pick(&[
                "",
                "",
                "",
                "Films/",
                "Box (2001)/",
                "Box (2001) {tmdb-202}/",
            ]);
            let name = self.pick(&[
                "Orbit (2001)",
                "Orbit (2001)",
                "orbit.2001",
                "Orbit",
                "Comet (2005)",
                "Comet (2005) CD1",
                "Hafenlichter (1994)",
                "Harbour Lights (1994)",
                "one",
            ]);
            let id = self.pick(&["", "", "", " {tmdb-101}", " {tmdb-202}", " {tmdb-777}"]);
            let more = self.pick(&["", ".1080p", ".720p"]);
            format!("{folder}{name}{id}{more}.mkv")
        }
    }

    /// A file that is there, with everything about its title.
    #[derive(Clone, Debug, FromRow, PartialEq)]
    struct Shown {
        path: String,
        file: String,
        fingerprint: String,
        title: String,
        name: String,
        year: Option<i32>,
        part: Option<u8>,
        /// Told, unless it is matched.
        tmdb_id: Option<i64>,
        found: String,
        age_rating: Option<u8>,
        poster: Option<String>,
    }

    impl Shown {
        fn about(&self) -> impl PartialEq + fmt::Debug {
            let film = (&self.name, self.year, self.part, self.tmdb_id);
            (film, &self.found, self.age_rating)
        }
    }

    impl Films {
        async fn shown(&self, library: &str) -> Vec<Shown> {
            sqlx::query_as(
                "SELECT substr(f.path, length(f.folder) + 2) AS path, f.id AS file, f.fingerprint, t.id AS title, t.name,
                     t.year, t.part, t.tmdb_id, t.\"match\" AS found, t.age_rating, t.poster
                 FROM files f JOIN titles t ON t.id = f.title_id
                 WHERE f.library_id = ? AND f.missing_since IS NULL ORDER BY 1",
            )
            .bind(library)
            .fetch_all(&self.server.app.db)
            .await
            .unwrap()
        }
    }

    /// The paths that are one title with each.
    fn together(shown: &[Shown]) -> Vec<Vec<&str>> {
        let with = |file: &Shown| {
            let same = shown.iter().filter(|other| other.title == file.title);
            same.map(|file| &*file.path).collect()
        };
        shown.iter().map(with).collect()
    }

    /// Changes files at random, and after each look compares with what a new library finds in the same files. So it
    /// doesn't matter what happened before, and nothing of another film stays.
    fn change_at_random(seed: u64, steps: usize) {
        let done = Mutex::new(Vec::new());
        let run = async {
            let rated = |film, rating: &str| {
                let releases = json!([{"certification": rating, "type": 3}]);
                let releases =
                    json!({"results": [{"iso_3166_1": "US", "release_dates": releases}]});
                with(film, json!({"runtime": 0, "release_dates": releases}))
            };
            let german = json!({"alternative_titles": {"titles": [{"title": "Hafenlichter"}]}});
            let bare = json!({"poster_path": null, "backdrop_path": null});
            // Orbit is two films, and no search can tell which.
            let stand = Stand::with(vec![
                with(
                    rated(film(1, "Harbour Lights", "1994-05-01", 9), "PG-13"),
                    german,
                ),
                rated(film(2, "Comet", "2005-05-01", 9), "R"),
                rated(film(3, "Box", "2001-05-01", 9), "PG"),
                rated(film(101, "Orbit", "2001-05-01", 9), "G"),
                with(rated(film(202, "Orbit", "2001-06-01", 9), "NC-17"), bare),
            ])
            .await;
            let stand = Stand {
                between: Duration::ZERO,
                ..stand
            };
            let (server, admin, library) = stand.server().await;
            let folder = server.folder_of(&library).await;
            let films = Films {
                stand,
                server,
                admin,
                library,
                folder,
            };
            let db = &films.server.app.db;
            let media = films.server.media();
            let mut dice = Dice(seed);
            // So that the folder is never empty.
            films.add("Zero (1990).mkv", b"zero");
            let mut here: Vec<String> = Vec::new();
            let mut away: Vec<(PathBuf, String)> = Vec::new();
            let mut from_files = HashMap::new();
            let mut before = Vec::new();
            let mut lost = HashSet::new();
            for step in 0..steps {
                // Sometimes nothing happens at all.
                let changes = dice.below(4);
                let mut is_asked = false;
                let is_free = |path: &str| !films.folder.join(path).exists();
                for change in 0..changes {
                    let to = dice.path();
                    let bytes = vec![b'x'; 1 + step * 4 + change];
                    let at = dice.below(here.len().max(1));
                    let what = match dice.below(12) {
                        0..3 if is_free(&to) => {
                            films.add(&to, &bytes);
                            here.push(to.clone());
                            format!("add {to}")
                        }
                        3..7 if is_free(&to) && !here.is_empty() => {
                            films.rename(&here[at], &to);
                            let from = std::mem::replace(&mut here[at], to.clone());
                            format!("rename {from} to {to}")
                        }
                        7 | 8 if !here.is_empty() => {
                            let from = here.swap_remove(at);
                            let place = media.join(format!("away {step} {change}"));
                            fs::rename(films.folder.join(&from), &place).unwrap();
                            away.push((place, from.clone()));
                            format!("remove {from}")
                        }
                        9 if !away.is_empty() && is_free(&away[0].1) => {
                            let (place, to) = away.remove(0);
                            fs::rename(place, films.folder.join(&to)).unwrap();
                            here.push(to.clone());
                            format!("return {to}")
                        }
                        10 if is_free(&to) && !here.is_empty() => {
                            let bytes = fs::read(films.folder.join(&here[at])).unwrap();
                            films.add(&to, &bytes);
                            here.push(to.clone());
                            format!("copy {} to {to}", here[at])
                        }
                        11 if !here.is_empty() && dice.below(2) == 0 => {
                            films.add(&here[at], &bytes);
                            format!("replace {}", here[at])
                        }
                        11 => {
                            // TMDb takes a film out, or has it again. Those whose IDs are in names stay gone.
                            is_asked = true;
                            if dice.below(4) == 0 {
                                lost.extend([101, 202]);
                            } else if !lost.remove(&1) {
                                lost.insert(1);
                            }
                            let gone = lost.clone();
                            films.stand.says(move |what| {
                                let is_it = |id| what.starts_with(&format!("/movie/{id}?"));
                                gone.iter().any(is_it).then(|| says(404, "{}")).flatten()
                            });
                            films.server.app.clock.move_on(days(151));
                            format!("TMDb has no {lost:?}")
                        }
                        _ => continue,
                    };
                    done.lock().unwrap().push(what);
                }
                done.lock().unwrap().push("look".to_owned());
                let fresh = media.join(format!("fresh {step}"));
                fs::create_dir(&fresh).unwrap();
                for path in here.iter().map(|path| &**path).chain(["Zero (1990).mkv"]) {
                    let to = fresh.join(path);
                    fs::create_dir_all(to.parent().unwrap()).unwrap();
                    fs::hard_link(films.folder.join(path), to).unwrap();
                }
                sqlx::query("INSERT INTO libraries (id, name) VALUES ('fresh', 'Fresh')")
                    .execute(db)
                    .await
                    .unwrap();
                sqlx::query("INSERT INTO library_folders (library_id, path, confirmed) VALUES ('fresh', ?, 1)")
                    .bind(fresh.to_str())
                    .execute(db)
                    .await
                    .unwrap();
                if dice.below(4) == 0 {
                    // As after a start of the server.
                    let mut grouped = scan::GROUPED.lock().unwrap();
                    grouped.retain(|library| *library != films.library);
                }
                films.look().await;
                let looked = films.shown(&films.library).await;
                let first = films.shown("fresh").await;
                // What the names say, worked out in another way than `group` does.
                let says: Vec<(String, Option<i64>)> = sqlx::query_as(
                    "SELECT key, tmdb_id FROM files WHERE library_id = 'fresh' AND missing_since IS NULL
                     ORDER BY substr(path, length(folder) + 2)",
                )
                .fetch_all(db)
                .await
                .unwrap();
                for (a, (key, id)) in says.iter().enumerate() {
                    let alike = says.iter().filter(|other| other.0 == *key);
                    let ids: HashSet<i64> = alike.filter_map(|other| other.1).collect();
                    for (b, other) in says.iter().enumerate() {
                        let is_clear = ids.len() < 2 || (id.is_some() && *id == other.1);
                        let is_one = a == b || (*key == other.0 && is_clear);
                        let (a, b) = (&first[a], &first[b]);
                        assert_eq!(a.title == b.title, is_one, "{} and {}", a.path, b.path);
                    }
                }
                // The second time for those that came apart in the first.
                for _ in 0..2 {
                    films.run().await;
                }
                let now = films.shown(&films.library).await;
                let expected = films.shown("fresh").await;

                let paths =
                    |all: &[Shown]| all.iter().map(|file| file.path.clone()).collect::<Vec<_>>();
                assert_eq!(paths(&now), paths(&expected));
                let (looked_with, first_with) = (together(&looked), together(&first));
                for (at, file) in looked.iter().enumerate() {
                    if file.found == "matched" {
                        // Before TMDb is asked again, it is already nothing but the film that it is.
                        if !is_asked {
                            assert_eq!(
                                file.about(),
                                expected[at].about(),
                                "after the look: {}",
                                file.path
                            );
                        }
                        let is_there = |path| looked_with[at].contains(path);
                        assert!(
                            first_with[at].iter().all(is_there),
                            "taken apart: {}",
                            file.path
                        );
                    } else {
                        assert_eq!(looked_with[at], first_with[at], "after the look");
                        let told =
                            |file: &Shown| (file.name.clone(), file.year, file.part, file.tmdb_id);
                        assert_eq!(
                            told(file),
                            told(&first[at]),
                            "after the look: {}",
                            file.path
                        );
                        assert_eq!(file.age_rating, None);
                    }
                }
                assert_eq!(together(&now), together(&expected), "after TMDb");
                for (file, expected) in now.iter().zip(&expected) {
                    assert_eq!(file.about(), expected.about(), "{}", file.path);
                    let Some(poster) = &file.poster else {
                        assert_eq!(expected.poster, None, "{}", file.path);
                        continue;
                    };
                    let Some(from) = from_files.get(poster) else {
                        assert_eq!(Some(poster), expected.poster.as_ref(), "{}", file.path);
                        continue;
                    };
                    let of = "SELECT title_id FROM files WHERE id = ?";
                    let of: Option<String> = sqlx::query_scalar(of)
                        .bind(from)
                        .fetch_optional(db)
                        .await
                        .unwrap();
                    // Not a copy that is forgotten by now.
                    if let Some(of) = of {
                        assert_eq!(of, file.title, "the picture of {}", file.path);
                    }
                }
                if changes == 0 && step > 0 {
                    assert_eq!(now, before, "nothing happened");
                }
                // Whoever is watching a file is watching its title.
                let watching = "SELECT count(*) FROM playbacks p JOIN files f ON f.id = p.file_id
                     WHERE p.title_id <> f.title_id";
                let wrong: i64 = sqlx::query_scalar(watching).fetch_one(db).await.unwrap();
                assert_eq!(wrong, 0, "playbacks");

                let watch = "INSERT INTO playbacks (id, session_id, signed_in_by, person_id, title_id, file_id,
                         on_chromecast, started_at, pass_hash, pass_made_at, used_at)
                     SELECT id, '', '', '', title_id, id, 0, 0, id || '', 0, 0 FROM files WHERE library_id <> 'fresh'
                         AND id NOT IN (SELECT file_id FROM playbacks)";
                let watch = watch.replace("id || ''", "CAST(id AS BLOB)");
                sqlx::query(sqlx::AssertSqlSafe(watch))
                    .execute(db)
                    .await
                    .unwrap();
                for file in now.iter().filter(|file| file.poster.is_none()) {
                    let taken = [b"\xff\xd8\xff", file.file.as_bytes()].concat();
                    let sizes = vec![(342, taken.clone()), (780, taken)];
                    let from = Source::File(&file.file, &file.fingerprint);
                    let kept = pictures::keep(
                        &films.server.app,
                        &file.title,
                        Picture::Poster,
                        sizes,
                        from,
                    );
                    from_files.extend(
                        kept.await
                            .unwrap()
                            .map(|version| (version, file.file.clone())),
                    );
                }
                sql(&films.server, "DELETE FROM libraries WHERE id = 'fresh'").await;
                fs::remove_dir_all(fresh).unwrap();
                before = films.shown(&films.library).await;
            }
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let run = std::panic::AssertUnwindSafe(|| runtime.unwrap().block_on(run));
        if let Err(why) = std::panic::catch_unwind(run) {
            eprintln!("seed {seed}: {:#?}", done.lock().unwrap());
            std::panic::resume_unwind(why);
        }
    }

    #[test]
    fn films_are_the_same_whatever_happened_before() {
        std::thread::scope(|scope| {
            for seed in 1..=24 {
                scope.spawn(move || change_at_random(seed, 20));
            }
        });
    }
}
