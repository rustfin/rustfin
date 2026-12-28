//! Playing a title: playback sessions, the video pass each one has, sending the file, and who is
//! watching what.

use std::{io, path::PathBuf, time::Duration};

use axum::{
    Json, Router,
    body::Body,
    extract::{Query, Request, State},
    http::{
        HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
    routing::{any, get},
};
use futures_util::{TryStreamExt, stream};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection, SqlitePool, types};
use tokio::time::timeout;
use tower_http::services::ServeFile;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change},
    activity::What,
    api::{
        ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors,
        QueryErrors,
    },
    clock::{DAY, HOUR, MINUTE, SECOND},
    convert::{Conversions, Film, LONGEST as LONGEST_FILM, Part, Plan, Refusal},
    db,
    decide::{self, Device, Reason, ReasonCode, Way},
    keyframes,
    logging::Secret,
    pick,
    probe::{Audio, Tracks},
    progress,
    sessions::{self, Admin, ByItself, OrKey, SignedIn, TokenHash},
    subtitles::{self, Offer, Subtitle},
    titles::{self, CanPlay, Kind as TitleKind, Title, TitleFile, open_as_path},
};

/// A pass nobody used for so long has ended.
const SILENCE: i64 = 2 * HOUR;
/// And so has every pass this long after it was made.
const LONGEST: i64 = 24 * HOUR;
/// How often a long answer looks again whether its pass still works.
const CHECK_EVERY: i64 = 5 * SECOND;
/// What a player sends as it closes comes so soon after its last report. While it plays, the next one takes longer.
const TOGETHER: i64 = 5 * SECOND;
/// How long after its last use an app can still read why a playback session ended.
const KEPT_FOR: i64 = 7 * DAY;
/// How long a player waits for a part of a film. After that it asks again.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(start))
        .routes(routes!(mine, stop_mine))
        .routes(routes!(renew))
        .routes(routes!(save_position))
        .routes(routes!(playing))
        .routes(routes!(stop_any))
}

/// What a pass opens, with paths as seen from inside `/s`. Not in `/v1`, because a TV can't sign in:
/// the description of `startPlayback` says how it works.
pub fn files(app: App) -> Router {
    Router::new()
        .route("/{pass}/video", get(send))
        .route("/{pass}/index.m3u8", get(playlist))
        .route("/{pass}/{part}", get(part))
        .route("/{pass}/subtitles/{name}", get(subtitles::send))
        .fallback(any(async || StatusCode::NOT_FOUND))
        .with_state(app)
}

/// Why a pass doesn't work any more.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = PlaybackEnding)]
enum Ending {
    /// The sign-in it was started with has ended, or the API key was removed.
    SignedOut,
    /// Someone opened or left a profile on the device, or it closed.
    ProfileSwitched,
    /// The person may not watch this title any more, or it was removed.
    AccessLost,
    /// All files of the film are gone right now, as when their disk is off. Once they are back it works again.
    FilmGone,
    /// The person was switched off or removed, or the household that signed the device in was switched off.
    SwitchedOff,
    /// The person stopped it.
    Stopped,
    StoppedByAdmin,
    /// The film has to be converted, and that failed or got stuck twice at the same place. Its file may be damaged
    /// there, or the server far too slow for it.
    ConversionFailed,
    /// The film has to be converted, and the server's disk is full.
    DiskFull,
    /// Nobody used the pass for 2 hours. `renewPass` makes a new one.
    Silence,
    /// The pass was 24 hours old. `renewPass` makes a new one.
    TimeLimit,
}

impl Ending {
    /// Whether the same playback session may go on with a new pass.
    fn is_renewable(self) -> bool {
        matches!(self, Self::Silence | Self::TimeLimit)
    }

    /// Whether it is over for good, whatever changes.
    fn is_final(self) -> bool {
        !self.is_renewable() && self != Self::FilmGone
    }
}

#[derive(FromRow)]
struct Playback {
    id: String,
    session_id: String,
    signed_in_by: String,
    person_id: String,
    title_id: String,
    /// None: from before files had one.
    file_id: Option<String>,
    way: Way,
    #[sqlx(json)]
    reasons: Vec<Reason>,
    /// The number of the stream that is heard.
    sound: Option<u32>,
    /// The last place that was reported. Before that, where it began.
    position_ms: Option<i64>,
    reported_at: Option<i64>,
    on_chromecast: bool,
    switch_number: Option<i64>,
    started_at: i64,
    pass_made_at: i64,
    used_at: i64,
    ended: Option<Ending>,
}

impl Playback {
    /// Whether its pass works, by everything as the database has it now: the title it opens, or why it
    /// doesn't. The one place that decides it. `db` has to be a transaction, or a change in between
    /// could give a wrong reason.
    async fn look(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> sqlx::Result<Result<Title, Ending>> {
        if let Some(ended) = self.ended {
            return Ok(Err(ended));
        }
        // First: switching off signs out too, and closes profiles.
        let is_off = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM account_off WHERE account_id IN (?, ?))",
        );
        let is_off: bool = is_off
            .bind(&self.person_id)
            .bind(&self.signed_in_by)
            .fetch_one(&mut *db)
            .await?;
        let person = accounts::find(db, &self.person_id).await?;
        let Some(person) = person.filter(|_| !is_off) else {
            return Ok(Err(Ending::SwitchedOff));
        };
        let Some(switch_number) = sessions::switch_number(db, &self.session_id, now).await? else {
            return Ok(Err(Ending::SignedOut));
        };
        // A film on the TV goes on when the phone it came from gets another person.
        if !self.on_chromecast && switch_number != self.switch_number {
            return Ok(Err(Ending::ProfileSwitched));
        }
        let Some(title) = titles::find(db, &person.id, &self.title_id).await? else {
            let is_away = titles::is_away(db, &person.id, &self.title_id).await?;
            return Ok(Err(if is_away {
                Ending::FilmGone
            } else {
                Ending::AccessLost
            }));
        };
        // Last, because these two don't end the playback session: anything above does.
        if now - self.pass_made_at >= LONGEST {
            return Ok(Err(Ending::TimeLimit));
        }
        if now - self.used_at >= SILENCE {
            return Ok(Err(Ending::Silence));
        }
        Ok(Ok(title))
    }
}

/// Counts as use of the pass. None: it doesn't work, and nobody hears why. The app that started it can
/// ask with `getPlayback`.
async fn use_pass(app: &App, pass: &TokenHash) -> Result<Option<Playback>, Failure> {
    let now = app.clock.now();
    let mut db = app.db.begin().await?;
    let playback: Option<Playback> = sqlx::query_as("SELECT * FROM playbacks WHERE pass_hash = ?")
        .bind(&pass[..])
        .fetch_optional(&mut *db)
        .await?;
    let Some(playback) = playback else {
        return Ok(None);
    };
    let found = playback.look(&mut db, now).await?;
    // Before the writes below: they take another connection.
    db.rollback().await?;
    match found {
        Ok(_) => {
            // Also when it is in the future, after the clock was set back.
            if !(0..MINUTE).contains(&(now - playback.used_at)) {
                // A full disk, for example, is no reason to cut off a film.
                let _logged = save_use(app, &playback, now).await.map_err(Failure::from);
            }
            Ok(Some(playback))
        }
        Err(ended) => {
            keep_final(app, &playback.id, ended).await?;
            Ok(None)
        }
    }
}

/// Someone who gets their access back would have a stopped film start again otherwise.
async fn keep_final(app: &App, id: &str, ended: Ending) -> sqlx::Result<()> {
    if ended.is_final() {
        stop(&mut *app.db.acquire().await?, id, ended).await?;
    }
    Ok(())
}

/// As `use_pass`, for an address of this kind: a pass opens only the one its playback session has.
async fn use_pass_for(app: &App, pass: &TokenHash, kind: Kind) -> Result<Playback, Failure> {
    let playback = use_pass(app, pass).await?;
    let playback = playback.filter(|playback| Kind::of(playback.way) == kind);
    playback.ok_or_else(|| ErrorCode::NotFound.into())
}

async fn save_use(app: &App, playback: &Playback, now: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE playbacks SET used_at = ? WHERE id = ?")
        .bind(now)
        .bind(&playback.id)
        .execute(&app.db)
        .await?;
    // A film on the TV says nothing about who holds the phone it came from.
    if !playback.on_chromecast {
        let (id, number) = (&playback.session_id, playback.switch_number);
        sessions::save_watching(&mut *app.db.acquire().await?, id, number, now).await?;
    }
    Ok(())
}

/// Sends the file of a pass, or the part of it that was asked for.
async fn send(State(app): State<App>, Id(pass): Id, request: Request) -> Result<Response, Failure> {
    let pass: TokenHash = Sha256::digest(pass).into();
    let checked_at = app.clock.now();
    let playback = use_pass_for(&app, &pass, Kind::File).await?;
    let file: Option<(String, String)> =
        sqlx::query_as("SELECT library_id, path FROM files WHERE id = ? AND title_id = ?")
            .bind(&playback.file_id)
            .bind(&playback.title_id)
            .fetch_optional(&app.db)
            .await?;
    let (library, path) = file.ok_or_else(|| Failure::from(ErrorCode::NotFound))?;
    let title = &*playback.title_id;
    let file = titles::open_path(&app, &library, &path).await?;
    let file = file.map_err(|error| {
        tracing::warn!(%error, title, "can't open the file of a title");
        Failure::from(ErrorCode::NotFound)
    })?;
    // What is open, not the path: that can lead elsewhere by now.
    let answer = ServeFile::new(open_as_path(&file)).try_call(request).await;
    let mut answer = answer.map_err(|error| {
        tracing::error!(%error, title, "can't read the file of a title");
        Failure::from(ErrorCode::InternalServerError)
    })?;
    if answer.status().is_success() {
        // Whatever its name ends with: nothing else is played as it is.
        let kind = HeaderValue::from_static("video/mp4");
        answer.headers_mut().insert(CONTENT_TYPE, kind);
    }
    Ok(answer.map(|body| while_it_works(app, pass, checked_at, Body::new(body))))
}

/// The playlist of a film that is converted.
async fn playlist(State(app): State<App>, Id(pass): Id) -> Result<Response, Failure> {
    let playback = use_pass_for(&app, &Sha256::digest(pass).into(), Kind::Hls).await?;
    // A player can ask again long after the last part, and that starts nothing.
    let text = match app.conversions.playlist(&playback.id) {
        Some(text) => text,
        None => {
            let film = film_of(&app, &playback).await?;
            film.plan.playlist(&film.file.version())
        }
    };
    Ok(([(CONTENT_TYPE, "application/vnd.apple.mpegurl")], text).into_response())
}

