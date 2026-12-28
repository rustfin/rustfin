//! Live updates: one stream of Server-Sent Events per open app.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};

use axum::{
    extract::{Request, State},
    http::{HeaderName, HeaderValue, header::CACHE_CONTROL},
    middleware,
    response::{IntoResponse, Sse, sse},
};
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::{
    broadcast::{Receiver, Sender, error::RecvError},
    watch,
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, Failure, GuardErrors},
    sessions::{self, BACKGROUND, OrKey, SignedIn},
};

/// How many events a slow app can be behind before it is told to reload.
const BACKLOG: usize = 256;
/// nginx, for one, cuts a connection that is silent for a minute.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// How often to look for changes to the database. It reads one number in shared memory.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// So many looks without a change, and every stream looks again anyway: a sign-in can run out.
const LOOK_ANYWAY: u32 = 60;

/// One live update.
// Each variant has its own `rename_all`, because utoipa ignores `rename_all_fields`.
#[derive(Clone, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    /// The first event on every connection.
    #[serde(rename_all = "snake_case")]
    Hello {
        /// The server's version.
        version: &'static str,
    },
    /// Some events were missed: load again what is on the screen.
    Reload,
    /// Titles came, went or changed: load them again. At most once a second. It says nothing about which,
    /// and comes to everyone.
    TitlesChanged,
    /// A library, its folders or a look through it changed. At most once a second.
    LibrariesChanged,
    /// Where you are in a film changed, on this device or another: load `listStarted` again. Only comes to you.
    #[serde(rename_all = "snake_case")]
    ProgressChanged {
        #[serde(skip)]
        #[schema(ignore)]
        person: String,
    },
}

/// What every stream listens to.
#[derive(Clone)]
pub struct Live {
    /// Gone once the server stops.
    events: Arc<Mutex<Option<Sender<LiveEvent>>>>,
    /// Tells each stream to look again at whose it is.
    look_again: watch::Sender<()>,
    /// Whether that event is about to go out.
    titles: Arc<AtomicBool>,
    libraries: Arc<AtomicBool>,
}

impl Live {
    pub fn new() -> Self {
        Self {
            events: Arc::new(Mutex::new(Some(Sender::new(BACKLOG)))),
            look_again: watch::Sender::new(()),
            titles: Arc::default(),
            libraries: Arc::default(),
        }
    }

    /// Call it after the change is saved, as often as there is one.
    pub fn titles_changed(&self) {
        self.send_soon(&self.titles, LiveEvent::TitlesChanged);
    }

    pub fn libraries_changed(&self) {
        self.send_soon(&self.libraries, LiveEvent::LibrariesChanged);
    }

    /// Call it after the change is saved. A player reports only every few seconds.
    pub fn progress_changed(&self, person: &str) {
        let person = person.to_owned();
        self.send(LiveEvent::ProgressChanged { person });
    }

    fn send(&self, event: LiveEvent) {
        let events = self.events.lock().expect("no panic while locked");
        if let Some(events) = &*events {
            // An error says that nobody listens.
            let _ = events.send(event);
        }
    }

    /// Every change in the next second goes with the same event.
    fn send_soon(&self, is_waiting: &Arc<AtomicBool>, event: LiveEvent) {
        if is_waiting.swap(true, SeqCst) {
            return;
        }
        let (live, is_waiting) = (self.clone(), is_waiting.clone());
        tokio::spawn(async move {
            tokio::time::sleep(LOOK_EVERY).await;
            // First: a change from now on needs an event of its own.
            is_waiting.store(false, SeqCst);
            live.send(event);
        });
    }

