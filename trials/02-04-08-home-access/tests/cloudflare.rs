// Cloudflare client against a local fake API: records are never proxied, carry the tag, and the token stays in the header.
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, Uri},
    routing::get,
};
use serde_json::{Value, json};
use trial_home_access::dns::{Cloudflare, TAG};

type Seen = Arc<Mutex<Vec<(String, String, Option<Value>, String)>>>;

async fn fake_api() -> (String, Seen) {
    let seen: Seen = Arc::default();
    async fn handle(
        State(seen): State<Seen>,
        method: axum::http::Method,
        uri: Uri,
        headers: HeaderMap,
        body: Option<Json<Value>>,
    ) -> Json<Value> {
        let auth = headers["authorization"].to_str().unwrap().to_string();
        let path = uri.to_string();
        seen.lock()
            .unwrap()
            .push((method.to_string(), path.clone(), body.map(|b| b.0), auth));
        let result = if path.starts_with("/zones?") {
            json!([{ "id": "zone1" }])
        } else if path.contains("type=A&name=") {
            json!([{ "id": "r9", "type": "A", "name": "x", "content": "198.51.100.7" }])
        } else {
            json!({ "id": "r1", "type": "A", "name": "x", "content": "y" })
        };
        Json(json!({ "success": true, "errors": [], "result": result }))
    }
    let app = Router::new()
        .fallback(get(handle).post(handle).patch(handle).delete(handle))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (format!("http://{addr}"), seen)
}

#[tokio::test]
async fn records_are_dns_only_and_tagged() {
    let (base, seen) = fake_api().await;
    let cf = Cloudflare::connect(&base, "secret-token".into(), "zone.test")
        .await
        .unwrap();
    cf.create("A", "abc.zone.test", "192.168.1.5")
        .await
        .unwrap();
    cf.create("AAAA", "def.zone.test", "2001:db8::5")
        .await
        .unwrap();
    // DDNS: the record shows an old address, so it is patched.
    assert!(cf.upsert_a("x.zone.test", "203.0.113.9").await.unwrap());

    let seen = seen.lock().unwrap();
    for (_, _, _, auth) in seen.iter() {
        assert_eq!(auth, "Bearer secret-token");
    }
    let writes: Vec<&Value> = seen
        .iter()
        .filter(|(m, ..)| m == "POST" || m == "PATCH")
        .filter_map(|(_, _, b, _)| b.as_ref())
        .collect();
    assert_eq!(writes.len(), 3);
    for b in &writes {
        assert_eq!(b["proxied"], false, "{b}");
    }
    assert_eq!(writes[0]["comment"], TAG);
    assert_eq!(writes[2]["content"], "203.0.113.9");
}
