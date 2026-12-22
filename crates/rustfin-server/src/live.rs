//! Live updates: one stream of Server-Sent Events per open app.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    extract::State,
    http::{HeaderName, header::CACHE_CONTROL},
    response::{IntoResponse, Sse, sse},
};
use futures_util::{Stream, StreamExt, stream};
use serde::Serialize;
use tokio::sync::broadcast::{Receiver, Sender, error::RecvError};
use utoipa::ToSchema;

use crate::api::{App, CommonErrors};

/// How many events a slow app can be behind before it is told to reload.
const BACKLOG: usize = 256;
/// nginx, for one, cuts a connection that is silent for a minute.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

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
}

/// The one channel every stream listens to. It is gone once the server stops.
#[derive(Clone)]
pub struct Live(Arc<Mutex<Option<Sender<LiveEvent>>>>);

impl Live {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Some(Sender::new(BACKLOG)))))
    }

    /// Ends every stream, now and later: an open one would hold up the stop.
    pub fn stop(&self) {
        self.0.lock().expect("no panic while locked").take();
    }

    fn subscribe(&self) -> Option<Receiver<LiveEvent>> {
        let channel = self.0.lock().expect("no panic while locked");
        channel.as_ref().map(Sender::subscribe)
    }
}

/// Live updates, as Server-Sent Events.
///
/// After a lost connection, connect again and load again what is on the screen: missed events are
/// not sent again.
// Open to anyone until accounts put sign-in in front of it: send nothing private before that.
#[utoipa::path(
    get,
    path = "/live",
    operation_id = "openLive",
    responses(
        (status = 200, description = "One event after another", body = LiveEvent, content_type = "text/event-stream"),
        CommonErrors,
    )
)]
pub async fn open(State(app): State<App>) -> impl IntoResponse {
    let events = events(app.live.subscribe()).map(|event| sse::Event::default().json_data(event));
    (
        [
            (CACHE_CONTROL, "no-store"),
            // Tells nginx to pass each event on at once.
            (HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Sse::new(events).keep_alive(sse::KeepAlive::new().interval(KEEP_ALIVE)),
    )
}

fn events(channel: Option<Receiver<LiveEvent>>) -> impl Stream<Item = LiveEvent> {
    let version = env!("CARGO_PKG_VERSION");
    let later = stream::unfold(channel, async |channel| {
        let mut channel = channel?;
        let event = match channel.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => LiveEvent::Reload,
            Err(RecvError::Closed) => return None,
        };
        Some((event, Some(channel)))
    });
    stream::iter([LiveEvent::Hello { version }]).chain(later)
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, BodyDataStream};
    use tokio::time::Instant;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        http::tests::{app, from_home},
        settings::Http,
    };

    async fn connect(shared: &App) -> BodyDataStream {
        let response = app(shared).oneshot(from_home("/v1/live")).await.unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        Body::into_data_stream(response.into_body())
    }

    async fn next(stream: &mut BodyDataStream) -> Option<String> {
        let bytes = stream.next().await?.unwrap();
        Some(String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn send(shared: &App, event: LiveEvent) {
        let channel = shared.live.0.lock().unwrap();
        channel.as_ref().unwrap().send(event).ok().unwrap();
    }

    #[tokio::test]
    async fn a_quiet_stream_stays_open_past_the_time_limit_and_ends_at_the_stop() {
        let shared = App::new(&Http::default());
        let mut stream = connect(&shared).await;
        let hello = next(&mut stream).await.unwrap();
        assert!(
            hello.starts_with(r#"data: {"type":"hello","version":""#),
            "{hello}"
        );

        // The clock jumps ahead whenever nothing else is left to do.
        tokio::time::pause();
        let start = Instant::now();
        for beat in 1..=10 {
            assert!(next(&mut stream).await.unwrap().starts_with(':'));
            assert_eq!(start.elapsed().as_secs(), beat * 15);
        }
        shared.live.stop();
        assert_eq!(next(&mut stream).await, None);
        // One that connects while the server stops.
        let mut late = connect(&shared).await;
        assert!(next(&mut late).await.is_some());
        assert_eq!(next(&mut late).await, None);
    }

    #[tokio::test]
    async fn a_client_that_fell_behind_is_told_to_reload() {
        let shared = App::new(&Http::default());
        let (mut slow, mut fast) = (connect(&shared).await, connect(&shared).await);
        next(&mut slow).await;
        next(&mut fast).await;
        for _ in 0..=BACKLOG {
            send(&shared, LiveEvent::Hello { version: "x" });
            assert!(next(&mut fast).await.unwrap().contains("hello"));
        }
        let first = next(&mut slow).await.unwrap();
        assert_eq!(first, "data: {\"type\":\"reload\"}\n\n");
        assert!(next(&mut slow).await.unwrap().contains("hello"));
    }

    #[test]
    fn events_are_as_described() {
        let mut schema: serde_json::Value = serde_json::from_str(crate::api::openapi()).unwrap();
        let events = [LiveEvent::Hello { version: "1" }, LiveEvent::Reload];
        let described = &schema["components"]["schemas"]["LiveEvent"]["oneOf"];
        assert_eq!(described.as_array().unwrap().len(), events.len());
        schema["$ref"] = "#/components/schemas/LiveEvent".into();
        let schema = jsonschema::validator_for(&schema).unwrap();
        for event in events {
            let event = serde_json::to_value(event).unwrap();
            assert!(schema.is_valid(&event), "{event}");
        }
        assert!(!schema.is_valid(&serde_json::json!({"type": "hello"})));
    }
}