/// One part of it, such as `12.ts`. Waits until it is ready.
async fn part(
    State(app): State<App>,
    Id((pass, name)): Id<(String, String)>,
    request: Request,
) -> Result<Response, Failure> {
    let number = name.strip_suffix(".ts").and_then(|n| n.parse().ok());
    let number: usize = number.ok_or_else(|| Failure::from(ErrorCode::NotFound))?;
    let version = request.uri().query().and_then(|v| v.strip_prefix("v="));
    let version = version.map(str::to_owned);
    let request_number = app.conversions.new_request();
    let pass: TokenHash = Sha256::digest(pass).into();
    let ready = async {
        // The conversion can end right when a player asks: because the pass did, or because nobody had asked for
        // long. Then the next round knows.
        for _ in 0..3 {
            let checked_at = app.clock.now();
            let playback = use_pass_for(&app, &pass, Kind::Hls).await?;
            match app
                .conversions
                .part(&playback.id, version.as_deref(), number, request_number)
                .await
            {
                Part::Ready(path) => return Ok((path, checked_at)),
                Part::Never => break,
                Part::NotNow => return Err(not_now()),
                Part::NoConversion => {}
            }
            let film = film_of(&app, &playback).await?;
            if let Err(why) = Conversions::go_on(&app, film).await {
                // The conversion before can have failed in the meantime, and then there is nothing to try again.
                use_pass_for(&app, &pass, Kind::Hls).await?;
                return Err(refused(why));
            }
        }
        Err(ErrorCode::NotFound.into())
    };
    let (path, checked_at) = timeout(LONGEST_WAIT, ready)
        .await
        .map_err(|_| not_now())??;
    send_part(app, pass, checked_at, path, request).await
}

/// Sends a part that was ready a moment ago.
pub async fn send_part(
    app: App,
    pass: TokenHash,
    checked_at: i64,
    path: PathBuf,
    request: Request,
) -> Result<Response, Failure> {
    let answer = ServeFile::new(path).try_call(request).await;
    let mut answer = answer.map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            // It was removed since, because the player asked for another place or the conversion ended. The next
            // request finds out.
            return not_now();
        }
        tracing::error!(%error, "can't read a part of a converted film (folders.transcode)");
        Failure::from(ErrorCode::InternalServerError)
    })?;
    if answer.status().is_success() {
        let headers = answer.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
        // Going back needs no new conversion then. Also after the pass has ended, but only from the cache of the
        // player that had the part already: the address holds the pass, and nobody else has it.
        let keep = HeaderValue::from_static("private, max-age=3600");
        headers.insert(CACHE_CONTROL, keep);
    }
    Ok(answer.map(|body| while_it_works(app, pass, checked_at, Body::new(body))))
}

/// The player asks again by itself.
fn not_now() -> Failure {
    ErrorCode::ServiceUnavailable.into()
}

/// What is converted for a playback session that began earlier, in the same way as then.
async fn film_of(app: &App, playback: &Playback) -> Result<Film, Failure> {
    let file = file_of(app, playback).await?;
    let film = film(app, playback.id.clone(), playback.way, playback.sound, file).await?;
    film.ok_or_else(|| ErrorCode::NotFound.into())
}

/// The file that a pass plays, and how. Counts as use of the pass.
pub async fn file_of_pass(app: &App, pass: &TokenHash) -> Result<(TitleFile, Way), Failure> {
    let playback = use_pass(app, pass).await?;
    let playback = playback.ok_or_else(|| Failure::from(ErrorCode::NotFound))?;
    Ok((file_of(app, &playback).await?, playback.way))
}

async fn file_of(app: &App, playback: &Playback) -> Result<TitleFile, Failure> {
    let files = titles::files_of(&mut *app.db.acquire().await?, &[&playback.title_id]).await?;
    let mut files = files.into_iter();
    let file = files.find(|file| Some(&file.id) == playback.file_id.as_ref());
    // It was removed, or replaced by another one.
    file.ok_or_else(|| ErrorCode::NotFound.into())
}

/// None: this file can't be converted in this way. `sound`: the number of the stream that is heard.
async fn film(
    app: &App,
    playback: String,
    way: Way,
    sound: Option<u32>,
    file: TitleFile,
) -> sqlx::Result<Option<Film>> {
    let keyframes = match way {
        Way::Sound => keyframes::cuts(app, &file).await?,
        Way::AsIs | Way::Both => None,
    };
    let container = file.container.as_deref().unwrap_or_default();
    let length = file.duration_ms.unwrap_or_default().saturating_mul(1000);
    let length = length.clamp(0, LONGEST_FILM);
    let tracks = file.tracks();
    let sound = tracks.heard(sound);
    let sound_length = match sound {
        Some(sound) => keyframes::sound_length(app, &file, sound.index, length).await?,
        None => length,
    };
    let duration = file.duration_ms;
    let plan = Plan::new(
        way,
        &tracks,
        sound,
        container,
        duration,
        keyframes,
        sound_length,
    );
    Ok(plan.map(|plan| Film {
        playback,
        file,
        plan,
    }))
}

fn refused(why: Refusal) -> Failure {
    match why {
        Refusal::TooMany => Failure::from(ErrorCode::TooManyConversions).message(
            "This film has to be converted to play here, and the server is converting as many as it can at once. Try again when someone else has stopped.",
        ),
        Refusal::DiskFull => Failure::from(ErrorCode::DiskFull).message(
            "This film has to be converted to play here, and the server's disk has no room for that. An admin has to make some.",
        ),
        Refusal::Stopping => ErrorCode::ServiceUnavailable.into(),
    }
}

/// Whether the pass of a playback session still works. For what goes on without requests, so it is no use of it.
/// When it is over for good, that is kept, because the conversion ends now and nobody else may ever ask.
/// Without an answer from the database it goes on: whatever is sent looks again for itself.
pub async fn still_works(app: &App, id: &str) -> bool {
    find_working(app, id).await.unwrap_or(true)
}

