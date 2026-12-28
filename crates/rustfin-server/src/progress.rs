//! Where someone is in a film or an episode: which places count, what they can carry on with, and marking as watched.

use std::{cmp::Reverse, collections::HashMap};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{ApiError, App, CommonErrors, Failure, GuardErrors, Id, Input, InputErrors},
    clock::MINUTE,
    db,
    series::{self, Seen, UpNext},
    sessions::{OrKey, SignedIn},
    titles::{self, Kind, Listed, Title, select_titles},
};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(started))
        .routes(routes!(set_watched))
}

/// How many films and series the row "Continue watching" has.
const MOST_STARTED: usize = 20;

/// What a place in a film means.
#[derive(Debug, PartialEq)]
enum Place {
    /// In the first minute, or the first twentieth of a film under 20 minutes.
    NotStarted,
    At(i64),
    /// In the last twentieth. Never when nobody knows how long the film is.
    Watched,
}

impl Place {
    fn new(position: i64, length: Option<i64>) -> Self {
        // A length can come from a backup that anyone made.
        let part = |of: i64| length.map(|length| length.saturating_mul(of) / 20);
        if part(19).is_some_and(|end| position >= end) {
            Self::Watched
        } else if position < part(1).unwrap_or(MINUTE).min(MINUTE) {
            Self::NotStarted
        } else {
            Self::At(position)
        }
    }
}

/// Whether someone who is here in a film of this length has started it.
pub fn is_started(position: i64, length: Option<i64>) -> bool {
    Place::new(position, length) != Place::NotStarted
}

/// How far you are in a film.
#[derive(FromRow, Serialize, ToSchema)]
pub struct Progress {
    /// Where to carry on, in milliseconds. 0: from the start.
    pub position_ms: i64,
    /// You saw it to the end, or marked it as watched.
    is_watched: bool,
    /// Milliseconds since 1970.
    pub changed_at: i64,
}

impl Progress {
    /// As it is in a file of this length: another one can be shorter than the one the place is from.
    pub fn in_file(mut self, length: Option<i64>) -> Self {
        if !matches!(Place::new(self.position_ms, length), Place::At(_)) {
            self.position_ms = 0;
        }
        self
    }
}

pub async fn find(
    db: &mut SqliteConnection,
    person: &str,
    title: &str,
) -> sqlx::Result<Option<Progress>> {
    sqlx::query_as(
        "SELECT position_ms, is_watched, changed_at FROM progress WHERE account_id = ? AND title_id = ?",
    )
    .bind(person)
    .bind(title)
    .fetch_optional(db)
    .await
}

/// Where a person carries on in a film of this length: at 0 when they didn't start it, or saw it to the end.
pub async fn start_at(
    db: &mut SqliteConnection,
    person: &str,
    title: &str,
    length: Option<i64>,
) -> sqlx::Result<i64> {
    let saved = find(db, person, title).await?;
    Ok(saved.map_or(0, |saved| saved.in_file(length).position_ms))
}

/// Saves where a person is in a film of this length.
pub async fn save(
    db: &mut SqliteConnection,
    person: &str,
    title: &str,
    position: i64,
    length: Option<i64>,
    now: i64,
) -> sqlx::Result<()> {
    let (position, is_watched) = match Place::new(position, length) {
        Place::At(position) => (position, false),
        Place::Watched => (0, true),
        // Whoever only had a look didn't start it, and one that is watched stays so. But someone who was further on
        // and went back wants to begin at the start.
        Place::NotStarted => {
            sqlx::query(
                "UPDATE progress SET position_ms = 0, changed_at = ? WHERE account_id = ? AND title_id = ?",
            )
            .bind(now)
            .bind(person)
            .bind(title)
            .execute(db)
            .await?;
            return Ok(());
        }
    };
    write(db, person, title, position, is_watched, now, Some(now)).await
}

/// `seen_at`: which of a series was the last one says what comes next in it. None: they didn't see it.
async fn write(
    db: &mut SqliteConnection,
    person: &str,
    title: &str,
    position: i64,
    is_watched: bool,
    now: i64,
    seen_at: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO progress (account_id, title_id, position_ms, is_watched, changed_at, seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT DO UPDATE SET position_ms = excluded.position_ms, is_watched = excluded.is_watched,
             changed_at = excluded.changed_at, seen_at = excluded.seen_at",
    )
    .bind(person)
    .bind(title)
    .bind(position)
    .bind(is_watched)
    .bind(now)
    .bind(seen_at)
    .execute(db)
    .await?;
    Ok(())
}

