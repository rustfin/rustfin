//! What belongs to a series: its seasons, their episodes, and which episode comes next for someone.

use axum::{Json, extract::State};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id},
    progress::{self, Progress},
    sessions::{OrKey, SignedIn},
    titles::{self, Kind, Listed, Title, select_titles},
};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(episodes))
}

/// A season of a series. It is a title too: mark all of it as watched with `setWatched`.
#[derive(Serialize, ToSchema)]
pub struct Season {
    id: String,
    /// 0: the specials. None: videos of the series whose names say no episode.
    season: Option<i64>,
    /// Empty: nobody knows it. Then show its number.
    name: String,
    description: Option<String>,
    /// As with `getTitle`.
    poster: Option<String>,
    /// How many episodes of it are here.
    episodes: i64,
    /// How many of those you have seen.
    watched: i64,
}

/// The seasons of a series that this person may see: they asked `titles::find` for it.
pub async fn seasons(
    db: &mut SqliteConnection,
    person: &str,
    series: &str,
) -> sqlx::Result<Vec<Season>> {
    let titles: Vec<Title> = sqlx::query_as(select_titles!(
        "AND t.series_id = ?2 AND t.kind = 'season'
         ORDER BY t.season IS NULL, t.season = 0, t.season, t.id"
    ))
    .bind(person)
    .bind(series)
    .fetch_all(&mut *db)
    .await?;
    let counts: Vec<(Option<i64>, i64, i64)> = sqlx::query_as(
        "SELECT t.season, count(*), count(iif(p.is_watched, 1, NULL)) FROM titles t
         LEFT JOIN progress p ON (p.account_id, p.title_id) = (?1, t.id)
         WHERE t.series_id = ?2 AND t.kind = 'episode' AND t.missing_since IS NULL GROUP BY t.season",
    )
    .bind(person)
    .bind(series)
    .fetch_all(db)
    .await?;
    let seasons = titles.into_iter().map(|title| {
        let count = counts.iter().find(|(season, ..)| *season == title.season);
        let (_, episodes, watched) = count.copied().unwrap_or_default();
        Season {
            poster: titles::poster_of(&title),
            id: title.id,
            season: title.season,
            name: title.name,
            description: title.description,
            episodes,
            watched,
        }
    });
    Ok(seasons.collect())
}

/// The episode that comes after this one, whoever watches. None: it is the last, or no episode. Specials are only
/// followed by specials.
pub async fn after(
    db: &mut SqliteConnection,
    person: &str,
    title: &Title,
) -> sqlx::Result<Option<Title>> {
    let place = (&title.series_id, title.season, title.last_episode);
    match place {
        (Some(series), Some(season), Some(last)) => {
            next_after(db, person, series, season, last).await
        }
        _ => Ok(None),
    }
}

/// `last`: of a file with several episodes the last one, so that none of those comes again.
async fn next_after(
    db: &mut SqliteConnection,
    person: &str,
    series: &str,
    season: i64,
    last: i64,
) -> sqlx::Result<Option<Title>> {
    sqlx::query_as(select_titles!(
        "AND t.series_id = ?2 AND t.kind = 'episode' AND (t.season, t.episode) > (?3, ?4)
         AND (t.season = 0) = (?3 = 0) ORDER BY t.season, t.episode, t.last_episode, t.id LIMIT 1"
    ))
    .bind(person)
    .bind(series)
    .bind(season)
    .bind(last)
    .fetch_optional(db)
    .await
}

/// An episode that someone watched, or is in.
#[derive(FromRow)]
pub struct Seen {
    pub series_id: String,
    id: String,
    season: Option<i64>,
    last_episode: Option<i64>,
    position_ms: i64,
    pub seen_at: i64,
}

/// What a person has seen of one series, or of all: the last one first. Of several that were marked at once, the one
/// that comes last in the series.
///
/// A video that is no episode only counts while someone is in it, because nothing comes after it.
pub async fn seen(
    db: &mut SqliteConnection,
    person: &str,
    series: Option<&str>,
) -> sqlx::Result<Vec<Seen>> {
    sqlx::query_as(
        "SELECT t.series_id, t.id, t.season, t.last_episode, p.position_ms, p.seen_at
         FROM progress p JOIN titles t ON t.id = p.title_id
         WHERE p.account_id = ?1 AND t.kind = 'episode' AND t.series_id IS NOT NULL
             AND (?2 IS NULL OR t.series_id = ?2) AND p.seen_at IS NOT NULL
             AND (p.position_ms > 0 OR p.is_watched AND t.season IS NOT NULL)
         ORDER BY p.seen_at DESC, t.season DESC, t.last_episode DESC, t.id",
    )
    .bind(person)
    .bind(series)
    .fetch_all(db)
    .await
}