    /// Makes every stream look again after any change to the database, no matter who made it: a
    /// route, a job, or a command that runs beside the server.
    pub async fn watch(self, db: SqlitePool) {
        loop {
            if let Err(error) = self.watch_one_connection(&db).await {
                tracing::error!(%error, "can't watch the database for changes: trying again");
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }

    async fn watch_one_connection(&self, db: &SqlitePool) -> sqlx::Result<()> {
        // Always the same one: the number tells of changes made through other connections.
        let mut connection = db.acquire().await?;
        let mut seen = None;
        for look in 1_u32.. {
            let version = sqlx::query_scalar::<_, i64>("PRAGMA data_version")
                .fetch_one(&mut *connection)
                .await?;
            if seen != Some(version) || look % LOOK_ANYWAY == 0 {
                seen = Some(version);
                self.look_again.send_replace(());
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
        Ok(())
    }

    /// Ends every stream, now and later: an open one would hold up the stop.
    pub fn stop(&self) {
        self.events.lock().expect("no panic while locked").take();
    }

    pub fn subscribe(&self) -> Option<Receiver<LiveEvent>> {
        let channel = self.events.lock().expect("no panic while locked");
        channel.as_ref().map(Sender::subscribe)
    }
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(open))
        // An app keeps them open by itself, so they never count as use.
        .layer(middleware::map_request(async |mut request: Request| {
            let headers = request.headers_mut();
            headers.insert(BACKGROUND, HeaderValue::from_static("1"));
            request
        }))
}

/// Live updates, as Server-Sent Events.
///
/// After a lost connection, connect again and load again what is on the screen: missed events are
/// not sent again. It ends when you are signed out, when what you may do changes, and when someone else
/// is watching on this device or nobody is: connect again to find out.
#[utoipa::path(
    get,
    path = "/live",
    operation_id = "openLive",
    responses(
        (status = 200, description = "One event after another", body = LiveEvent, content_type = "text/event-stream"),
        GuardErrors,
        CommonErrors,
    )
)]
async fn open(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
) -> Result<impl IntoResponse, Failure> {
    let listener = Listener {
        channel: app.live.subscribe(),
        look_again: app.live.look_again.subscribe(),
        by,
        app,
    };
    // Something can have changed between the guard and the line above.
    if !listener.is_still_allowed().await? {
        return Err(sessions::not_signed_in());
    }
    let events = events(listener).map(|event| sse::Event::default().json_data(event));
    Ok((
        [
            (CACHE_CONTROL, "no-store"),
            // Tells nginx to pass each event on at once.
            (HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Sse::new(events).keep_alive(sse::KeepAlive::new().interval(KEEP_ALIVE)),
    ))
}

struct Listener {
    channel: Option<Receiver<LiveEvent>>,
    look_again: watch::Receiver<()>,
    by: SignedIn,
    app: App,
}

impl Listener {
    /// The next event this person may see. None ends the stream.
    async fn next(&mut self) -> Option<LiveEvent> {
        loop {
            let event = tokio::select! {
                event = self.channel.as_mut()?.recv() => match event {
                    Ok(event) => Some(event),
                    Err(RecvError::Lagged(_)) => Some(LiveEvent::Reload),
                    Err(RecvError::Closed) => return None,
                },
                Ok(()) = self.look_again.changed() => None,
            };
            if let Some(LiveEvent::ProgressChanged { person }) = &event
                && *person != self.by.account.id
            {
                continue;
            }
            // Also before each event: nothing goes to someone who was signed out a moment ago.
            // Without an answer from the database, nobody is allowed.
            if !self.is_still_allowed().await.unwrap_or(false) {
                return None;
            }
            if event.is_some() {
                return event;
            }
        }
    }

    /// Whether this person may do the same as when they connected. An error: they aren't signed in any
    /// more, or not watching on this device.
    async fn is_still_allowed(&self) -> Result<bool, Failure> {
        let mut db = self.app.db.acquire().await?;
        let now = self.by.again(&mut db, self.app.clock.now()).await?;
        Ok(now.account == self.by.account)
    }
}

fn events(listener: Listener) -> impl Stream<Item = LiveEvent> {
    let version = env!("CARGO_PKG_VERSION");
    let later = stream::unfold(listener, async |mut listener| {
        Some((listener.next().await?, listener))
    });
    stream::iter([LiveEvent::Hello { version }]).chain(later)
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, BodyDataStream};
    use serde_json::{Value, json};
    use tokio::time::Instant;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        clock::{DAY, MINUTE},
        http::tests::from_home,
        testing::{PASSWORD, TestServer, Tv},
    };

    /// Connects, and reads the first event.
    async fn connect(server: &TestServer, token: &str) -> BodyDataStream {
        let mut request = from_home("/v1/live");
        let token = format!("Bearer {token}").parse().unwrap();
        request.headers_mut().insert("authorization", token);
        let response = server.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        let mut stream = Body::into_data_stream(response.into_body());
        let hello = next(&mut stream).await.unwrap();
        assert!(
            hello.starts_with(r#"data: {"type":"hello","version":""#),
            "{hello}"
        );
        stream
    }

    async fn next(stream: &mut BodyDataStream) -> Option<String> {
        let bytes = stream.next().await?.unwrap();
        Some(String::from_utf8(bytes.to_vec()).unwrap())
    }

    /// Whether the next event is `Reload`, apart from what the calls of a test change in libraries.
    async fn is_reload(stream: &mut BodyDataStream) -> bool {
        loop {
            let event = next(stream).await.unwrap();
            if !event.contains("_changed") {
                return event.contains("reload");
            }
        }
    }

    fn send(server: &TestServer, event: LiveEvent) {
        let channel = server.app.live.events.lock().unwrap();
        channel.as_ref().unwrap().send(event).ok().unwrap();
    }

    #[tokio::test]
    async fn a_quiet_stream_stays_open_past_the_time_limit_and_ends_at_the_stop() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let mut stream = connect(&server, &admin).await;

        // The clock jumps ahead whenever nothing else is left to do.
        tokio::time::pause();
        // The wait for the first beat began while the clock still ran.
        assert!(next(&mut stream).await.unwrap().starts_with(':'));
        for _ in 0..10 {
            let last = Instant::now();
            assert!(next(&mut stream).await.unwrap().starts_with(':'));
            assert_eq!(last.elapsed().as_secs(), 15);
        }
        server.app.live.stop();
        assert_eq!(next(&mut stream).await, None);
        // One that connects while the server stops.
        tokio::time::resume();
        let mut late = connect(&server, &admin).await;
        assert_eq!(next(&mut late).await, None);
    }

    #[tokio::test]
    async fn a_client_that_fell_behind_is_told_to_reload() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let mut slow = connect(&server, &admin).await;
        let mut fast = connect(&server, &admin).await;
        for _ in 0..=BACKLOG {
            send(&server, LiveEvent::Hello { version: "x" });
            assert!(next(&mut fast).await.unwrap().contains("hello"));
        }
        let first = next(&mut slow).await.unwrap();
        assert_eq!(first, "data: {\"type\":\"reload\"}\n\n");
        assert!(next(&mut slow).await.unwrap().contains("hello"));
    }