/// After files went from one title to another: when none that is there is left in the first, its people carry on in the
/// other one. For someone who has a place in both, the one that changed last stays.
pub async fn bring_along(db: &mut SqliteConnection, from: &str, to: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO progress (account_id, title_id, position_ms, is_watched, changed_at, seen_at)
         SELECT account_id, ?2, position_ms, is_watched, changed_at, seen_at FROM progress
         WHERE title_id = ?1 AND NOT EXISTS (SELECT 1 FROM files WHERE title_id = ?1 AND missing_since IS NULL)
         ON CONFLICT DO UPDATE SET position_ms = excluded.position_ms, is_watched = excluded.is_watched,
             changed_at = excluded.changed_at, seen_at = excluded.seen_at WHERE excluded.changed_at > changed_at",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;
    Ok(())
}

/// A film or an episode you can carry on with.
#[derive(Serialize, ToSchema)]
struct StartedTitle {
    title: Listed,
    /// Where you are, in milliseconds. 0: at the start of an episode that comes after the last one you saw.
    position_ms: i64,
    /// How long it is, in milliseconds. None: its file doesn't say.
    duration_ms: Option<i64>,
    /// When you last watched it, or its series, in milliseconds since 1970.
    changed_at: i64,
}

/// The films you started and didn't finish, and the series you are in, for a row "Continue watching".
///
/// A series is in it once, with the episode to go on with: the one you stopped in, or the one after the last that you
/// saw. After its last episode it isn't in it any more.
///
/// The first minute of a film or an episode doesn't count as started, and in its last twentieth it counts as watched: see
/// `savePosition`. A film you may not see any more isn't in it, and neither is one whose files are all gone right now.
#[utoipa::path(
    get,
    path = "/me/continue",
    operation_id = "listStarted",
    responses(
        (status = 200, description = "At most 20, and the last one you watched first", body = Vec<StartedTitle>),
        GuardErrors,
        CommonErrors,
    )
)]
async fn started(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
) -> Result<Json<Vec<StartedTitle>>, Failure> {
    let person = &by.account.id;
    let mut db = app.db.begin().await?;
    let titles: Vec<Title> = sqlx::query_as(select_titles!(
        "AND t.kind = 'film' AND t.id IN (SELECT title_id FROM progress WHERE account_id = ?1 AND position_ms > 0 AND NOT is_watched)
         ORDER BY (SELECT changed_at FROM progress WHERE (account_id, title_id) = (?1, t.id)) DESC, t.id"
    ))
    .bind(person)
    .fetch_all(&mut *db)
    .await?;
    let has_ffmpeg = app.ffmpeg.is_found();
    let mut started = Vec::new();
    for title in titles {
        if started.len() == MOST_STARTED {
            break;
        }
        let Some(progress) = find(&mut db, person, &title.id).await? else {
            continue;
        };
        let files = titles::files_of(&mut db, &[&title.id]).await?;
        let title = Listed::new(title, &files, has_ffmpeg);
        let duration_ms = titles::length(files, has_ffmpeg);
        let progress = progress.in_file(duration_ms);
        if progress.position_ms == 0 {
            continue;
        }
        started.push(StartedTitle {
            title,
            position_ms: progress.position_ms,
            duration_ms,
            changed_at: progress.changed_at,
        });
    }
    // ponytail: reads all episodes that someone has ever seen, a few thousand rows. Keep the last one for each series
    // in a table if that gets slow.
    let mut all: Vec<Vec<Seen>> = Vec::new();
    let mut places = HashMap::new();
    for seen in series::seen(&mut db, person, None).await? {
        let at = *places.entry(seen.series_id.clone()).or_insert(all.len());
        if at == all.len() {
            all.push(Vec::new());
        }
        all[at].push(seen);
    }
    let films = started.len();
    for seen in all {
        if started.len() - films == MOST_STARTED {
            break;
        }
        let Some(next) = series::go_on(&mut db, person, &seen, has_ffmpeg).await? else {
            continue;
        };
        let UpNext {
            episode,
            position_ms,
            duration_ms,
            ..
        } = next;
        started.push(StartedTitle {
            title: episode,
            position_ms,
            duration_ms,
            changed_at: seen[0].seen_at,
        });
    }
    started.sort_by_key(|one| Reverse(one.changed_at));
    started.truncate(MOST_STARTED);
    Ok(Json(started))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Watched {
    is_watched: bool,
}

/// Mark a title as watched or not watched, for yourself. For a season or a series that is all of its episodes.
///
/// After the last episode that you mark as watched the next one comes, unless you are further on in the series already.
///
/// Either way it starts from the beginning the next time, and isn't in `listStarted` any more. A player that is still
/// going on with it changes that again, but not with its next `savePosition`: see there.
#[utoipa::path(
    put,
    path = "/titles/{id}/watched",
    operation_id = "setWatched",
    params(("id" = String, Path)),
    request_body = Watched,
    responses(
        (status = 204, description = "Saved"),
        (status = 404, description = "No such title, or you may not see it", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn set_watched(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
    Input(new): Input<Watched>,
) -> Result<StatusCode, Failure> {
    let now = app.clock.now();
    let mut db = db::change(&app.db).await?;
    let person = by.again(&mut db, now).await?.account.id;
    let title = titles::find(&mut db, &person, &id).await?;
    let title = title.ok_or_else(titles::no_title)?;
    let mut seen_at = new.is_watched.then_some(now);
    let (series, marked) = match title.kind {
        Kind::Film => (None, vec![title]),
        Kind::Episode => (title.series_id.clone(), vec![title]),
        Kind::Series | Kind::Season => {
            let series = title.series_id.clone().unwrap_or(title.id.clone());
            let marked = series::episodes_of(&mut db, &person, &title).await?;
            (Some(series), marked)
        }
    };
    if let Some(series) = series.filter(|_| new.is_watched) {
        let seen = series::seen(&mut db, &person, Some(&series)).await?;
        let before = series::go_on(&mut db, &person, &seen, app.ffmpeg.is_found()).await?;
        let places = marked.iter().map(|is| (is.season, is.last_episode));
        let last = places.max().unwrap_or_default();
        if before.is_some_and(|before| before.is_after(last)) {
            // They go on there all the same, so these come right before what they saw last.
            seen_at = seen.first().map(|last| last.seen_at - 1);
        }
    }
    for title in &marked {
        write(&mut db, &person, &title.id, 0, new.is_watched, now, seen_at).await?;
    }
    db.commit().await?;
    app.live.progress_changed(&person);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        api::ErrorCode,
        testing::{Film, PASSWORD, TestServer},
    };

    const MIN: i64 = MINUTE;

    #[test]
    fn a_place_says_whether_a_film_is_started_or_watched() {
        for (position, length, expected) in [
            (0, Some(100 * MIN), Place::NotStarted),
            (MIN - 1, Some(100 * MIN), Place::NotStarted),
            (MIN, Some(100 * MIN), Place::At(MIN)),
            (95 * MIN - 1, Some(100 * MIN), Place::At(95 * MIN - 1)),
            (95 * MIN, Some(100 * MIN), Place::Watched),
            (200 * MIN, Some(100 * MIN), Place::Watched),
            // A short one.
            (MIN / 2 - 1, Some(10 * MIN), Place::NotStarted),
            (MIN / 2, Some(10 * MIN), Place::At(MIN / 2)),
            // Nobody knows how long it is.
            (MIN - 1, None, Place::NotStarted),
            (900 * MIN, None, Place::At(900 * MIN)),
            // As a backup can have it.
            (MIN, Some(i64::MAX), Place::At(MIN)),
        ] {
            assert_eq!(
                Place::new(position, length),
                expected,
                "{position} of {length:?}"
            );
        }
    }

    /// `sam` watches `film`, which is 100 minutes long, on two devices.
    struct Room {
        server: TestServer,
        admin: String,
        library: String,
        phone: String,
        tv: String,
    }

    impl Room {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Films").await;
            server.add_title(&library, "film", None, b"film").await;
            let sam = server.add(&admin, "sam", "regular").await;
            let rights = json!({"libraries": [library]});
            server.change(&admin, &sam, rights).await;
            Self {
                phone: server.sign_in("sam", PASSWORD).await,
                tv: server.sign_in("sam", PASSWORD).await,
                server,
                admin,
                library,
            }
        }

        async fn ask(&self, token: &str, what: &str, body: Value) -> Value {
            self.server.app.clock.move_on(Duration::from_secs(1));
            let answer = self.server.ask(token, what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            answer.body
        }

        async fn start(&self, token: &str, more: Value) -> (String, i64) {
            let mut new = json!({"title_id": "film"});
            let more = more.as_object().unwrap().clone();
            new.as_object_mut().unwrap().extend(more);
            let pass = self.ask(token, "POST /v1/me/playback", new).await;
            let id = pass["id"].as_str().unwrap().to_owned();
            (id, pass["start_ms"].as_i64().unwrap())
        }

        async fn report(&self, token: &str, id: &str, position: i64) {
            let what = format!("PUT /v1/me/playback/{id}/position");
            self.ask(token, &what, json!({"position_ms": position}))
                .await;
        }

        async fn stop(&self, token: &str, id: &str, position: i64) {
            let what = format!("DELETE /v1/me/playback/{id}?position_ms={position}");
            self.ask(token, &what, Value::Null).await;
        }

        /// The place, and whether it is watched. None: never started.
        async fn progress(&self, token: &str) -> Option<(i64, bool)> {
            let title = self.ask(token, "GET /v1/titles/film", Value::Null).await;
            let progress = &title["progress"];
            let place = progress["position_ms"].as_i64()?;
            Some((place, progress["is_watched"].as_bool().unwrap()))
        }

        async fn row(&self, token: &str) -> Vec<Value> {
            let row = self.ask(token, "GET /v1/me/continue", Value::Null).await;
            row.as_array().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn a_film_goes_on_where_it_was_left_on_any_device() {
        let room = Room::new().await;
        let (first, start) = room.start(&room.phone, json!({})).await;
        assert_eq!(start, 0);
        // Only a look.
        room.report(&room.phone, &first, MIN - 1).await;
        assert_eq!(room.progress(&room.phone).await, None);
        room.report(&room.phone, &first, 42 * MIN).await;
        room.stop(&room.phone, &first, 43 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((43 * MIN, false)));
        let row = room.row(&room.tv).await;
        assert_eq!(row.len(), 1);
        assert_eq!(row[0]["title"]["id"], "film");
        assert_eq!(row[0]["title"]["can_play"], "yes");
        assert_eq!(
            json!([row[0]["position_ms"], row[0]["duration_ms"]]),
            json!([43 * MIN, 100 * MIN])
        );
        let (again, start) = room.start(&room.tv, json!({"from_start": true})).await;
        assert_eq!(start, 0);
        // It isn't lost as long as they only had a look.
        room.stop(&room.tv, &again, 0).await;
        let (second, start) = room.start(&room.tv, json!({})).await;
        assert_eq!(start, 43 * MIN);
        // Back to the start: the next time begins there.
        room.report(&room.tv, &second, 44 * MIN).await;
        room.report(&room.tv, &second, MIN / 2).await;
        assert_eq!(room.progress(&room.tv).await, Some((0, false)));
        assert!(room.row(&room.tv).await.is_empty());

        // To the end, and behind it.
        room.report(&room.tv, &second, 50 * MIN).await;
        room.report(&room.tv, &second, 101 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((0, true)));
        assert!(room.row(&room.tv).await.is_empty());
        let (third, start) = room.start(&room.tv, json!({})).await;
        assert_eq!(start, 0);
        room.report(&room.tv, &third, MIN / 2).await;
        assert_eq!(room.progress(&room.tv).await, Some((0, true)));
        room.report(&room.tv, &third, 2 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((2 * MIN, false)));
        // Nobody else has a place in it.
        assert_eq!(room.progress(&room.admin).await, None);
        assert!(room.row(&room.admin).await.is_empty());
    }

    #[tokio::test]
    async fn a_place_behind_the_end_of_a_shorter_file_is_none() {
        let room = Room::new().await;
        let (tv, _) = room.start(&room.tv, json!({})).await;
        room.report(&room.tv, &tv, 80 * MIN).await;
        for (minutes, place) in [(70, 0), (90, 80 * MIN)] {
            sqlx::query("UPDATE files SET duration_ms = ?")
                .bind(minutes * MIN)
                .execute(&room.server.app.db)
                .await
                .unwrap();
            assert_eq!(room.progress(&room.tv).await, Some((place, false)));
            assert_eq!(room.row(&room.tv).await.len(), usize::from(place > 0));
            assert_eq!(room.start(&room.tv, json!({})).await.1, place);
        }
    }

    #[tokio::test]
    async fn a_film_that_was_left_paused_takes_no_newer_place() {
        let room = Room::new().await;
        let (phone, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &phone, 20 * MIN).await;
        // It only opened there, and never played.
        let (idle, start) = room.start(&room.phone, json!({})).await;
        let (tv, _) = room.start(&room.tv, json!({})).await;
        room.report(&room.tv, &tv, 60 * MIN).await;
        room.stop(&room.phone, &phone, 20 * MIN).await;
        room.stop(&room.phone, &idle, start).await;
        assert_eq!(room.progress(&room.tv).await, Some((60 * MIN, false)));
        // One that was stopped, whose last report comes late.
        room.report(&room.phone, &phone, 21 * MIN).await;
        room.stop(&room.phone, &phone, 22 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((60 * MIN, false)));
        // But someone who goes on there does.
        let (phone, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &phone, 61 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((61 * MIN, false)));

        // For anyone else it isn't there.
        let what = format!("PUT /v1/me/playback/{phone}/position");
        let body = json!({"position_ms": 1});
        let refused = room.server.ask(&room.admin, &what, body).await;
        assert_eq!(refused.status, 404);
    }

    #[tokio::test]
    async fn a_phone_that_slept_takes_no_newer_place() {
        let room = Room::new().await;
        let day = Duration::from_secs(24 * 60 * 60);
        let clock = &room.server.app.clock;
        let (phone, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &phone, 20 * MIN).await;
        clock.move_on(Duration::from_secs(10));
        let (tv, _) = room.start(&room.tv, json!({})).await;
        room.report(&room.tv, &tv, 60 * MIN).await;
        // It sends where it was when it fell asleep.
        clock.move_on(day);
        room.report(&room.phone, &phone, 20 * MIN + 5_000).await;
        assert_eq!(room.progress(&room.tv).await, Some((60 * MIN, false)));
        // Someone goes on there all the same.
        clock.move_on(Duration::from_secs(10));
        room.report(&room.phone, &phone, 20 * MIN + 15_000).await;
        let expected = Some((20 * MIN + 15_000, false));
        assert_eq!(room.progress(&room.tv).await, expected);
        // Two that come together, the second from its player that closes.
        let (closed, _) = room.start(&room.phone, json!({})).await;
        let (tv, _) = room.start(&room.tv, json!({})).await;
        room.report(&room.tv, &tv, 61 * MIN).await;
        room.report(&room.phone, &closed, 20 * MIN + 5_000).await;
        room.stop(&room.phone, &closed, 20 * MIN + 9_000).await;
        assert_eq!(room.progress(&room.tv).await, Some((61 * MIN, false)));
        // While both go on, it stays with the first.
        let (phone, _) = room.start(&room.phone, json!({})).await;
        for minute in 70..73 {
            clock.move_on(Duration::from_secs(10));
            room.report(&room.tv, &tv, minute * MIN).await;
            room.report(&room.phone, &phone, (minute - 40) * MIN).await;
            assert_eq!(room.progress(&room.tv).await, Some((minute * MIN, false)));
        }
    }

    #[tokio::test]
    async fn a_player_that_never_got_to_its_place_loses_none() {
        let room = Room::new().await;
        let (tv, _) = room.start(&room.tv, json!({})).await;
        room.report(&room.tv, &tv, 60 * MIN).await;
        let (phone, start) = room.start(&room.phone, json!({})).await;
        assert_eq!(start, 60 * MIN);
        room.stop(&room.phone, &phone, 0).await;
        assert_eq!(room.progress(&room.tv).await, Some((60 * MIN, false)));
        // One that did, and went back to the start then.
        let (phone, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &phone, 61 * MIN).await;
        room.stop(&room.phone, &phone, 0).await;
        assert_eq!(room.progress(&room.tv).await, Some((0, false)));
    }

    #[tokio::test]
    async fn a_new_pass_begins_at_the_last_place() {
        let room = Room::new().await;
        let (id, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &id, 30_000).await;
        let clock = &room.server.app.clock;
        clock.move_on(Duration::from_secs(2 * 60 * 60));
        let what = format!("POST /v1/me/playback/{id}/pass");
        let pass = room.ask(&room.phone, &what, Value::Null).await;
        assert_eq!(pass["start_ms"], 30_000);
        // Silent again, and closed then.
        clock.move_on(Duration::from_secs(2 * 60 * 60));
        room.stop(&room.phone, &id, 5 * MIN).await;
        assert_eq!(room.progress(&room.phone).await, Some((5 * MIN, false)));
    }

    #[tokio::test]
    async fn people_mark_a_film_themselves() {
        let room = Room::new().await;
        let (id, _) = room.start(&room.phone, json!({})).await;
        room.report(&room.phone, &id, 20 * MIN).await;
        for is_watched in [true, false] {
            let body = json!({"is_watched": is_watched});
            room.ask(&room.tv, "PUT /v1/titles/film/watched", body)
                .await;
            assert_eq!(room.progress(&room.tv).await, Some((0, is_watched)));
            assert!(room.row(&room.tv).await.is_empty());
        }
        // The player that is still open there on the phone says nothing new.
        room.stop(&room.phone, &id, 20 * MIN).await;
        assert_eq!(room.progress(&room.tv).await, Some((0, false)));
    }

    #[tokio::test]
    async fn the_row_has_the_last_one_first_and_twenty_at_most() {
        let room = Room::new().await;
        let bare = || Film {
            duration_ms: None,
            ..Film::default()
        };
        for number in 0..21 {
            let name = format!("f{number}");
            let server = &room.server;
            server
                .add_film(&room.library, &name, None, b"film", bare())
                .await;
            let new = json!({"title_id": name});
            let pass = room.ask(&room.tv, "POST /v1/me/playback", new).await;
            room.report(&room.tv, pass["id"].as_str().unwrap(), 200 * MIN)
                .await;
        }
        let row = room.row(&room.tv).await;
        let ids: Vec<_> = row.iter().map(|one| one["title"]["id"].clone()).collect();
        let expected: Vec<_> = (1..21).rev().map(|n| json!(format!("f{n}"))).collect();
        assert_eq!(ids, expected);
        assert_eq!(row[0]["duration_ms"], Value::Null);
    }

    /// The reports of a player that nobody closed must not keep a grown-up's profile open for the next child.
    #[tokio::test]
    async fn each_profile_has_its_own_place_and_a_report_keeps_none_open() {
        let room = Room::new().await;
        let server = &room.server;
        let home = server.add_household(&room.admin, "home").await;
        let mut people = Vec::new();
        for name in ["robin", "kim"] {
            let id = server.add(&room.admin, name, "regular").await;
            let rights = json!({"household_id": home, "libraries": [room.library]});
            server.change(&room.admin, &id, rights).await;
            people.push(id);
        }
        let mut tv = server.tv("home").await;
        let ask = async |tv: &_, what: &str, body| {
            let answer = server.ask_tv(tv, what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            answer.body
        };
        let new = json!({"title_id": "film"});
        server.switch(&mut tv, &people[0], json!({})).await;
        let pass = ask(&tv, "POST /v1/me/playback", new).await;
        let place = format!(
            "PUT /v1/me/playback/{}/position",
            pass["id"].as_str().unwrap()
        );
        ask(&tv, &place, json!({"position_ms": 20 * MIN})).await;
        let old = tv.clone();
        server.switch(&mut tv, &people[1], json!({})).await;
        let row = ask(&tv, "GET /v1/me/continue", Value::Null).await;
        assert_eq!(row, json!([]));
        // The page of the one before is still open, and has the number of then.
        let late = crate::testing::Tv {
            token: tv.token.clone(),
            number: old.number,
        };
        let body = json!({"position_ms": 30 * MIN});
        assert_eq!(server.ask_tv(&late, &place, body).await.status, 403);

        server.switch(&mut tv, &people[0], json!({})).await;
        let title = ask(&tv, "GET /v1/titles/film", Value::Null).await;
        assert_eq!(title["progress"]["position_ms"], 20 * MIN);
        for hour in 1..=4 {
            server.app.clock.move_on(Duration::from_secs(60 * 60));
            let body = json!({"position_ms": (20 + hour) * MIN});
            let answer = server.ask_tv(&tv, &place, body).await;
            assert_eq!(answer.status < 300, hour < 4, "after {hour} hours");
        }
        assert_eq!(server.watching(&mut tv).await, "");

        // Someone leaves while a request of theirs is on its way.
        server.switch(&mut tv, &people[0], json!({})).await;
        let by = tv.guard::<OrKey<SignedIn>>(server).await;
        server.switch(&mut tv, "", json!({})).await;
        let app = State(server.app.clone());
        let new = Input(Watched { is_watched: true });
        let refused = set_watched(by, app, Id("film".to_owned()), new).await;
        assert!(matches!(refused, Err(why) if matches!(why.error, ErrorCode::ProfileChanged)));
    }
}
