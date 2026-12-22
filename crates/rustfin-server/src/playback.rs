//! Playing a title: playback sessions, the video pass each one has, sending the file, and who is
//! watching what.

use std::io;

use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{
        StatusCode,
        header::{CONTENT_RANGE, RANGE},
    },
    response::{IntoResponse, Response},
    routing::{any, get},
};
use futures_util::{TryStreamExt, stream};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use tower_http::services::ServeFile;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    clock::{DAY, HOUR, MINUTE, SECOND},
    db,
    logging::Secret,
    sessions::{self, Admin, OrKey, SignedIn, TokenHash},
};

/// A pass nobody used for so long has ended.
const SILENCE: i64 = 2 * HOUR;
/// And so has every pass this long after it was made.
const LONGEST: i64 = 24 * HOUR;
/// How often a long answer looks again whether its pass still works.
const CHECK_EVERY: i64 = 5 * SECOND;
/// How long after its last use an app can still read why a playback session ended.
const KEPT_FOR: i64 = 7 * DAY;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(start))
        .routes(routes!(mine, stop_mine))
        .routes(routes!(renew))
        .routes(routes!(playing))
        .routes(routes!(stop_any))
}

/// What a pass opens, with paths as seen from inside `/s`. Not in `/v1`, because a TV can't sign in:
/// the description of `startPlayback` says how it works.
pub fn files(app: App) -> Router {
    Router::new()
        .route("/{pass}/video", get(send))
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
    /// The person may not watch this title any more, or it is gone.
    AccessLost,
    /// The person, or the household that signed the device in, was switched off or removed.
    SwitchedOff,
    /// The person stopped it.
    Stopped,
    StoppedByAdmin,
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
}

#[derive(FromRow)]
struct Title {
    name: String,
    library_id: String,
    age_rating: Option<u8>,
    file: String,
}

/// The title, if this person may watch it.
async fn find_title(
    db: &mut SqliteConnection,
    id: &str,
    person: &Account,
) -> sqlx::Result<Option<Title>> {
    let title: Option<Title> =
        sqlx::query_as("SELECT name, library_id, age_rating, file FROM titles WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await?;
    Ok(title.filter(|title| {
        let is_old_enough = match (person.rating_cap, title.age_rating) {
            (None, _) => true,
            (Some(cap), Some(rating)) => rating <= cap,
            // Without a rating nobody knows, so not for a child.
            (Some(_), None) => false,
        };
        is_old_enough && person.libraries.contains(&title.library_id)
    }))
}

#[derive(FromRow)]
struct Playback {
    id: String,
    session_id: String,
    signed_in_by: String,
    person_id: String,
    title_id: String,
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
        let Some(title) = find_title(db, &self.title_id, &person).await? else {
            return Ok(Err(Ending::AccessLost));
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
async fn use_pass(app: &App, pass: &TokenHash) -> Result<Option<Title>, Failure> {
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
        Ok(title) => {
            // Also when it is in the future, after the clock was set back.
            if !(0..MINUTE).contains(&(now - playback.used_at)) {
                // A full disk, for example, is no reason to cut off a film.
                let _logged = save_use(app, &playback, now).await.map_err(Failure::from);
            }
            Ok(Some(title))
        }
        Err(ended) => {
            // Kept, or someone who gets their access back would have a stopped film start again.
            if !ended.is_renewable() {
                sqlx::query("UPDATE playbacks SET ended = ? WHERE pass_hash = ? AND ended IS NULL")
                    .bind(ended)
                    .bind(&pass[..])
                    .execute(&app.db)
                    .await?;
            }
            Ok(None)
        }
    }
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

/// Sends the title of a pass, or the part of it that was asked for.
async fn send(State(app): State<App>, Id(pass): Id, request: Request) -> Result<Response, Failure> {
    let pass: TokenHash = Sha256::digest(pass).into();
    let checked_at = app.clock.now();
    let title = use_pass(&app, &pass).await?;
    let title = title.ok_or_else(|| Failure::from(ErrorCode::NotFound))?;

    let ranges = request.headers().get(RANGE).cloned();
    let answer = ServeFile::new(title.file).try_call(request).await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            tracing::error!(%error, "can't read the file of a title");
            return Err(match error.kind() {
                io::ErrorKind::NotFound => ErrorCode::NotFound.into(),
                _ => ErrorCode::InternalServerError.into(),
            });
        }
    };
    let wants_more = ranges.is_some_and(|ranges| ranges.as_bytes().contains(&b','));
    if answer.status() == StatusCode::RANGE_NOT_SATISFIABLE && wants_more {
        let size = answer.headers().get(CONTENT_RANGE).cloned();
        let message = "Ask for one range at a time.";
        let mut refusal = ApiError::new(answer.status(), Some(message)).into_response();
        refusal.headers_mut().extend(
            [(CONTENT_RANGE, size)]
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?))),
        );
        return Ok(refusal);
    }
    Ok(answer.map(|body| while_it_works(app, pass, checked_at, Body::new(body))))
}