/// The episode of a series that someone goes on with. `seen`: what they have seen of it, as `seen` gives it.
///
/// It is the one that they are in, or the one after the last that they watched. Not where they were the first time,
/// when they have begun again. None: they saw the last one, or none at all.
pub async fn go_on<'a>(
    db: &mut SqliteConnection,
    person: &str,
    seen: impl IntoIterator<Item = &'a Seen>,
    has_ffmpeg: bool,
) -> sqlx::Result<Option<UpNext>> {
    let mut had_special = false;
    for seen in seen {
        if seen.season == Some(0) && had_special {
            continue;
        }
        if seen.position_ms > 0
            && let Some(title) = titles::find(db, person, &seen.id).await?
        {
            let here = UpNext::new(db, person, title, true, has_ffmpeg).await?;
            if here.position_ms > 0 {
                return Ok(Some(here));
            }
        }
        let (Some(season), Some(last)) = (seen.season, seen.last_episode) else {
            continue;
        };
        if let Some(title) = next_after(db, person, &seen.series_id, season, last).await? {
            let next = UpNext::new(db, person, title, true, has_ffmpeg).await?;
            return Ok(Some(next));
        }
        // After the last special they go on where they were in the series itself.
        had_special = season == 0;
        if !had_special {
            break;
        }
    }
    Ok(None)
}

/// The episode of a series to play now.
#[derive(Serialize, ToSchema)]
pub struct UpNext {
    pub episode: Listed,
    /// Where you are in it, in milliseconds. 0: at its start.
    pub position_ms: i64,
    /// How long it is, in milliseconds. None: its file doesn't say.
    pub duration_ms: Option<i64>,
    /// You are in the middle of the series, and go on with this one. Otherwise it is the first one: you saw none yet,
    /// or the last.
    pub has_started: bool,
    #[serde(skip)]
    place: (Option<i64>, Option<i64>),
}

impl UpNext {
    async fn new(
        db: &mut SqliteConnection,
        person: &str,
        title: Title,
        has_started: bool,
        has_ffmpeg: bool,
    ) -> sqlx::Result<Self> {
        let place = (title.season, title.last_episode);
        let files = titles::files_of(db, &[&title.id]).await?;
        let progress = progress::find(db, person, &title.id).await?;
        let episode = Listed::new(title, &files, has_ffmpeg);
        let duration_ms = titles::length(files, has_ffmpeg);
        Ok(Self {
            position_ms: progress.map_or(0, |is| is.in_file(duration_ms).position_ms),
            episode,
            duration_ms,
            has_started,
            place,
        })
    }

    /// Whether it comes after the episode with this season and number.
    pub fn is_after(&self, place: (Option<i64>, Option<i64>)) -> bool {
        self.place > place
    }
}

/// The episode to play now: the one that someone goes on with, or else the first.
pub async fn up_next(
    db: &mut SqliteConnection,
    person: &str,
    series: &str,
    has_ffmpeg: bool,
) -> sqlx::Result<Option<UpNext>> {
    let seen = seen(db, person, Some(series)).await?;
    if let Some(next) = go_on(db, person, &seen, has_ffmpeg).await? {
        return Ok(Some(next));
    }
    let first: Option<Title> = sqlx::query_as(select_titles!(
        "AND t.series_id = ?2 AND t.kind = 'episode'
         ORDER BY t.season IS NULL, t.season = 0, t.season, t.episode, t.last_episode, t.sort_name, t.id LIMIT 1"
    ))
    .bind(person)
    .bind(series)
    .fetch_optional(&mut *db)
    .await?;
    match first {
        Some(title) => Ok(Some(
            UpNext::new(db, person, title, false, has_ffmpeg).await?,
        )),
        None => Ok(None),
    }
}