    #[tokio::test(start_paused = true)]
    async fn many_changes_in_a_second_are_one_event_and_none_is_lost() {
        let live = Live::new();
        let mut events = live.subscribe().unwrap();
        let start = Instant::now();
        for second in 1..=3 {
            for _ in 0..100 {
                live.titles_changed();
            }
            let event = events.recv().await;
            assert!(matches!(event, Ok(LiveEvent::TitlesChanged)));
            assert_eq!(start.elapsed().as_secs(), second);
        }
        // The next one, so there were no more of the others.
        live.libraries_changed();
        let event = events.recv().await;
        assert!(matches!(event, Ok(LiveEvent::LibrariesChanged)));
    }

    #[tokio::test]
    async fn a_stream_ends_when_what_its_person_may_do_changes() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let sam = server.add(&admin, "sam", "regular").await;
        server.add(&admin, "robin", "regular").await;
        let account = format!("/v1/accounts/{sam}");
        for (what, body) in [
            (format!("PATCH {account}"), json!({"rating_cap": 12})),
            (format!("PATCH {account}"), json!({"libraries": [films]})),
            (format!("DELETE /v1/libraries/{films}"), Value::Null),
            ("POST /v1/sign-out".into(), Value::Null),
            (format!("POST {account}/switch-off"), Value::Null),
        ] {
            let token = server.sign_in("sam", PASSWORD).await;
            let other = server.sign_in("robin", PASSWORD).await;
            let mut sams = connect(&server, &token).await;
            let mut told = connect(&server, &token).await;
            let mut robins = connect(&server, &other).await;
            let by = if what.contains("sign-out") {
                &token
            } else {
                &admin
            };
            let answer = server.ask(by, &what, body).await;
            assert!(answer.status < 300, "{what}: {}", answer.body);
            // Already before the server has looked, nothing new goes out.
            send(&server, LiveEvent::Reload);
            assert_eq!(next(&mut told).await, None, "{what}");
            assert!(is_reload(&mut robins).await);
            server.app.live.look_again.send_replace(());
            assert_eq!(next(&mut sams).await, None, "{what}");
            send(&server, LiveEvent::Reload);
            assert!(is_reload(&mut robins).await);
        }

        // An API key, once it is removed.
        let robin = server.sign_in("robin", PASSWORD).await;
        let (key, id) = server.add_key(&robin).await;
        let mut stream = connect(&server, &key).await;
        let remove = format!("DELETE /v1/me/api-keys/{id}");
        assert_eq!(server.ask(&robin, &remove, Value::Null).await.status, 204);
        send(&server, LiveEvent::Reload);
        assert_eq!(next(&mut stream).await, None);