/// Passes `body` on, and cuts it off once the pass doesn't work any more.
fn while_it_works(app: App, pass: TokenHash, checked_at: i64, body: Body) -> Body {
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
}

/// A playback session with its new pass.
#[derive(Serialize, ToSchema)]
struct PlaybackPass {
    /// Of the playback session, for `getPlayback`, `stopPlayback` and `renewPass`.
    id: String,
    /// What comes after the server's address, such as `/s/rf_v_.../video`. It is shown only now.
    address: String,
}

impl PlaybackPass {
    fn new(id: String, pass: &Secret) -> Self {
        #[expect(clippy::disallowed_methods, reason = "this is how the app gets it")]
        let address = format!("/s/{}/video", pass.expose_secret());
        Self { id, address }
    }
}

/// Start playing a title: makes a playback session, and an address with a video pass in it.
///
/// Put the server's address in front of `address`, and give it to a player. It opens the file of this one
/// title, with `GET` and `HEAD`, for everyone who has it: it needs no sign-in, ignores cookies and
/// `Authorization`, and any website may read its answers. So don't show it or write it to a log. A player
/// can ask for a part with `Range`, but only for one part at a time: more than one gets a 416.
///
/// The pass is checked again every few seconds while the file is sent. It ends when this sign-in or API key
/// does, when someone else is picked on this device or its profile closes, when the person is switched
/// off or may not watch the title any more, when they or an admin stop it, after 2 hours without a
/// request or an answer under way that is being read (at most a minute sooner), and 24 hours after it
/// was made. Then a long answer is cut off, and every request gets a 404 that doesn't say why, like a
/// wrong address does: ask `getPlayback`. After the 2 or 24 hours, `renewPass` makes a new one.
///
/// Playing keeps the person's profile open on a household's device.
///
/// With `on_chromecast`, the film goes on when someone else is picked on this device or its profile
/// closes, and it doesn't keep the profile open. Everything else ends it just the same. Let the Chromecast
/// send a `HEAD` to the address every few minutes while it is paused, so the pass stays in use. A second
/// film doesn't stop the first, because there can be two TVs: call `stopPlayback` for the one it replaces.
#[utoipa::path(
    post,
    path = "/me/playback",
    operation_id = "startPlayback",
    request_body = NewPlayback,
    responses(
        (status = 201, description = "The playback session, with its pass", body = PlaybackPass),
        (status = 404, description = "No such title, or you may not watch it", body = ApiError),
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
    let mut change = Change::start(&app, &by).await?;
    let person = change.account(&by.account.id).await?;
    let title = find_title(&mut change, &new.title_id, &person).await?;
    let title = title.ok_or_else(|| {
        Failure::from(ErrorCode::NotFound).message("There is no such title in your libraries.")
    })?;
    let (pass, hash) = new_pass();
    let (id, now) = (db::random_id(), app.clock.now());
    let session = &by.session;
    let signed_in_by = session
        .household
        .as_ref()
        .map_or(&person.id, |home| &home.id);
    sqlx::query(
        "INSERT INTO playbacks (id, session_id, signed_in_by, person_id, title_id, on_chromecast,
             switch_number, started_at, pass_hash, pass_made_at, used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8, ?8)",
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
    .execute(&mut **change)
    .await?;
    if !new.on_chromecast {
        sessions::save_watching(&mut change, &session.id, session.switch_number, now).await?;
    }
    let about = (&*new.title_id, &*title.name);
    change.save(What::PlaybackStarted, about).await?;
    Ok((StatusCode::CREATED, Json(PlaybackPass::new(id, &pass))))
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
}

/// Whether one of your playback sessions still goes on, and if not, why. From any of your devices.
///
/// Ask this when the player stops. After `silence` and `time_limit` the player can go on by itself with
/// `renewPass`. After anything else, only start again when the person asks for it. It is forgotten about 7
/// days after its last use.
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
    Ok(Json(MyPlayback {
        id: playback.id,
        title_id: playback.title_id,
        on_chromecast: playback.on_chromecast,
        started_at: playback.started_at,
        ended,
    }))
}

/// Stop one of your playback sessions, from any of your devices. It can't go on after that.
#[utoipa::path(
    delete,
    path = "/me/playback/{id}",
    operation_id = "stopPlayback",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Stopped, or it had ended already"),
        (status = 404, description = "Not one of yours", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn stop_mine(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let mut db = db::change(&app.db).await?;
    by.again(&mut db, app.clock.now()).await?;
    find_mine(&mut db, &id, &by.account).await?;
    stop(&mut db, &id, Ending::Stopped).await?;
    db.commit().await?;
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
        (status = 409, description = "The pass still works, or this playback session is over", body = ApiError),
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
    db.commit().await?;
    Ok(Json(PlaybackPass::new(id, &pass)))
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
            title_name: title.name,
            person_id: playback.person_id,
            person_name,
            device,
            on_chromecast: playback.on_chromecast,
            started_at: playback.started_at,
            last_used_at: playback.used_at,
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