/// The episodes of a season, or of all of a series, in their order. `title`: which one of those, from `titles::find`.
pub async fn episodes_of(
    db: &mut SqliteConnection,
    person: &str,
    title: &Title,
) -> sqlx::Result<Vec<Title>> {
    let is_series = title.kind == Kind::Series;
    let series = title.series_id.as_ref().unwrap_or(&title.id);
    sqlx::query_as(select_titles!(
        "AND t.series_id = ?2 AND t.kind = 'episode' AND (?3 OR t.season IS ?4)
         ORDER BY t.season, t.episode, t.last_episode, t.sort_name, t.id"
    ))
    .bind(person)
    .bind(series)
    .bind(is_series)
    .bind(title.season)
    .fetch_all(db)
    .await
}

/// An episode in the list of its season.
#[derive(Serialize, ToSchema)]
struct EpisodeInSeason {
    title: Listed,
    description: Option<String>,
    /// How long it is, in milliseconds. None: its file doesn't say.
    duration_ms: Option<i64>,
    /// How far you are. None: you never started it.
    progress: Option<Progress>,
}

/// The episodes of a season, in their order. `id` is that of the season, from `getTitle` for its series.
#[utoipa::path(
    get,
    path = "/titles/{id}/episodes",
    operation_id = "listEpisodes",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "All of them", body = Vec<EpisodeInSeason>),
        (status = 404, description = "No such season, or you may not see it", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn episodes(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<Vec<EpisodeInSeason>>, Failure> {
    let person = &by.account.id;
    let mut db = app.db.begin().await?;
    let season = titles::find(&mut db, person, &id).await?;
    let season = season.filter(|title| title.kind == Kind::Season);
    let season = season.ok_or_else(|| {
        Failure::from(ErrorCode::NotFound).message("There is no such season in your libraries.")
    })?;
    let titles = episodes_of(&mut db, person, &season).await?;
    let about: Vec<_> = titles
        .iter()
        .map(|title| (title.id.clone(), title.description.clone()))
        .collect();
    let titles = titles::listed(&mut db, titles, app.ffmpeg.is_found()).await?;
    let mut episodes = Vec::new();
    for ((title, duration_ms), (id, description)) in titles.into_iter().zip(about) {
        let progress = progress::find(&mut db, person, &id).await?;
        episodes.push(EpisodeInSeason {
            title,
            description,
            duration_ms,
            progress: progress.map(|is| is.in_file(duration_ms)),
        });
    }
    Ok(Json(episodes))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use crate::{
        clock::MINUTE,
        testing::{PASSWORD, TestServer},
    };

    const MIN: i64 = MINUTE;

    /// `sam` and the series `Comet`: two specials, two seasons, a file with two episodes, and a video that is none.
    /// The ID of each episode is its number.
    struct Room {
        server: TestServer,
        admin: String,
        sam: String,
    }

    impl Room {
        async fn new() -> Self {
            let server = TestServer::new().await;
            let admin = server.admin().await;
            let library = server.add_library(&admin, "Series").await;
            server.add_series(&library, "Comet", None).await;
            for (season, first, last) in [
                (1, 1, 1),
                (1, 2, 3),
                (1, 4, 4),
                (2, 1, 1),
                (2, 2, 2),
                (0, 1, 1),
                (0, 2, 2),
            ] {
                let id = format!("{season}x{first}");
                let place = Some((season, first, last));
                server.add_episode("Comet", &id, place).await;
            }
            server.add_episode("Comet", "interview", None).await;
            let id = server.add(&admin, "sam", "regular").await;
            let rights = json!({"libraries": [library]});
            server.change(&admin, &id, rights).await;
            let sam = server.sign_in("sam", PASSWORD).await;
            Self { server, admin, sam }
        }

        async fn ask(&self, what: &str, body: Value) -> Value {
            self.server.app.clock.move_on(Duration::from_secs(1));
            let answer = self.server.ask(&self.sam, what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            answer.body
        }

        /// Plays an episode up to here.
        async fn watch(&self, id: &str, position: i64) {
            let new = json!({"title_id": id});
            let pass = self.ask("POST /v1/me/playback", new).await;
            let pass = pass["id"].as_str().unwrap();
            let what = format!("DELETE /v1/me/playback/{pass}?position_ms={position}");
            self.ask(&what, Value::Null).await;
        }

        async fn mark(&self, id: &str, is_watched: bool) {
            let what = format!("PUT /v1/titles/{id}/watched");
            self.ask(&what, json!({"is_watched": is_watched})).await;
        }

        /// The one to go on with and the place in it, which the row and the series have to agree on. The row has none
        /// where the series begins again.
        async fn next(&self) -> Option<(String, i64)> {
            let row = self.ask("GET /v1/me/continue", Value::Null).await;
            let series = self.ask("GET /v1/titles/Comet", Value::Null).await;
            let next = &series["up_next"];
            let place = |title: &Value, at: &Value| {
                (
                    title["id"].as_str().unwrap().to_owned(),
                    at["position_ms"].as_i64().unwrap(),
                )
            };
            let place_there = place(&next["episode"], next);
            let row = row.as_array().unwrap();
            assert!(row.len() < 2);
            let found = row.first().map(|one| place(&one["title"], one));
            if next["has_started"] == true {
                assert_eq!(found.as_ref(), Some(&place_there));
            } else {
                assert_eq!((&found, &*place_there.0), (&None, "1x1"));
            }
            found
        }
    }

    fn at(id: &str, position: i64) -> Option<(String, i64)> {
        Some((id.to_owned(), position))
    }

    #[tokio::test]
    async fn the_next_episode_is_the_one_after_the_last_that_was_watched() {
        let room = Room::new().await;
        let end = 100 * MIN;
        assert_eq!(room.next().await, None);
        // Only a look.
        room.watch("1x1", MIN / 2).await;
        assert_eq!(room.next().await, None);
        for (id, position, expected) in [
            ("1x1", 20 * MIN, at("1x1", 20 * MIN)),
            ("1x1", end, at("1x2", 0)),
            // Its file has the third one too.
            ("1x2", 96 * MIN, at("1x4", 0)),
            ("1x4", end, at("2x1", 0)),
            ("2x1", 10 * MIN, at("2x1", 10 * MIN)),
            // Someone begins again, and has a short look at one that they saw the first time.
            ("1x1", end, at("1x2", 0)),
            ("1x4", MIN / 2, at("1x2", 0)),
            // They were in this one already.
            ("1x4", end, at("2x1", 10 * MIN)),
            // A special in between, and after the last one the series goes on.
            ("0x1", end, at("0x2", 0)),
            ("0x2", end, at("2x1", 10 * MIN)),
            // What is no episode only counts while they are in it.
            ("interview", 5 * MIN, at("interview", 5 * MIN)),
            ("interview", end, at("2x1", 10 * MIN)),
            ("2x1", end, at("2x2", 0)),
            // The last one.
            ("2x2", end, None),
        ] {
            room.watch(id, position).await;
            assert_eq!(room.next().await, expected, "{id} {position}");
        }
        // Another one comes in.
        room.server
            .add_episode("Comet", "3x1", Some((3, 1, 1)))
            .await;
        assert_eq!(room.next().await, at("3x1", 0));
        // It is each person's own.
        let row = room
            .server
            .ask(&room.admin, "GET /v1/me/continue", Value::Null)
            .await;
        assert_eq!(row.body, json!([]));
    }

    #[tokio::test]
    async fn what_people_mark_only_moves_them_forward() {
        let room = Room::new().await;
        room.mark("1x2", true).await;
        assert_eq!(room.next().await, at("1x4", 0));
        room.watch("2x1", 10 * MIN).await;
        // They saw that one elsewhere, long ago.
        room.mark("Comet-1", true).await;
        room.mark("Comet-0", true).await;
        assert_eq!(room.next().await, at("2x1", 10 * MIN));
        let series = room.ask("GET /v1/titles/Comet", Value::Null).await;
        let seasons = series["seasons"].as_array().unwrap().iter();
        let seasons: Vec<Value> = seasons
            .map(|is| json!([is["season"], is["episodes"], is["watched"]]))
            .collect();
        let expected = json!([[1, 3, 3], [2, 2, 0], [0, 2, 2], [null, 1, 0]]);
        assert_eq!(json!(seasons), expected);
        room.mark("2x1", true).await;
        assert_eq!(room.next().await, at("2x2", 0));
        // It was a mistake.
        room.mark("2x1", false).await;
        assert_eq!(room.next().await, at("2x1", 0));
        room.mark("Comet", true).await;
        assert_eq!(room.next().await, None);
        room.mark("Comet", false).await;
        assert_eq!(room.next().await, None);
        room.mark("Comet-1", true).await;
        assert_eq!(room.next().await, at("2x1", 0));
    }

    #[tokio::test]
    async fn a_season_has_its_episodes_in_order_and_each_the_one_after_it() {
        let room = Room::new().await;
        room.watch("1x1", 20 * MIN).await;
        for (season, expected) in [
            ("1", vec!["1x1", "1x2", "1x4"]),
            ("0", vec!["0x1", "0x2"]),
            ("other", vec!["interview"]),
        ] {
            let what = format!("GET /v1/titles/Comet-{season}/episodes");
            let list = room.ask(&what, Value::Null).await;
            let list = list.as_array().unwrap();
            let ids: Vec<_> = list
                .iter()
                .map(|one| one["title"]["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected);
            if season == "1" {
                assert_eq!(list[0]["progress"]["position_ms"], 20 * MIN);
                let place = &list[1]["title"]["in_series"];
                let expected = json!({"series_id": "Comet", "series_name": "Comet",
                    "season": 1, "episode": 2, "last_episode": 3});
                assert_eq!(*place, expected);
            }
        }
        for (id, next) in [
            ("1x1", json!("1x2")),
            ("1x2", json!("1x4")),
            ("1x4", json!("2x1")),
            ("2x2", Value::Null),
            ("0x1", json!("0x2")),
            ("0x2", Value::Null),
            ("interview", Value::Null),
        ] {
            let title = room.ask(&format!("GET /v1/titles/{id}"), Value::Null).await;
            assert_eq!(title["next"]["id"], next, "{id}");
        }
        for what in ["Comet", "Comet-1"] {
            let new = json!({"title_id": what});
            let refused = room.server.ask(&room.sam, "POST /v1/me/playback", new);
            assert_eq!(refused.await.status, 422);
        }
        let none = "GET /v1/titles/1x1/episodes";
        let none = room.server.ask(&room.sam, none, Value::Null).await;
        assert_eq!(none.status, 404);
        // An admin sees what it is of.
        let new = json!({"title_id": "1x2"});
        room.ask("POST /v1/me/playback", new).await;
        let playing = room
            .server
            .ask(&room.admin, "GET /v1/playback", Value::Null);
        assert_eq!(playing.await.body[0]["title_name"], "Comet S1 E2 1x2");
    }

    #[tokio::test]
    async fn films_and_series_have_lists_of_their_own_and_a_search_finds_episodes_too() {
        let room = Room::new().await;
        let list = async |what: &str| {
            let page = room
                .ask(&format!("GET /v1/titles{what}"), Value::Null)
                .await;
            let titles = page["titles"].as_array().unwrap().iter();
            let ids: Vec<_> = titles.map(|title| title["id"].clone()).collect();
            (json!(ids), page["kinds"].clone(), page["next"].clone())
        };
        assert_eq!(
            list("").await,
            (json!(["Comet"]), json!(["series"]), Value::Null)
        );
        let library: String = sqlx::query_scalar("SELECT id FROM libraries")
            .fetch_one(&room.server.app.db)
            .await
            .unwrap();
        for name in ["Zebra 1x", "Aurora"] {
            room.server.add_title(&library, name, None, b"film").await;
        }
        let both = json!(["film", "series"]);
        for (what, expected) in [
            ("", json!(["Aurora", "Comet", "Zebra 1x"])),
            ("?kind=film", json!(["Aurora", "Zebra 1x"])),
            ("?kind=series", json!(["Comet"])),
            ("?search=1x", json!(["Zebra 1x", "1x1", "1x2", "1x4"])),
            ("?search=1x&kind=episode", json!(["1x1", "1x2", "1x4"])),
            ("?search=1x&kind=film", json!(["Zebra 1x"])),
        ] {
            assert_eq!(
                list(what).await,
                (expected, both.clone(), Value::Null),
                "{what}"
            );
        }
        // Page by page.
        let (mut found, mut after) = (Vec::new(), String::new());
        loop {
            let (ids, _, next) = list(&format!("?search=1x&limit=1{after}")).await;
            found.push(ids[0].clone());
            let Some(next) = next.as_str() else { break };
            after = format!("&after={next}");
        }
        assert_eq!(json!(found), json!(["Zebra 1x", "1x1", "1x2", "1x4"]));
        let refused = room
            .server
            .ask(&room.sam, "GET /v1/titles?kind=season", Value::Null);
        assert_eq!(refused.await.status, 422);
    }
}