        // Without any change: the sign-in is too old.
        let token = server.sign_in("robin", PASSWORD).await;
        let mut stream = connect(&server, &token).await;
        let almost = Duration::from_millis((90 * DAY - MINUTE) as u64);
        server.app.clock.move_on(almost);
        send(&server, LiveEvent::Reload);
        assert!(is_reload(&mut stream).await);
        server.app.clock.move_on(Duration::from_secs(60));
        server.app.live.look_again.send_replace(());
        assert_eq!(next(&mut stream).await, None);
    }

    #[tokio::test]
    async fn a_stream_on_a_households_device_ends_at_every_switch_and_never_counts_as_use() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let household = server.add_household(&admin, "home").await;
        let sam = server.add(&admin, "sam", "regular").await;
        server
            .change(&admin, &sam, json!({"household_id": household}))
            .await;
        let mut tv = server.tv("home").await;
        let connect = async |tv: &Tv| {
            let mut request = from_home("/v1/live");
            let headers = request.headers_mut();
            let token = format!("Bearer {}", tv.token).parse().unwrap();
            headers.insert("authorization", token);
            headers.insert("rustfin-switch-number", tv.number.parse().unwrap());
            let response = server.router.clone().oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let mut stream = Body::into_data_stream(response.into_body());
            next(&mut stream).await.unwrap();
            (status, stream)
        };
        assert_eq!(connect(&tv).await.0, 403, "nobody is picked");
        // To the same person again, and then to nobody.
        assert_eq!(server.switch(&mut tv, &sam, json!({})).await.status, 200);
        for to in [&*sam, ""] {
            let (_, mut stream) = connect(&tv).await;
            assert_eq!(server.switch(&mut tv, to, json!({})).await.status, 200);
            send(&server, LiveEvent::Reload);
            assert_eq!(next(&mut stream).await, None);
        }

        assert_eq!(server.switch(&mut tv, &sam, json!({})).await.status, 200);
        let hours = |n: u64| Duration::from_secs(n * 60 * 60);
        server.app.clock.move_on(hours(3));
        let (status, mut stream) = connect(&tv).await;
        assert_eq!(status, 200);
        send(&server, LiveEvent::Reload);
        assert!(next(&mut stream).await.unwrap().contains("reload"));
        server.app.clock.move_on(hours(1));
        send(&server, LiveEvent::Reload);
        assert_eq!(next(&mut stream).await, None);
        assert_eq!(connect(&tv).await.0, 403);
        assert_eq!(server.watching(&mut tv).await, "");
    }

    /// What comes up to this event.
    async fn until(stream: &mut BodyDataStream, event: &str) -> String {
        let mut heard = String::new();
        while !heard.contains(&format!("{{\"type\":\"{event}\"}}")) {
            heard += &next(stream).await.expect("it goes on");
        }
        heard
    }

    #[tokio::test]
    async fn a_place_in_a_film_is_news_only_for_whoever_watches() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Films").await;
        server.add_title(&library, "film", None, b"film").await;
        let sam = server.add(&admin, "sam", "regular").await;
        let rights = json!({"libraries": [library]});
        server.change(&admin, &sam, rights).await;
        let phone = server.sign_in("sam", PASSWORD).await;
        let tv = server.sign_in("sam", PASSWORD).await;
        let mut on_tv = connect(&server, &tv).await;
        let mut elsewhere = connect(&server, &admin).await;
        let new = json!({"title_id": "film"});
        let started = server.ask(&phone, "POST /v1/me/playback", new).await;
        let id = started.body["id"].as_str().unwrap();
        let place = |minutes: u32| json!({"position_ms": minutes * 60_000});
        let report = format!("PUT /v1/me/playback/{id}/position");
        let stop = format!("DELETE /v1/me/playback/{id}?position_ms=1800000");
        let mark = "PUT /v1/titles/film/watched";
        for (what, body) in [
            (&*report, place(20)),
            (&stop, Value::Null),
            (mark, json!({"is_watched": true})),
        ] {
            let answer = server.ask(&phone, what, body).await;
            assert_eq!(answer.status, 204, "{what}");
            // That there is a new library can still come.
            until(&mut on_tv, "progress_changed").await;
        }
        send(&server, LiveEvent::Reload);
        let heard = until(&mut elsewhere, "reload").await;
        assert!(!heard.contains("progress"), "{heard}");
    }

    #[test]
    fn events_are_as_described() {
        let mut schema: serde_json::Value = serde_json::from_str(crate::api::openapi()).unwrap();
        let events = [
            LiveEvent::Hello { version: "1" },
            LiveEvent::Reload,
            LiveEvent::TitlesChanged,
            LiveEvent::LibrariesChanged,
            LiveEvent::ProgressChanged {
                person: "sam".into(),
            },
        ];
        let described = &schema["components"]["schemas"]["LiveEvent"]["oneOf"];
        assert_eq!(described.as_array().unwrap().len(), events.len());
        schema["$ref"] = "#/components/schemas/LiveEvent".into();
        let schema = jsonschema::validator_for(&schema).unwrap();
        for event in events {
            let event = serde_json::to_value(event).unwrap();
            assert!(schema.is_valid(&event), "{event}");
            assert!(!event.to_string().contains("sam"));
        }
        assert!(!schema.is_valid(&serde_json::json!({"type": "hello"})));
    }
}
