//! What a signed-in device can play, as it found out by playing a short clip of each kind.

use std::collections::BTreeMap;

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::types;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::wrong_input,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    sessions::SignedIn,
};

const MOST: usize = 100;
const LONGEST_NAME: usize = 64;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(mine, save))
}

/// What really played on this device, for each way a web page can play a file. A name is a codec, such as
/// `hevc10` or `eac3`. True: it played. False: it was tried and didn't. Each list has at most 100 names of
/// 1 to 64 characters.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceAbilities {
    /// The browser plays the file as it is. Here the container belongs to the name: `hevc10@mkv`.
    native: BTreeMap<String, bool>,
    /// The page puts the same video and sound in another container for the browser.
    remux: BTreeMap<String, bool>,
    /// The page decodes it by itself, with WebCodecs.
    webcodecs: BTreeMap<String, bool>,
    /// The screen shows HDR.
    hdr_screen: bool,
}

/// What this device can play, as it saved it.
#[utoipa::path(
    get,
    path = "/me/device/abilities",
    operation_id = "getDeviceAbilities",
    responses(
        (status = 200, description = "What it can play", body = DeviceAbilities),
        (status = 404, description = "This device has saved nothing yet", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn mine(by: SignedIn, State(app): State<App>) -> Result<Json<DeviceAbilities>, Failure> {
    let saved: Option<types::Json<DeviceAbilities>> =
        sqlx::query_scalar("SELECT abilities FROM sessions WHERE id = ? AND abilities IS NOT NULL")
            .bind(&by.session.id)
            .fetch_optional(&app.db)
            .await?;
    let saved = saved.ok_or_else(|| {
        Failure::from(ErrorCode::NotFound).message("This device hasn't saved what it can play yet.")
    })?;
    Ok(Json(saved.0))
}

/// Save what this device can play, in place of what it saved before. It belongs to this sign-in, whoever is
/// watching, and goes when the device is signed out.
#[utoipa::path(
    put,
    path = "/me/device/abilities",
    operation_id = "saveDeviceAbilities",
    request_body = DeviceAbilities,
    responses((status = 204, description = "Saved"), GuardErrors, InputErrors, CommonErrors)
)]
async fn save(
    by: SignedIn,
    State(app): State<App>,
    Input(new): Input<DeviceAbilities>,
) -> Result<StatusCode, Failure> {
    for list in [&new.native, &new.remux, &new.webcodecs] {
        let fits = |name: &String| (1..=LONGEST_NAME).contains(&name.chars().count());
        if list.len() > MOST || !list.keys().all(fits) {
            return Err(wrong_input(
                "Each list takes at most 100 names of 1 to 64 characters.",
            ));
        }
    }
    sqlx::query("UPDATE sessions SET abilities = ? WHERE id = ?")
        .bind(types::Json(new))
        .bind(&by.session.id)
        .execute(&app.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::testing::{PASSWORD, TestServer};

    #[tokio::test]
    async fn each_device_keeps_its_own_until_it_is_signed_out() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let phone = server.sign_in("sam", PASSWORD).await;
        let tv = server.sign_in("sam", PASSWORD).await;
        let read = async |token: &str| {
            let answer = server
                .ask(token, "GET /v1/me/device/abilities", Value::Null)
                .await;
            (answer.status, answer.body)
        };
        let save = async |new: &Value| {
            let answer = server
                .ask(&phone, "PUT /v1/me/device/abilities", new.clone())
                .await;
            answer.status
        };
        assert_eq!(read(&phone).await.0, 404);
        let mut can = json!({
            "native": {"h264@mp4": true, "hevc10@mkv": false},
            "remux": {"hevc10": true},
            "webcodecs": {},
            "hdr_screen": true,
        });
        assert_eq!(save(&can).await, 204);
        assert_eq!(read(&phone).await, (200, can.clone()));
        assert_eq!(read(&tv).await.0, 404);

        let many = |count: usize| -> Value {
            (0..count)
                .map(|n| (format!("codec{n}"), json!(true)))
                .collect()
        };
        for (names, status) in [
            (many(100), 204),
            (many(101), 422),
            (json!({"x".repeat(64): true}), 204),
            (json!({"x".repeat(65): true}), 422),
            (json!({"": true}), 422),
            (json!({"h264": "yes"}), 422),
        ] {
            can["webcodecs"] = names;
            assert_eq!(save(&can).await, status, "{}", can["webcodecs"]);
        }
        assert_eq!(
            server
                .ask(&phone, "POST /v1/sign-out", Value::Null)
                .await
                .status,
            204
        );
        let left: i64 = sqlx::query_scalar("SELECT count(abilities) FROM sessions")
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