async fn find_working(app: &App, id: &str) -> sqlx::Result<bool> {
    let mut db = app.db.begin().await?;
    let playback: Option<Playback> = sqlx::query_as("SELECT * FROM playbacks WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *db)
        .await?;
    let Some(playback) = playback else {
        return Ok(false);
    };
    let found = playback.look(&mut db, app.clock.now()).await?;
    db.rollback().await?;
    let Err(ended) = found else {
        return Ok(true);
    };
    // Without the line it ends all the same.
    let _logged = keep_final(app, id, ended).await.map_err(Failure::from);
    Ok(false)
}

/// Ends a playback session for good, because its film can't be converted any further.
pub async fn conversion_failed(app: &App, id: &str, is_disk_full: bool) {
    let how = if is_disk_full {
        Ending::DiskFull
    } else {
        Ending::ConversionFailed
    };
    let ended = async { stop(&mut *app.db.acquire().await?, id, how).await };
    let _logged = ended.await.map_err(Failure::from);
}

/// Passes `body` on, and cuts it off once the pass doesn't work any more.
pub fn while_it_works(app: App, pass: TokenHash, checked_at: i64, body: Body) -> Body {
    let start = (body.into_data_stream(), checked_at);
    Body::from_stream(stream::try_unfold(
        start,
        move |(mut pieces, checked_at)| {
            let app = app.clone();
            async move {
                let next = pieces.try_next().await.map_err(io::Error::other)?;
                let Some(piece) = next else {
                    return Ok(None);
                };
                // With the piece in hand, not before: a slow disk or a player that stopped reading can
                // take any time to get here.
                let now = app.clock.now();
                if (0..CHECK_EVERY).contains(&(now - checked_at)) {
                    return Ok(Some((piece, (pieces, checked_at))));
                }
                // Without an answer from the database, nobody is allowed.
                match use_pass(&app, &pass).await {
                    Ok(Some(_)) => Ok(Some((piece, (pieces, now)))),
                    // An error, so the player knows that it didn't get everything.
                    _ => Err(io::Error::other("the pass has ended")),
                }
            }
        },
    ))
}

fn new_pass() -> (Secret, TokenHash) {
    sessions::new_token("rf_v_")
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewPlayback {
    title_id: String,
    /// The film goes to a Chromecast, and not to this device.
    #[serde(default)]
    on_chromecast: bool,
    /// Begin at the start, and not where the person was the last time.
    #[serde(default)]
    from_start: bool,
    /// The `index` of one of the `sounds`. Left out: the server picks one.
    sound: Option<u32>,
}

/// A sound track of a film.
#[derive(Serialize, ToSchema)]
struct Sound {
    /// Its number in the file, for `sound` in `startPlayback`.
    index: u32,
    /// As `Intl.DisplayNames` takes it, such as `en` or `pt-BR`. None: unknown.
    language: Option<String>,
    /// What the file calls it.
    title: Option<String>,
    /// How many channels it has, such as 2 for stereo or 6 for 5.1.
    channels: u32,
    /// People talk about the film in it.
    is_commentary: bool,
}

/// What is at the address of a playback session.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PlaybackKind)]
enum Kind {
    /// The file itself, for any player.
    File,
    /// An HLS playlist. Safari plays it by itself, and other browsers with a library such as hls.js.
    Hls,
}

impl Kind {
    fn of(way: Way) -> Self {
        match way {
            Way::AsIs => Self::File,
            Way::Sound | Way::Both => Self::Hls,
        }
    }
}

/// A playback session with its new pass.
#[derive(Serialize, ToSchema)]
struct PlaybackPass {
    /// Of the playback session, for `getPlayback`, `stopPlayback` and `renewPass`.
    id: String,
    /// What comes after the server's address, such as `/s/rf_v_.../video`. It is shown only now.
    address: String,
    kind: Kind,
    /// How long the film is, in milliseconds. None: its file doesn't say.
    duration_ms: Option<i64>,
    way: Way,
    /// Why it is converted. Empty for `as_is`.
    reasons: Vec<Reason>,
    /// Where to begin, in milliseconds. After `renewPass` the last place that was reported.
    start_ms: i64,
    /// All that are in the file.
    sounds: Vec<Sound>,
    /// The `index` of the one that is heard. None: the film has no sound.
    sound: Option<u32>,
    /// Those that can be shown.
    subtitles: Vec<Subtitle>,
    /// The `id` of the ones to show without asking. None: show none until the person picks some.
    subtitle: Option<String>,
    /// The film also has subtitles that are pictures, as on discs. The server can't send those.
    has_picture_subtitles: bool,
}

impl PlaybackPass {
    /// Of a playback session as it is in the database.
    async fn new(db: &mut SqliteConnection, id: &str, pass: &Secret) -> sqlx::Result<Self> {
        let playback: Playback = sqlx::query_as("SELECT * FROM playbacks WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
        let file: Option<(Option<i64>, Option<String>)> =
            sqlx::query_as("SELECT duration_ms, tracks FROM files WHERE id = ?")
                .bind(&playback.file_id)
                .fetch_optional(&mut *db)
                .await?;
        let (duration_ms, tracks) = file.unwrap_or_default();
        let tracks = Tracks::read(tracks.as_deref());
        let sounds = tracks.audio.iter().map(|sound| Sound {
            index: sound.index,
            language: sound.language(),
            title: sound.title.clone(),
            channels: sound.channels,
            is_commentary: sound.is_commentary(),
        });
        let sounds: Vec<Sound> = sounds.collect();
        let Offer {
            subtitles,
            has_pictures,
        } = subtitles::of(db, playback.file_id.as_deref(), &tracks).await?;
        let wanted = pick::language(db, &playback.person_id, pick::SUBTITLE_LANGUAGE).await?;
        let heard = tracks.heard(playback.sound);
        let language = heard.and_then(Audio::language);
        let subtitle = pick::subtitle(&subtitles, wanted.as_deref(), language.as_deref());
        let subtitle = subtitle.map(|subtitle| subtitle.id.clone());
        let kind = Kind::of(playback.way);
        let name = match kind {
            Kind::File => "video",
            Kind::Hls => "index.m3u8",
        };
        #[expect(clippy::disallowed_methods, reason = "this is how the app gets it")]
        let address = format!("/s/{}/{name}", pass.expose_secret());
        Ok(Self {
            id: playback.id,
            address,
            kind,
            duration_ms,
            way: playback.way,
            reasons: playback.reasons,
            start_ms: playback.position_ms.unwrap_or_default(),
            sounds,
            sound: heard.map(|sound| sound.index),
            subtitles,
            subtitle,
            has_picture_subtitles: has_pictures,
        })
    }
}

fn cant_play(why: CanPlay) -> Failure {
    let (code, message) = match why {
        // Its files went since this was asked.
        CanPlay::Yes | CanPlay::Offline => (
            ErrorCode::FileNotThere,
            "The server can't reach the file of this film right now. Its disk may be off or not connected.",
        ),
        CanPlay::Broken => (
            ErrorCode::FileBroken,
            "The file of this film is damaged, or not a video that the server knows.",
        ),
        CanPlay::NeedsFfmpeg => (
            ErrorCode::FfmpegMissing,
            "This film has to be converted to play here, and the server has no FFmpeg that can do that. An admin has to install it.",
        ),
    };
    Failure::from(code).message(message)
}

/// Which sound of a file from `titles::choose` is heard, how the file is played with it, and why. `wanted`: the
/// language of the person's sound.
fn with_sound(
    file: &TitleFile,
    asked: Option<u32>,
    wanted: Option<&str>,
) -> Result<(Option<u32>, Way, Vec<Reason>), Failure> {
    let tracks = file.tracks();
    let sound = if let Some(asked) = asked {
        let sound = tracks.numbered(asked).ok_or_else(|| {
            accounts::wrong_input(
                "The film has no such sound. Send the `index` of one of its `sounds`.",
            )
        })?;
        Some(sound)
    } else {
        pick::sound(&tracks, wanted)
    };
    let container = file.container.as_deref().unwrap_or_default();
    let (way, reasons) = decide::decide(&tracks, sound, container, Device::AnyBrowser);
    Ok((sound.map(|sound| sound.index), way, reasons))
}

/// Whether this device has a converted film open already, also one in a long pause, whose conversion has ended, or one
/// that was stopped a moment ago, whose conversion still ends. Whoever goes on to another film or sound, or loads the
/// page again, comes with the new one before the old one is gone. On a Chromecast only the same film: there can be two.
async fn leaves_another(app: &App, by: &SignedIn, title: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM playbacks WHERE session_id = ? AND way <> 'as_is' AND (NOT on_chromecast OR title_id = ?)
             AND (ended IS NULL AND used_at > ? OR id IN (SELECT value FROM json_each(?))))",
    )
    .bind(&by.session.id)
    .bind(title)
    .bind(app.clock.now() - SILENCE)
    .bind(types::Json(app.conversions.open_ones()))
    .fetch_one(&app.db)
    .await
}

/// Start playing a title: makes a playback session, and an address with a video pass in it.
///
/// Put the server's address in front of `address`, and give it to a player. With `kind` `file` that is the
/// title's file, and with `hls` a playlist whose parts are beside it. It opens this one title, with `GET` and
/// `HEAD`, for everyone who has it: it needs no sign-in, ignores cookies and `Authorization`, and any website
/// may read its answers. So don't show it or write it to a log. A player can ask for a part of the file with
/// `Range`, but only for one part at a time: more than one gets a 416.
///
/// The pass is checked again every few seconds while the file is sent. It ends when this sign-in or API key
/// does, when someone else is picked on this device or its profile closes, when the person is switched
/// off or may not watch the title any more, when they or an admin stop it, after 2 hours without a
/// request or an answer under way that is being read (at most a minute sooner), and 24 hours after it
/// was made. Then a long answer is cut off, and every request gets a 404 that doesn't say why, like a
/// wrong address does: ask `getPlayback`. After the 2 or 24 hours, `renewPass` makes a new one.
///
/// The same happens while all files of the film are gone, as when their disk is off. Once they are back, the
/// address works again.
///
/// Playing keeps the person's profile open on a household's device.
///
/// With `hls`, the playlist has every part of the film from the start, so a player can go anywhere at once. A part
/// is made when a player asks for it, or a little before: the answer takes a moment then, at most 20 seconds. After
/// that, and when the player has asked for another place in the meantime, it is a 503: ask again. Let only one player
/// at a time use the address, because each place that is asked for moves the conversion there.
///
/// After about 90 seconds without a request the conversion ends, and the next request for a part starts it again. That
/// can be a 409: `too_many_conversions` when the server converts twice as many films as its limit says, or `disk_full`
/// when its disk has less than 2 GiB of room. The playback session goes on, and the same address works again once
/// there is a place or room. A player often can't tell what it was refused with: `getPlayback` says it in `refused`.
/// `startPlayback` is refused at the limit itself, unless this device has another converted film open: the new one takes
/// its place.
///
/// With `on_chromecast`, the film goes on when someone else is picked on this device or its profile
/// closes, and it doesn't keep the profile open. Everything else ends it just the same. Let the Chromecast
/// send a `HEAD` to the address every few minutes while it is paused, so the pass stays in use. A second
/// film doesn't stop the first, because there can be two TVs: call `stopPlayback` for the one it replaces.
///
/// **Carrying on.** Begin at `start_ms`, and send with `savePosition` where the person is.
///
/// **Sound.** Without `sound`, the server picks one: the first in the person's language, and of those one that the
/// file itself prefers. When there is none in that language, the one that the file prefers, or else the first. A
/// commentary, or a description for people who can't see, only when there is nothing else: the file marks it so, or its
/// title says it in English. The address has only this sound in it. So a film with more than one is always converted:
/// from its own file, each browser would play another one.
///
/// To change the sound while the film plays, start another playback session with the `sound` that was picked, go on in
/// it at your own place and not at `start_ms`, and then stop the first. When the server refuses the second, the first
/// goes on.
///
/// **Subtitles.** Those with the ID `3` are at `/s/{pass}/subtitles/3.vtt`, with the pass from `address`, for every
/// `kind`. That is WebVTT, sent as it is read from the file, so show the lines as they come. With `?from=` and a place
/// in milliseconds it begins there. The times are those of the film's file or playlist, whatever `from` is. Of a film's
/// own file it sends the next 5 minutes at once, and the rest at up to 10 times the speed of the film. But after
/// minutes without a line, the next one comes only about 5 minutes before a film at normal speed gets there. While
/// there is no line, an empty one comes every few seconds, which doesn't keep the pass or the profile in use.
///
/// Ask for one at a time: a second request with the same pass cuts off the answer to the first. An answer that is cut
/// off, with an error of the connection and not its end, isn't whole: ask again from where the person is by then, and
/// not from the last line you have, or the next one can come too late. A 404 can also mean that the server can't read
/// these subtitles, and a 503 that it sends too many right now. `subtitle` is the one to show at first: one in the
/// person's language, a full one before one for the hard of hearing. When there is none, a forced one in the language
/// of the sound. A forced one is never picked because of the person's language.
///
/// The person's languages are two of their own settings: `playback.sound_language` and
/// `playback.subtitle_language`, each a language such as `en`. When someone picks a sound or subtitles, save its
/// language there with `changeMySettings`. When they switch subtitles off, take the second away with `null`.
#[utoipa::path(
    post,
    path = "/me/playback",
    operation_id = "startPlayback",
    request_body = NewPlayback,
    responses(
        (status = 201, description = "The playback session, with its pass", body = PlaybackPass),
        (status = 404, description = "No such title, or you may not watch it", body = ApiError),
        (status = 409, description = "It can't be played right now: `file_not_there`, `file_broken`, `ffmpeg_missing`, `too_many_conversions` or `disk_full`", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn start(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Input(new): Input<NewPlayback>,
) -> Result<(StatusCode, Json<PlaybackPass>), Failure> {
    // First, because a disk can take any time to answer, and others wait for a change.
    let (file, wanted) = {
        let mut db = app.db.begin().await?;
        let title = titles::find(&mut db, &by.account.id, &new.title_id).await?;
        let title = title.ok_or_else(titles::no_title)?;
        if matches!(title.kind, TitleKind::Series | TitleKind::Season) {
            return Err(accounts::wrong_input(
                "Only films and episodes play. Start one of its episodes.",
            ));
        }
        let files = titles::files_of(&mut db, &[&title.id]).await?;
        let file = titles::choose(files, app.ffmpeg.is_found()).map_err(cant_play)?;
        let wanted = pick::language(&mut db, &by.account.id, pick::SOUND_LANGUAGE).await?;
        (file, wanted)
    };
    let (sound, mut way, mut reasons) = with_sound(&file, new.sound, wanted.as_deref())?;
    let opened = titles::open_path(&app, &file.library_id, &file.path).await?;
    opened.map_err(|error| {
        tracing::warn!(%error, title = new.title_id, "can't open the file of a title");
        cant_play(CanPlay::Offline)
    })?;
    let (id, file_id, duration_ms) = (db::random_id(), file.id.clone(), file.duration_ms);
    let (mut to_convert, mut is_change) = (None, false);
    if way != Way::AsIs {
        is_change = leaves_another(&app, &by, &new.title_id).await?;
        Conversions::may_start(&app, is_change)
            .await
            .map_err(refused)?;
        if way == Way::Sound && keyframes::cuts(&app, &file).await?.is_none() {
            way = Way::Both;
            let why = "The picture can't be cut in parts as it is, which playing it here needs.";
            reasons.push(ReasonCode::Keyframes.because(why));
        }
        let film = film(&app, id.clone(), way, sound, file).await?;
        to_convert = Some(film.ok_or_else(|| cant_play(CanPlay::Broken))?);
    }
    let mut change = Change::start(&app, &by).await?;
    let person = change.account(&by.account.id).await?;
    let title = titles::find(&mut change, &person.id, &new.title_id).await?;
    let title = title.ok_or_else(titles::no_title)?;
    let (pass, hash) = new_pass();
    let now = app.clock.now();
    let start = if new.from_start {
        0
    } else {
        progress::start_at(&mut change, &person.id, &new.title_id, duration_ms).await?
    };
    let session = &by.session;
    let signed_in_by = session
        .household
        .as_ref()
        .map_or(&person.id, |home| &home.id);
    sqlx::query(
        "INSERT INTO playbacks (id, session_id, signed_in_by, person_id, title_id, on_chromecast,
             switch_number, started_at, pass_hash, pass_made_at, used_at, file_id, way, reasons, sound,
             position_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, ?8, ?10, ?11, ?12, ?13, ?14)",
    )
    .bind(&id)
    .bind(&session.id)
    .bind(signed_in_by)
    .bind(&person.id)
    .bind(&new.title_id)
    .bind(new.on_chromecast)
    .bind(session.switch_number)
    .bind(now)
    .bind(&hash[..])
    .bind(&file_id)
    .bind(way)
    .bind(types::Json(&reasons))
    .bind(sound)
    .bind(start)
    .execute(&mut **change)
    .await?;
    if !new.on_chromecast {
        sessions::save_watching(&mut change, &session.id, session.switch_number, now).await?;
    }
    if let Some(film) = to_convert {
        // Before it is saved, because someone else can have taken the last place. If saving fails, the
        // conversion finds no playback session at its first look, and ends.
        Conversions::start(&app, film, is_change).map_err(refused)?;
    }
    let pass = PlaybackPass::new(&mut change, &id, &pass).await?;
    let name = title.full_name();
    let about = (&*new.title_id, &*name);
    change.save(What::PlaybackStarted, about).await?;
    Ok((StatusCode::CREATED, Json(pass)))
}

fn not_found() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such playback session.")
}

async fn find_mine(
    db: &mut SqliteConnection,
    id: &str,
    person: &Account,
) -> Result<Playback, Failure> {
    let found = sqlx::query_as("SELECT * FROM playbacks WHERE id = ? AND person_id = ?")
        .bind(id)
        .bind(&person.id)
        .fetch_optional(db)
        .await?;
    found.ok_or_else(not_found)
}

/// One of your own playback sessions.
#[derive(Serialize, ToSchema)]
struct MyPlayback {
    id: String,
    title_id: String,
    on_chromecast: bool,
    /// Milliseconds since 1970.
    started_at: i64,
    /// Why its pass doesn't work any more. None: it works.
    ended: Option<Ending>,
    /// Why a player that goes on now gets no part of a converted film: `too_many_conversions` or `disk_full`, as the
    /// `error` of its answer. It can pass by itself. None: nothing is in the way, or `ended` says why it is over.
    refused: Option<ErrorCode>,
    way: Way,
    /// Why it is converted. Empty for `as_is`.
    reasons: Vec<Reason>,
}

/// Whether one of your playback sessions still goes on, and if not, why. From any of your devices.
///
/// Ask this when the player stops. After `silence` and `time_limit` the player can go on by itself with
/// `renewPass`. `film_gone` is not the end either: ask again now and then. Once the film's files are back,
/// `ended` is null and the old address works again, or it is one of those two. After anything else, only start
/// again when the person asks for it. It is forgotten about 7 days after its last use.
///
/// When `ended` is null and `refused` isn't, say why, and let the person try again: ask this again then, and once
/// `refused` is null too, open the same address at the place where they were.
#[utoipa::path(
    get,
    path = "/me/playback/{id}",
    operation_id = "getPlayback",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The playback session", body = MyPlayback),
        (status = 404, description = "Not one of yours", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn mine(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<MyPlayback>, Failure> {
    let mut db = app.db.begin().await?;
    let playback = find_mine(&mut db, &id, &by.account).await?;
    let ended = playback.look(&mut db, app.clock.now()).await?.err();
    db.rollback().await?;
    let mut refused = None;
    if ended.is_none() && Kind::of(playback.way) == Kind::Hls {
        let goes_on = Conversions::may_go_on(&app, &playback.id).await;
        refused = goes_on.err().map(|why| self::refused(why).error);
    }
    Ok(Json(MyPlayback {
        id: playback.id,
        title_id: playback.title_id,
        on_chromecast: playback.on_chromecast,
        started_at: playback.started_at,
        ended,
        refused,
        way: playback.way,
        reasons: playback.reasons,
    }))
}

/// Saves how far someone is in a film, if that place counts. Returns whether it did.
async fn save_place(
    db: &mut SqliteConnection,
    playback: &Playback,
    position: u32,
    now: i64,
) -> sqlx::Result<bool> {
    // One that comes late, or for a film they may not see any more.
    if let Err(ended) = playback.look(db, now).await?
        && ended.is_final()
    {
        return Ok(false);
    }
    let length: Option<Option<i64>> =
        sqlx::query_scalar("SELECT duration_ms FROM files WHERE id = ?")
            .bind(&playback.file_id)
            .fetch_optional(&mut *db)
            .await?;
    let length = length.flatten();
    let position = i64::from(position).min(length.unwrap_or(i64::MAX));
    let last = playback.position_ms.unwrap_or_default();
    // A film that was left paused on one device doesn't take the place of what was watched on another since.
    let is_same = (position - last).abs() < SECOND;
    // Its player was closed before it got to where it should begin.
    let is_too_early =
        playback.reported_at.is_none() && last > 0 && !progress::is_started(position, length);
    if is_same || is_too_early {
        return Ok(false);
    }
    let (person, title) = (&playback.person_id, &playback.title_id);
    // A phone that slept while someone went on elsewhere can still have a place to send, and another one as it closes.
    // If they do go on here, the next ones count.
    let is_old = progress::find(db, person, title)
        .await?
        .is_some_and(|saved| {
            let since = playback.reported_at.unwrap_or(playback.started_at);
            // The last one didn't count, or what is saved would be from then.
            let was_old = playback.reported_at.is_some() && saved.changed_at != since;
            saved.changed_at > since || was_old && now - since < TOGETHER
        });
    sqlx::query("UPDATE playbacks SET position_ms = ?, reported_at = ? WHERE id = ?")
        .bind(position)
        .bind(now)
        .bind(&playback.id)
        .execute(&mut *db)
        .await?;
    if is_old {
        return Ok(false);
    }
    progress::save(db, person, title, position, length, now).await?;
    Ok(true)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewPosition {
    /// In milliseconds from the start of the film.
    position_ms: u32,
}

/// Save where the person is in the film of one of your playback sessions, so that they can carry on there on any
/// device.
///
/// Send it about every 10 seconds while the film plays, when it is paused, after a jump and at the end. When the
/// player closes, send the place with `stopPlayback`. Send one after the other.
///
/// - Only a place that is at least a second from the last one of this playback session counts, or from its `start_ms`.
///   So a film that was left paused doesn't take the place of what was watched on another device since.
/// - When the person went on with the film elsewhere since the last report, or marked it, the next one doesn't count
///   either, nor any in the 5 seconds after it. Later ones do: then they are watching here. When both players go on,
///   the place is that of the one that reported first.
/// - Until the player is at `start_ms`, a place in the first minute doesn't count.
/// - In the first minute, or the first twentieth of a film under 20 minutes, the film isn't started: nothing is saved.
///   But for someone who was further on in it, it begins at the start the next time. One that is watched stays so.
/// - In the last twentieth it is watched, and begins at the start the next time. Never when the server doesn't know
///   how long the film is. Any place before that means that it isn't watched.
/// - A place behind the end is the end.
/// - Once the playback session is over for good, nothing counts any more. After `silence`, `time_limit` and
///   `film_gone` it still does.
///
/// It is no use of the person's profile: playing is.
#[utoipa::path(
    put,
    path = "/me/playback/{id}/position",
    operation_id = "savePosition",
    params(("id" = String, Path)),
    request_body = NewPosition,
    responses(
        (status = 204, description = "Saved, or it doesn't count"),
        (status = 404, description = "Not one of yours", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn save_position(
    ByItself(by): ByItself,
    State(app): State<App>,
    Id(id): Id,
    Input(new): Input<NewPosition>,
) -> Result<StatusCode, Failure> {
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    by.again(&mut db, now).await?;
    let playback = find_mine(&mut db, &id, &by.account).await?;
    let is_saved = save_place(&mut db, &playback, new.position_ms, now).await?;
    db.commit().await?;
    if is_saved {
        app.live.progress_changed(&playback.person_id);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct LastPlace {
    /// Where the person is in the film, as with `savePosition`: a page that closes can't wait for one call before
    /// the other.
    position_ms: Option<u32>,
}

/// Stop one of your playback sessions, from any of your devices. It can't go on after that.
#[utoipa::path(
    delete,
    path = "/me/playback/{id}",
    operation_id = "stopPlayback",
    params(("id" = String, Path), LastPlace),
    responses(
        (status = 204, description = "Stopped, or it had ended already"),
        (status = 404, description = "Not one of yours", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn stop_mine(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
    Query(last): Query<LastPlace>,
) -> Result<StatusCode, Failure> {
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    by.again(&mut db, now).await?;
    let playback = find_mine(&mut db, &id, &by.account).await?;
    let is_saved = match last.position_ms {
        Some(position) => save_place(&mut db, &playback, position, now).await?,
        None => false,
    };
    stop(&mut db, &id, Ending::Stopped).await?;
    db.commit().await?;
    if is_saved {
        app.live.progress_changed(&playback.person_id);
    }
    // Now and not at its next look, so that the same person can start another film at once.
    app.conversions.end(&id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether there was something left to stop. Also one that only waits for a new pass.
async fn stop(db: &mut SqliteConnection, id: &str, how: Ending) -> sqlx::Result<bool> {
    let stopped = sqlx::query("UPDATE playbacks SET ended = ? WHERE id = ? AND ended IS NULL")
        .bind(how)
        .bind(id)
        .execute(db)
        .await?;
    Ok(stopped.rows_affected() > 0)
}

/// Go on with a playback session after `silence` or `time_limit`, with a new pass.
///
/// Only from the sign-in or API key that started it, for the same person, and only if they may still watch
/// the title. The old address never works again.
#[utoipa::path(
    post,
    path = "/me/playback/{id}/pass",
    operation_id = "renewPass",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The new pass", body = PlaybackPass),
        (status = 404, description = "Not one of yours, or started on another device", body = ApiError),
        (status = 409, description = "The pass still works, this playback session is over, or `file_not_there`: the film's files are gone right now", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn renew(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<PlaybackPass>, Failure> {
    let mut db = db::change(&app.db).await?;
    let now = app.clock.now();
    by.again(&mut db, now).await?;
    let playback = find_mine(&mut db, &id, &by.account).await?;
    if playback.session_id != by.session.id {
        return Err(not_found());
    }
    let refuse = |message| Err(Failure::from(ErrorCode::Conflict).message(message));
    match playback.look(&mut db, now).await? {
        Ok(_) => return refuse("The pass of this playback session still works."),
        Err(ended) if ended.is_renewable() => {}
        Err(Ending::FilmGone) => return Err(cant_play(CanPlay::Offline)),
        Err(_) => return refuse("This playback session is over. Start the title again."),
    }
    let (pass, hash) = new_pass();
    sqlx::query(
        "UPDATE playbacks SET pass_hash = ?1, pass_made_at = ?2, used_at = ?2 WHERE id = ?3",
    )
    .bind(&hash[..])
    .bind(now)
    .bind(&id)
    .execute(&mut *db)
    .await?;
    if !playback.on_chromecast {
        let (session, number) = (&playback.session_id, playback.switch_number);
        sessions::save_watching(&mut db, session, number, now).await?;
    }
    let pass = PlaybackPass::new(&mut db, &id, &pass).await?;
    db.commit().await?;
    Ok(Json(pass))
}

/// Something that is being played.
#[derive(Serialize, ToSchema)]
struct NowPlaying {
    id: String,
    title_id: String,
    title_name: String,
    person_id: String,
    person_name: String,
    /// The device it was started on, or the name of the API key.
    device: String,
    /// It was sent from that device to a Chromecast.
    on_chromecast: bool,
    /// Milliseconds since 1970.
    started_at: i64,
    /// Milliseconds since 1970, up to a minute behind.
    last_used_at: i64,
    way: Way,
    /// Why it is converted. Empty for `as_is`.
    reasons: Vec<Reason>,
}

/// Who is watching what, and on which device: every playback session with a pass that works. A player that
/// was closed without `stopPlayback` stays in it for 2 hours. For admins.
#[utoipa::path(
    get,
    path = "/playback",
    operation_id = "listPlayback",
    responses((status = 200, description = "The last started first", body = Vec<NowPlaying>), GuardErrors, CommonErrors)
)]
async fn playing(
    OrKey(_by): OrKey<Admin>,
    State(app): State<App>,
) -> Result<Json<Vec<NowPlaying>>, Failure> {
    let now = app.clock.now();
    let mut db = app.db.begin().await?;
    // `look` decides. This only leaves out what it would refuse anyway.
    let open: Vec<Playback> = sqlx::query_as(
        "SELECT * FROM playbacks WHERE ended IS NULL AND used_at > ? ORDER BY started_at DESC, id",
    )
    .bind(now - SILENCE)
    .fetch_all(&mut *db)
    .await?;
    let mut playing = Vec::new();
    for playback in open {
        let Ok(title) = playback.look(&mut db, now).await? else {
            continue;
        };
        let (person_name, device) = sqlx::query_as(
            "SELECT (SELECT name FROM accounts WHERE id = ?1),
                 (SELECT device FROM sessions WHERE id = ?2 UNION ALL SELECT name FROM api_keys WHERE id = ?2)",
        )
        .bind(&playback.person_id)
        .bind(&playback.session_id)
        .fetch_one(&mut *db)
        .await?;
        playing.push(NowPlaying {
            id: playback.id,
            title_id: playback.title_id,
            title_name: title.full_name(),
            person_id: playback.person_id,
            person_name,
            device,
            on_chromecast: playback.on_chromecast,
            started_at: playback.started_at,
            last_used_at: playback.used_at,
            way: playback.way,
            reasons: playback.reasons,
        });
    }
    Ok(Json(playing))
}

/// Stop anyone's playback session. It can't go on after that, but they can start the title again. For admins.
#[utoipa::path(
    delete,
    path = "/playback/{id}",
    operation_id = "stopAnyPlayback",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Stopped, or it had ended already"),
        (status = 404, description = "No such playback session", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn stop_any(
    OrKey(by): OrKey<Admin>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let person: Option<String> = sqlx::query_scalar("SELECT person_id FROM playbacks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&mut **change)
        .await?;
    let person = person.ok_or_else(not_found)?;
    if stop(&mut change, &id, Ending::StoppedByAdmin).await? {
        // Someone who was removed has no name any more.
        let name = accounts::find(&mut change, &person).await?;
        let name = name.map(|person| person.name).unwrap_or_default();
        change.save(What::PlaybackStopped, (&person, &name)).await?;
        app.conversions.end(&id).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_ended(db: &SqlitePool, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM playbacks WHERE used_at <= ?")
        .bind(now - KEPT_FOR)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, time::Duration};

    use axum::{
        body::{BodyDataStream, Bytes, to_bytes},
        extract::ConnectInfo,
        http::HeaderMap,
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        probe::{Audio, Subtitles},
        testing::{Film, PASSWORD, TestServer, Tv},
    };

    const MINUTES: u64 = 60;
    const HOURS: u64 = 60 * MINUTES;

    /// More than one piece of a long answer, and more than is read ahead.
    fn film() -> Vec<u8> {
        (0..1_000_000_u32).map(|n| (n / 7) as u8).collect()
    }

    /// `robin` belongs to the household `home`, reaches one library, and it has the title `film`.
    struct Home {
        server: TestServer,
        admin: String,
        household: String,
        robin: String,
        library: String,
        /// Shows robin's profile.
        tv: Tv,
    }

    impl Home {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let household = server.add_household(&admin, "home").await;
            let library = server.add_library(&admin, "Films").await;
            server.add_title(&library, "film", Some(12), &film()).await;
            let robin = server.add(&admin, "robin", "regular").await;
            let rights = json!({"household_id": household, "libraries": [library]});
            server.change(&admin, &robin, rights).await;
            let mut tv = server.tv("home").await;
            assert_eq!(server.switch(&mut tv, &robin, json!({})).await.status, 200);
            Self {
                server,
                admin,
                household,
                robin,
                library,
                tv,
            }
        }

        async fn play(&self, on_chromecast: bool) -> (String, String) {
            let new = json!({"title_id": "film", "on_chromecast": on_chromecast});
            let started = self.server.ask_tv(&self.tv, "POST /v1/me/playback", new);
            started_with(&started.await.body)
        }

        async fn admin(&self, what: &str, body: Value) {
            let answer = self.server.ask(&self.admin, what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
        }

        async fn sql(&self, query: &'static str) {
            let done = sqlx::raw_sql(query).execute(&self.server.app.db).await;
            done.unwrap();
        }

        async fn status(&self, address: &str) -> u16 {
            ask(&self.server, "HEAD", address, &[])
                .await
                .status()
                .as_u16()
        }

        fn wait(&self, seconds: u64) {
            self.server.app.clock.move_on(Duration::from_secs(seconds));
        }

        /// As nobody could ask any more once they are signed out.
        async fn ended(&self, id: &str) -> Option<Ending> {
            let mut db = self.server.app.db.begin().await.unwrap();
            let playback = sqlx::query_as::<_, Playback>("SELECT * FROM playbacks WHERE id = ?");
            let playback = playback.bind(id).fetch_one(&mut *db).await.unwrap();
            let now = self.server.app.clock.now();
            playback.look(&mut db, now).await.unwrap().err()
        }

        /// Opens the film and reads the first piece.
        async fn long_answer(&self, address: &str) -> BodyDataStream {
            let mut pieces = ask(&self.server, "GET", address, &[])
                .await
                .into_body()
                .into_data_stream();
            assert!(!pieces.try_next().await.unwrap().unwrap().is_empty());
            pieces
        }
    }

    fn started_with(body: &Value) -> (String, String) {
        let text = |name: &str| body[name].as_str().unwrap().to_owned();
        (text("id"), text("address"))
    }

    async fn ask(
        server: &TestServer,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        let peer = SocketAddr::from(([203, 0, 113, 9], 40000));
        let mut request = Request::builder().method(method).uri(address);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.extension(ConnectInfo(peer)).body(Body::empty());
        let answer = server.router.clone().oneshot(request.unwrap()).await;
        answer.unwrap()
    }

    async fn read(answer: Response) -> (u16, HeaderMap, Bytes) {
        let (parts, body) = answer.into_parts();
        let body = to_bytes(body, 2_000_000).await.unwrap();
        (parts.status.as_u16(), parts.headers, body)
    }

    #[tokio::test]
    async fn a_pass_opens_its_title_for_any_website_and_in_parts() {
        let home = Home::new().await;
        let (server, film) = (&home.server, film());
        let (_, address) = home.play(false).await;
        assert!(address.starts_with("/s/rf_v_") && address.ends_with("/video"));

        // What a browser adds doesn't matter, also when it is wrong.
        let foreign = [
            ("origin", "https://cast.example"),
            ("cookie", "rustfin_http=rf_s_wrong"),
            ("authorization", "Bearer rf_s_wrong"),
        ];
        let (status, headers, body) = read(ask(server, "GET", &address, &foreign).await).await;
        assert_eq!((status, &body[..]), (200, &film[..]));
        for (name, value) in [
            ("access-control-allow-origin", "*"),
            (
                "access-control-expose-headers",
                "accept-ranges,content-length,content-range",
            ),
            ("accept-ranges", "bytes"),
            ("content-type", "video/mp4"),
            ("content-length", "1000000"),
        ] {
            assert_eq!(headers[name], value, "{name}");
        }
        for name in ["access-control-allow-credentials", "set-cookie"] {
            assert!(!headers.contains_key(name), "{name}");
        }

        for (range, status, expected, size) in [
            ("bytes=0-9", 206, &film[..10], "bytes 0-9/1000000"),
            (
                "bytes=999990-",
                206,
                &film[999_990..],
                "bytes 999990-999999/1000000",
            ),
            (
                "bytes=-5",
                206,
                &film[999_995..],
                "bytes 999995-999999/1000000",
            ),
            (
                "bytes=1000000-",
                416,
                &br#"{"error":"bad_request"}"#[..],
                "bytes */1000000",
            ),
            (
                "bytes=0-1,5-6",
                416,
                br#"{"error":"bad_request"}"#,
                "bytes */1000000",
            ),
        ] {
            let answer = read(ask(server, "GET", &address, &[("range", range)]).await).await;
            assert_eq!((answer.0, &answer.2[..]), (status, expected), "{range}");
            assert_eq!(answer.1["content-range"], size, "{range}");
        }
        let (status, headers, body) = read(ask(server, "HEAD", &address, &[]).await).await;
        assert_eq!((status, body.len()), (200, 0));
        assert_eq!(headers["content-length"], "1000000");

        let before = [
            ("origin", "https://cast.example"),
            ("access-control-request-method", "GET"),
            ("access-control-request-headers", "range,accept-encoding"),
        ];
        let (status, headers, _) = read(ask(server, "OPTIONS", &address, &before).await).await;
        assert_eq!(status, 200);
        assert_eq!(headers["access-control-allow-origin"], "*");
        assert_eq!(
            headers["access-control-allow-headers"],
            "range,accept-encoding"
        );
        assert_eq!(ask(server, "POST", &address, &[]).await.status(), 405);

        // Nothing tells a pass that ended from one that never was.
        let (id, ended) = home.play(false).await;
        let stop = format!("DELETE /v1/me/playback/{id}");
        assert_eq!(
            server.ask_tv(&home.tv, &stop, Value::Null).await.status,
            204
        );
        let other_file = address.replace("/video", "/other");
        for wrong in [
            &*ended,
            "/s/rf_v_made-up/video",
            "/s/%FF/video",
            &other_file,
            "/s/",
            "/s",
        ] {
            let (status, _, body) = read(ask(server, "GET", wrong, &[]).await).await;
            assert_eq!(
                (status, &body[..]),
                (404, &br#"{"error":"not_found"}"#[..]),
                "{wrong}"
            );
        }
        assert_eq!(home.status(&address).await, 200);

        let saved: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT pass_hash FROM playbacks ORDER BY rowid")
                .fetch_all(&server.app.db)
                .await
                .unwrap();
        let pass = address.split('/').nth(2).unwrap();
        assert_eq!(saved[0], Sha256::digest(pass)[..]);
    }

    #[tokio::test]
    async fn people_start_only_what_they_may_watch() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let others = server.add_library(&admin, "Others").await;
        for (library, name, rating) in [
            (&films, "for-6", Some(6)),
            (&films, "for-12", Some(12)),
            (&films, "unrated", None),
            (&others, "elsewhere", Some(0)),
        ] {
            server.add_title(library, name, rating, b"film").await;
        }
        let sam = server.add(&admin, "sam", "regular").await;
        let rights = json!({"libraries": [films], "rating_cap": 6});
        server.change(&admin, &sam, rights).await;
        let kid = server.sign_in("sam", PASSWORD).await;
        let robin = server.add(&admin, "robin", "regular").await;
        server
            .change(&admin, &robin, json!({"libraries": [films]}))
            .await;
        let robin = server.sign_in("robin", PASSWORD).await;
        let (key, _) = server.add_key(&robin).await;
        for (title, expected) in [
            ("for-6", [201, 201, 201, 201]),
            ("for-12", [404, 201, 201, 201]),
            ("unrated", [404, 201, 201, 201]),
            ("elsewhere", [404, 404, 404, 201]),
            ("none", [404, 404, 404, 404]),
        ] {
            for (token, expected) in [&kid, &robin, &key, &admin].into_iter().zip(expected) {
                let new = json!({"title_id": title});
                let answer = server.ask(token, "POST /v1/me/playback", new).await;
                assert_eq!(answer.status, expected, "{title}: {}", answer.body);
                if expected == 201 {
                    let (_, address) = started_with(&answer.body);
                    assert_eq!(ask(&server, "GET", &address, &[]).await.status(), 200);
                }
            }
        }
    }

    /// What ends a film on the device itself, and what of that ends one on a Chromecast.
    #[tokio::test]
    async fn every_ending_cuts_off_a_long_answer_and_keeps_its_reason() {
        for case in [
            "sign out",
            "sign out by an admin",
            "new household password",
            "household off",
            "household removed",
            "person off",
            "person off and on again",
            "person removed",
            "library taken",
            "library removed",
            "lower cap",
            "title gone",
            "film away",
            "own stop",
            "admin stop",
            "silence",
            "too long",
            "another profile",
            "same profile again",
            "picker",
            "nothing",
        ] {
            for on_chromecast in [false, true] {
                let mut home = Home::new().await;
                let (id, address) = home.play(on_chromecast).await;
                let mut film = home.long_answer(&address).await;
                let person = format!("/v1/accounts/{}", home.robin);
                let household = format!("/v1/accounts/{}", home.household);
                let none = Value::Null;
                let expected = match case {
                    "sign out" => {
                        let out = home
                            .server
                            .ask_tv(&home.tv, "POST /v1/sign-out", none)
                            .await;
                        assert_eq!(out.status, 204);
                        Some(Ending::SignedOut)
                    }
                    "sign out by an admin" => {
                        let devices = home.server.ask(&home.admin, "GET /v1/devices", none).await;
                        let devices = devices.body.as_array().unwrap().clone();
                        let tv = devices.iter().find(|one| one["account_name"] == "home");
                        let tv = tv.unwrap()["id"].as_str().unwrap();
                        home.admin(&format!("DELETE /v1/devices/{tv}"), Value::Null)
                            .await;
                        Some(Ending::SignedOut)
                    }
                    "new household password" => {
                        let what = format!("POST {household}/reset-link");
                        let link = home.server.ask(&home.admin, &what, none).await;
                        let path = link.body["path"].as_str().unwrap();
                        let secret = path.split_once('#').unwrap().1;
                        let new = json!({"secret": secret, "password": "nine purple kites"});
                        let set = home
                            .server
                            .ask_with("POST /v1/reset-password", new, &[])
                            .await;
                        assert_eq!(set.status, 200);
                        Some(Ending::SignedOut)
                    }
                    "household off" => {
                        home.admin(&format!("POST {household}/switch-off"), none)
                            .await;
                        Some(Ending::SwitchedOff)
                    }
                    "household removed" => {
                        home.admin(&format!("DELETE {household}"), none).await;
                        Some(Ending::SignedOut)
                    }
                    "person off" => {
                        home.admin(&format!("POST {person}/switch-off"), none).await;
                        Some(Ending::SwitchedOff)
                    }
                    // Nobody asked for the film in between.
                    "person off and on again" => {
                        home.admin(&format!("POST {person}/switch-off"), none.clone())
                            .await;
                        home.admin(&format!("POST {person}/switch-on"), none).await;
                        Some(Ending::SwitchedOff)
                    }
                    "person removed" => {
                        home.admin(&format!("DELETE {person}"), none).await;
                        Some(Ending::SwitchedOff)
                    }
                    "library taken" => {
                        home.admin(&format!("PATCH {person}"), json!({"libraries": []}))
                            .await;
                        Some(Ending::AccessLost)
                    }
                    "library removed" => {
                        let library = format!("DELETE /v1/libraries/{}", home.library);
                        home.admin(&library, none).await;
                        Some(Ending::AccessLost)
                    }
                    "lower cap" => {
                        home.admin(&format!("PATCH {person}"), json!({"rating_cap": 11}))
                            .await;
                        Some(Ending::AccessLost)
                    }
                    "title gone" => {
                        home.sql("DELETE FROM titles").await;
                        Some(Ending::AccessLost)
                    }
                    "film away" => {
                        home.sql("UPDATE titles SET missing_since = 1").await;
                        Some(Ending::FilmGone)
                    }
                    "own stop" => {
                        let what = format!("DELETE /v1/me/playback/{id}");
                        let stopped = home.server.ask_tv(&home.tv, &what, none).await;
                        assert_eq!(stopped.status, 204);
                        Some(Ending::Stopped)
                    }
                    "admin stop" => {
                        home.admin(&format!("DELETE /v1/playback/{id}"), none).await;
                        Some(Ending::StoppedByAdmin)
                    }
                    "silence" => {
                        home.wait(2 * HOURS);
                        Some(Ending::Silence)
                    }
                    "too long" => {
                        for _ in 0..23 {
                            home.wait(HOURS);
                            assert_eq!(home.status(&address).await, 200);
                        }
                        home.wait(HOURS);
                        Some(Ending::TimeLimit)
                    }
                    "another profile" | "same profile again" | "picker" => {
                        let to = match case {
                            "another profile" => {
                                home.server.add(&home.admin, "sam", "regular").await
                            }
                            "picker" => String::new(),
                            _ => home.robin.clone(),
                        };
                        if case == "another profile" {
                            let moved = json!({"household_id": home.household});
                            home.server.change(&home.admin, &to, moved).await;
                        }
                        let switched = home.server.switch(&mut home.tv, &to, json!({})).await;
                        assert_eq!(switched.status, 200, "{}", switched.body);
                        (!on_chromecast).then_some(Ending::ProfileSwitched)
                    }
                    _ => None,
                };
                let case = format!("{case}, on a Chromecast: {on_chromecast}");
                assert_eq!(home.ended(&id).await, expected, "{case}");
                home.wait(5);
                let next = film.try_next().await;
                assert_eq!(next.is_err(), expected.is_some(), "{case}");
                let status = if expected.is_some() { 404 } else { 200 };
                assert_eq!(home.status(&address).await, status, "{case}");
                assert_eq!(home.ended(&id).await, expected, "{case}");
            }
        }
    }

    /// The first check of a piece can be long ago when it is ready to go.
    #[tokio::test]
    async fn a_piece_is_checked_when_it_is_sent_not_when_it_was_asked_for() {
        let home = Home::new().await;
        let (id, address) = home.play(false).await;
        let pass = Sha256::digest(address.split('/').nth(2).unwrap()).into();
        let app = home.server.app.clone();
        // A disk that takes 5 seconds, and in that time the film is stopped.
        let slow = stream::once(async move {
            app.clock.move_on(Duration::from_secs(5));
            stop(&mut app.db.acquire().await.unwrap(), &id, Ending::Stopped)
                .await
                .unwrap();
            Ok::<_, io::Error>("piece")
        });
        let app = home.server.app.clone();
        let now = app.clock.now();
        let sent = while_it_works(app, pass, now, Body::from_stream(slow));
        assert!(to_bytes(sent, 100).await.is_err());
    }

    #[tokio::test]
    async fn reading_on_keeps_a_pass_and_a_profile_in_use() {
        let mut home = Home::new().await;
        let (id, address) = home.play(false).await;
        let mut film = home.long_answer(&address).await;
        // Five hours of one answer, with no other request.
        for _ in 0..5 {
            home.wait(HOURS);
            assert!(film.try_next().await.unwrap().is_some());
        }
        assert_eq!(home.ended(&id).await, None);
        assert_eq!(home.server.watching(&mut home.tv).await, "robin");

        // Written once a minute, whatever the player does.
        let used = async || -> (i64, i64) {
            let query =
                "SELECT p.used_at, s.used_at FROM playbacks p JOIN sessions s ON s.id = session_id";
            let query = sqlx::query_as(query);
            query.fetch_one(&home.server.app.db).await.unwrap()
        };
        let before = used().await;
        home.wait(50);
        assert_eq!(home.status(&address).await, 200);
        assert_eq!(used().await, before);
        home.wait(10);
        assert_eq!(home.status(&address).await, 200);
        let after = used().await;
        assert!(after.0 >= before.0 + MINUTE && after.1 >= before.1 + MINUTE);
    }

    #[tokio::test]
    async fn a_start_the_app_calls_background_still_keeps_the_profile_open() {
        let mut home = Home::new().await;
        home.wait(4 * HOURS - 30);
        let token = format!("Bearer {}", home.tv.token);
        let headers = [
            ("authorization", &*token),
            ("rustfin-switch-number", &home.tv.number),
            ("rustfin-background", "1"),
        ];
        let new = json!({"title_id": "film"});
        let started = home
            .server
            .ask_with("POST /v1/me/playback", new, &headers)
            .await;
        let (_, address) = started_with(&started.body);
        home.wait(40);
        assert_eq!(home.server.watching(&mut home.tv).await, "robin");
        assert_eq!(home.status(&address).await, 200);
    }

    #[tokio::test]
    async fn a_film_on_a_chromecast_outlives_the_profile_and_doesnt_hold_it_open() {
        let mut home = Home::new().await;
        let (id, address) = home.play(true).await;
        // Paused all evening. Only the page on the Chromecast says something.
        for _ in 0..10 {
            home.wait(HOURS / 2);
            assert_eq!(home.status(&address).await, 200);
        }
        assert_eq!(
            home.server.watching(&mut home.tv).await,
            "",
            "back to the picker"
        );
        assert_eq!(home.status(&address).await, 200);

        // A second film, perhaps on another TV. The one it replaces goes silent.
        let robin = home.robin.clone();
        home.server.switch(&mut home.tv, &robin, json!({})).await;
        let (_, second) = home.play(true).await;
        home.wait(HOURS + HOURS / 2);
        assert_eq!(home.status(&second).await, 200);
        home.wait(HOURS / 2);
        assert_eq!(home.ended(&id).await, Some(Ending::Silence));
        assert_eq!(home.status(&second).await, 200);

        // The person themselves can stop it from another device.
        let phone = home.server.sign_in("robin", PASSWORD).await;
        let (id, address) = home.play(true).await;
        let what = format!("DELETE /v1/me/playback/{id}");
        assert_eq!(
            home.server.ask(&phone, &what, Value::Null).await.status,
            204
        );
        assert_eq!(home.status(&address).await, 404);
    }

    #[tokio::test]
    async fn lost_access_that_a_player_ran_into_stays_the_end() {
        let home = Home::new().await;
        let (id, address) = home.play(false).await;
        let person = format!("PATCH /v1/accounts/{}", home.robin);
        home.admin(&person, json!({"libraries": []})).await;
        assert_eq!(home.status(&address).await, 404);
        home.admin(&person, json!({"libraries": [home.library]}))
            .await;
        assert_eq!(home.status(&address).await, 404);
        assert_eq!(home.ended(&id).await, Some(Ending::AccessLost));
    }

    /// As when its disk was off for a moment.
    #[tokio::test]
    async fn a_film_that_comes_back_goes_on_and_a_right_that_was_lost_doesnt() {
        let home = Home::new().await;
        let (id, address) = home.play(false).await;
        let renew = async || {
            let what = format!("POST /v1/me/playback/{id}/pass");
            home.server.ask_tv(&home.tv, &what, Value::Null).await
        };
        for _ in 0..2 {
            home.sql("UPDATE titles SET missing_since = 1").await;
            assert_eq!(home.status(&address).await, 404);
            let refused = renew().await;
            assert_eq!(
                (refused.status, &refused.body["error"]),
                (409, &json!("file_not_there"))
            );
            assert_eq!(home.ended(&id).await, Some(Ending::FilmGone));
            home.sql("UPDATE titles SET missing_since = NULL").await;
            assert_eq!(home.status(&address).await, 200);
        }
        // It was away for so long that the pass ended in the meantime.
        home.sql("UPDATE titles SET missing_since = 1").await;
        home.wait(2 * HOURS);
        assert_eq!(renew().await.status, 409);
        home.sql("UPDATE titles SET missing_since = NULL").await;
        let renewed = renew().await;
        assert_eq!(renewed.status, 200, "{}", renewed.body);
        let (_, address) = started_with(&renewed.body);
        assert_eq!(home.status(&address).await, 200);

        // Someone who may not see it hears nothing of the disk.
        home.sql("UPDATE titles SET missing_since = 1").await;
        home.sql("UPDATE accounts SET rating_cap = 6 WHERE name = 'robin'")
            .await;
        assert_eq!(home.status(&address).await, 404);
        home.sql("UPDATE accounts SET rating_cap = NULL WHERE name = 'robin'")
            .await;
        home.sql("UPDATE titles SET missing_since = NULL").await;
        assert_eq!(home.ended(&id).await, Some(Ending::AccessLost));
    }

    /// The device goes back to the picker after the guard let the request in.
    #[tokio::test]
    async fn nothing_is_done_for_someone_who_left_a_moment_ago() {
        let mut home = Home::new().await;
        let (id, _) = home.play(true).await;
        home.wait(2 * HOURS);
        let mut guards = Vec::new();
        for _ in 0..3 {
            guards.push(home.tv.guard::<OrKey<SignedIn>>(&home.server).await);
        }
        let by_itself = home.tv.guard::<ByItself>(&home.server).await;
        let mut by = guards.into_iter();
        let mut by = || by.next().unwrap();
        let left = home.server.switch(&mut home.tv, "", json!({})).await;
        assert_eq!(left.status, 200);
        let app = || State(home.server.app.clone());
        let new = Input(NewPlayback {
            title_id: "film".into(),
            on_chromecast: false,
            from_start: false,
            sound: None,
        });
        let last = Query(LastPlace { position_ms: None });
        let place = Input(NewPosition {
            position_ms: 90_000,
        });
        let errors = [
            start(by(), app(), new).await.err(),
            renew(by(), app(), Id(id.clone())).await.err(),
            stop_mine(by(), app(), Id(id.clone()), last).await.err(),
            save_position(by_itself, app(), Id(id.clone()), place)
                .await
                .err(),
        ];
        for error in errors {
            assert!(matches!(error.unwrap().error, ErrorCode::ProfileChanged));
        }
        assert_eq!(home.ended(&id).await, Some(Ending::Silence));
    }

    #[tokio::test]
    async fn a_key_plays_until_it_is_removed() {
        let home = Home::new().await;
        let phone = home.server.sign_in("robin", PASSWORD).await;
        let (key, key_id) = home.server.add_key(&phone).await;
        let new = json!({"title_id": "film"});
        let started = home.server.ask(&key, "POST /v1/me/playback", new).await;
        let (id, address) = started_with(&started.body);
        assert_eq!(home.status(&address).await, 200);
        let remove = format!("DELETE /v1/me/api-keys/{key_id}");
        assert_eq!(
            home.server.ask(&phone, &remove, Value::Null).await.status,
            204
        );
        assert_eq!(home.status(&address).await, 404);
        assert_eq!(home.ended(&id).await, Some(Ending::SignedOut));
    }

    #[tokio::test]
    async fn a_new_pass_comes_only_after_silence_or_the_time_limit() {
        let home = Home::new().await;
        let renew = async |home: &Home, tv: &Tv, id: &str| {
            let what = format!("POST /v1/me/playback/{id}/pass");
            home.server.ask_tv(tv, &what, Value::Null).await
        };
        let (id, old) = home.play(false).await;
        assert_eq!(renew(&home, &home.tv, &id).await.status, 409, "it works");
        let mut film = home.long_answer(&old).await;
        home.wait(2 * HOURS);
        let what = format!("GET /v1/me/playback/{id}");
        let mine = home.server.ask_tv(&home.tv, &what, Value::Null).await;
        assert_eq!(mine.body["ended"], "silence");

        // The same person on another device of theirs may look, but not go on with it.
        let phone = home.server.sign_in("robin", PASSWORD).await;
        assert_eq!(
            home.server.ask(&phone, &what, Value::Null).await.status,
            200
        );
        let pass = format!("POST /v1/me/playback/{id}/pass");
        assert_eq!(
            home.server.ask(&phone, &pass, Value::Null).await.status,
            404
        );
        // For anyone else it isn't there.
        assert_eq!(
            home.server
                .ask(&home.admin, &what, Value::Null)
                .await
                .status,
            404
        );
        let stop = format!("DELETE /v1/me/playback/{id}");
        assert_eq!(
            home.server
                .ask(&home.admin, &stop, Value::Null)
                .await
                .status,
            404
        );

        let renewed = renew(&home, &home.tv, &id).await;
        assert_eq!(renewed.status, 200, "{}", renewed.body);
        let (same, new) = started_with(&renewed.body);
        assert_eq!(same, id);
        assert_eq!(
            (home.status(&old).await, home.status(&new).await),
            (404, 200)
        );
        assert!(film.try_next().await.is_err(), "sent with the old pass");

        // Access as it is at that moment.
        home.wait(2 * HOURS);
        home.sql("UPDATE accounts SET rating_cap = 6 WHERE name = 'robin'")
            .await;
        assert_eq!(renew(&home, &home.tv, &id).await.status, 409);

        // An admin's stop is final, also when the pass had ended already.
        let mut home = Home::new().await;
        let (id, _) = home.play(false).await;
        home.wait(2 * HOURS);
        home.admin(&format!("DELETE /v1/playback/{id}"), Value::Null)
            .await;
        assert_eq!(renew(&home, &home.tv, &id).await.status, 409);
        assert_eq!(home.ended(&id).await, Some(Ending::StoppedByAdmin));

        // Silence, and then a switch to someone else and back.
        let (id, _) = home.play(false).await;
        let (cast, _) = home.play(true).await;
        home.wait(2 * HOURS);
        let robin = home.robin.clone();
        assert_eq!(
            home.server
                .switch(&mut home.tv, &robin, json!({}))
                .await
                .status,
            200
        );
        assert_eq!(renew(&home, &home.tv, &id).await.status, 409);
        assert_eq!(renew(&home, &home.tv, &cast).await.status, 200);
    }

    #[tokio::test]
    async fn a_pass_says_what_can_be_heard_and_shown_and_picks_for_the_person() {
        let home = Home::new().await;
        let audio = |index, language: &str, title: Option<&str>, channels| Audio {
            index,
            codec: "aac".into(),
            channels,
            language: Some(language.into()),
            title: title.map(Into::into),
            ..Audio::default()
        };
        let subtitles = |index, codec: &str, language: &str, title: Option<&str>| Subtitles {
            index,
            codec: codec.into(),
            language: Some(language.into()),
            title: title.map(Into::into),
            is_forced: index == 5,
            ..Subtitles::default()
        };
        let mut film = Film::default();
        film.tracks.audio = vec![audio(1, "eng", Some("Surround"), 6)];
        film.tracks.subtitles = vec![
            subtitles(3, "subrip", "ger", Some("SDH")),
            subtitles(4, "hdmv_pgs_subtitle", "eng", None),
            subtitles(5, "ass", "eng", None),
            subtitles(6, "mov_text", "por", None),
            subtitles(7, "eia_608", "eng", None),
        ];
        let (server, library) = (&home.server, &home.library);
        server
            .add_film(library, "many", Some(12), b"film", film)
            .await;
        let start = async |more: Value| {
            let mut new = json!({"title_id": "many"});
            new.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            server.ask_tv(&home.tv, "POST /v1/me/playback", new).await
        };
        let pass = start(json!({})).await.body;
        assert_eq!(
            pass["sounds"],
            json!([{"index": 1, "language": "en", "title": "Surround", "channels": 6, "is_commentary": false}])
        );
        let shown = |id: &str, language: &str, title: Option<&str>, forced: bool, deaf: bool| json!({"id": id, "language": language, "title": title, "is_forced": forced, "is_for_deaf": deaf});
        assert_eq!(
            pass["subtitles"],
            json!([
                shown("3", "de", Some("SDH"), false, true),
                shown("5", "en", None, true, false),
                shown("6", "pt", None, false, false),
            ])
        );
        // Forced ones for the sound, until the person wants others.
        assert_eq!(
            json!([
                pass["sound"],
                pass["subtitle"],
                pass["has_picture_subtitles"]
            ]),
            json!([1, "5", true])
        );
        for (language, expected) in [
            (json!("ger"), "3"),
            (json!("pt-BR"), "6"),
            (json!("fr"), "5"),
            (json!(7), "5"),
            (json!(null), "5"),
        ] {
            let settings = json!({"playback.subtitle_language": language});
            let saved = server.ask_tv(&home.tv, "PATCH /v1/me/settings", settings);
            assert_eq!(saved.await.status, 200);
            let pass = start(json!({"sound": 1})).await.body;
            assert_eq!(pass["subtitle"], expected, "{language}");
        }
        let wrong = start(json!({"sound": 3})).await;
        assert_eq!(wrong.status, 422);
        // This server has no FFmpeg, which every film with more than one sound needs.
        let mut film = Film::default();
        film.tracks.audio = vec![audio(1, "eng", None, 2), audio(2, "ger", None, 2)];
        server.add_film(library, "two", None, b"film", film).await;
        let two = start(json!({"title_id": "two"})).await;
        assert_eq!(two.status, 409);
        assert_eq!(two.body["error"], "ffmpeg_missing");
        // One without anything of this.
        let plain = json!({"title_id": "film"});
        let plain = server.ask_tv(&home.tv, "POST /v1/me/playback", plain).await;
        let plain = plain.body;
        assert_eq!(
            json!([
                plain["subtitles"],
                plain["subtitle"],
                plain["has_picture_subtitles"]
            ]),
            json!([[], null, false])
        );
        // Another version of the file doesn't have the sound that they heard. Then it is the main one.
        let pass = start(json!({})).await.body;
        home.sql("UPDATE files SET tracks = json_set(tracks, '$.audio[0].index', 2)")
            .await;
        home.wait(2 * HOURS);
        let what = format!("POST /v1/me/playback/{}/pass", pass["id"].as_str().unwrap());
        let renewed = server.ask_tv(&home.tv, &what, Value::Null).await.body;
        assert_eq!((&pass["sound"], &renewed["sound"]), (&json!(1), &json!(2)));
    }

    /// As the part that converts will start one.
    #[tokio::test]
    async fn a_converted_film_has_its_own_address_and_says_why_also_with_a_new_pass() {
        let home = Home::new().await;
        let (id, address) = home.play(false).await;
        assert_eq!(home.status(&address).await, 200);
        home.sql(
            r#"UPDATE playbacks SET way = 'sound',
                 reasons = '[{"code":"sound_format","message":"This browser can''t play DTS sound."}]'"#,
        )
        .await;
        // The file itself isn't for this one.
        assert_eq!(home.status(&address).await, 404);
        assert_eq!(home.ended(&id).await, None);
        let why =
            json!([{"code": "sound_format", "message": "This browser can't play DTS sound."}]);
        let what = format!("GET /v1/me/playback/{id}");
        let mine = home.server.ask_tv(&home.tv, &what, Value::Null).await.body;
        let all = home
            .server
            .ask(&home.admin, "GET /v1/playback", Value::Null)
            .await;
        for shown in [&mine, &all.body[0]] {
            assert_eq!((&shown["way"], &shown["reasons"]), (&json!("sound"), &why));
        }
        home.wait(2 * HOURS);
        let what = format!("POST /v1/me/playback/{id}/pass");
        let renewed = home.server.ask_tv(&home.tv, &what, Value::Null).await.body;
        let address = renewed["address"].as_str().unwrap();
        assert!(address.starts_with("/s/rf_v_") && address.ends_with("/index.m3u8"));
        assert_eq!(
            json!([
                renewed["kind"],
                renewed["way"],
                renewed["reasons"],
                renewed["duration_ms"]
            ]),
            json!(["hls", "sound", why, 6_000_000])
        );
        // Until something converts.
        for name in ["index.m3u8", "0.ts", "x.ts", "video"] {
            let address = address.replace("index.m3u8", name);
            assert_eq!(home.status(&address).await, 404, "{name}");
        }
    }

    #[tokio::test]
    async fn admins_see_who_is_watching_what_and_can_stop_it() {
        let home = Home::new().await;
        let (id, address) = home.play(true).await;
        let (_, stopped) = home.play(false).await;
        let list = async || {
            let answer = home
                .server
                .ask(&home.admin, "GET /v1/playback", Value::Null)
                .await;
            answer.body.as_array().unwrap().clone()
        };
        assert_eq!(list().await.len(), 2);
        // A person who loses access is no longer watching, also before the player notices.
        home.sql("UPDATE playbacks SET title_id = 'gone' WHERE on_chromecast = 0")
            .await;
        assert_eq!(home.status(&stopped).await, 404);
        let playing = list().await;
        assert_eq!(playing.len(), 1);
        let shown = &playing[0];
        assert_eq!(
            json!([
                shown["id"],
                shown["title_name"],
                shown["person_name"],
                shown["device"],
                shown["on_chromecast"]
            ]),
            json!([id, "film", "robin", "Unknown device", true])
        );
        let stop = format!("DELETE /v1/playback/{id}");
        // The second time there is nothing left to stop, and nothing to write down.
        home.admin(&stop, Value::Null).await;
        home.admin(&stop, Value::Null).await;
        assert_eq!(home.status(&address).await, 404);
        assert!(list().await.is_empty());
        let none = home
            .server
            .ask(&home.admin, "DELETE /v1/playback/none", Value::Null)
            .await;
        assert_eq!(none.status, 404);

        let activity = home
            .server
            .ask(&home.admin, "GET /v1/activity", Value::Null)
            .await;
        let lines = activity.body["activity"].as_array().unwrap()[..3].iter();
        let lines = lines.map(|line| json!([line["what"], line["subject_name"], line["by_name"]]));
        assert_eq!(
            lines.collect::<Vec<_>>(),
            [
                json!(["playback_stopped", "robin", "alex"]),
                json!(["playback_started", "film", "robin"]),
                json!(["playback_started", "film", "robin"]),
            ]
        );
    }

    #[tokio::test]
    async fn old_playback_sessions_are_forgotten_a_week_after_their_last_use() {
        let home = Home::new().await;
        home.play(false).await;
        let left = async || -> i64 {
            let app = &home.server.app;
            remove_ended(&app.db, app.clock.now()).await.unwrap();
            let count = sqlx::query_scalar("SELECT count(*) FROM playbacks");
            count.fetch_one(&app.db).await.unwrap()
        };
        home.wait(7 * 24 * HOURS - MINUTES);
        assert_eq!(left().await, 1);
        home.wait(MINUTES);
        assert_eq!(left().await, 0);
    }

    /// Our own routes sign out whoever is switched off. A restored database can hold it otherwise.
    #[tokio::test]
    async fn a_household_that_is_off_plays_nothing() {
        let home = Home::new().await;
        let (id, address) = home.play(true).await;
        home.sql(
            "DROP TRIGGER off_signs_out;
             INSERT INTO account_off SELECT id, 'restore_review' FROM accounts WHERE is_household",
        )
        .await;
        assert_eq!(home.status(&address).await, 404);
        assert_eq!(home.ended(&id).await, Some(Ending::SwitchedOff));
    }
}
