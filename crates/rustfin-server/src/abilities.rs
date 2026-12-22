//! What a signed-in device can play, as it found out by playing a short clip of each kind.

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

const MOST: usize = 200;
const LONGEST_NAME: usize = 64;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(mine, save))
}

/// What a device found out by playing a short clip of each kind, and not what its browser says it can.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceAbilities {
    /// At most 200. What isn't in it wasn't tried.
    #[schema(max_items = 200)]
    tried: Vec<TriedClip>,
    /// The screen shows HDR.
    hdr_screen: bool,
}

/// One clip, and whether it really played. Leave out what it didn't have. Every name is written as FFmpeg
/// does, in 1 to 64 characters.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct TriedClip {
    way: PlayWay,
    played: bool,
    /// Such as `matroska` or `mp4`: that of the file, before the page changed anything.
    container: Option<String>,
    video: Option<ClipVideo>,
    audio: Option<ClipAudio>,
    /// The format, such as `ass` or `subrip`.
    subtitles: Option<String>,
}

/// How a web page can play a file.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum PlayWay {
    /// The browser plays the file as it is.
    Native,
    /// The page puts the same video and sound in another container for the browser.
    Remux,
    /// The page decodes it by itself, with WebCodecs.
    Webcodecs,
}

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ClipVideo {
    /// Such as `hevc`.
    codec: String,
    /// Such as `Main 10`.
    profile: Option<String>,
    width: u32,
    height: u32,
    bit_depth: u8,
    /// Which kind, such as `hdr10`. None: it is SDR.
    hdr: Option<String>,
}

#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ClipAudio {
    /// Such as `eac3`.
    codec: String,
    channels: u8,
}

impl TriedClip {
    fn names(&self) -> impl Iterator<Item = &String> {
        let video = self.video.iter();
        let video = video.flat_map(|video| {
            let more = video.profile.iter().chain(&video.hdr);
            std::iter::once(&video.codec).chain(more)
        });
        let audio = self.audio.iter().map(|audio| &audio.codec);
        let others = self.container.iter().chain(&self.subtitles);
        others.chain(video).chain(audio)
    }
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
    let fits = |name: &String| (1..=LONGEST_NAME).contains(&name.chars().count());
    if new.tried.len() > MOST || !new.tried.iter().flat_map(TriedClip::names).all(fits) {
        return Err(wrong_input(
            "Send at most 200 clips, with names of 1 to 64 characters.",
        ));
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
        let clip = json!({
            "way": "native",
            "played": false,
            "container": "matroska",
            "video": {
                "codec": "hevc", "profile": "Main 10", "width": 3840, "height": 2160,
                "bit_depth": 10, "hdr": "hdr10",
            },
            "audio": {"codec": "eac3", "channels": 6},
            "subtitles": "ass",
        });
        let mut can = json!({"tried": [clip], "hdr_screen": true});
        assert_eq!(save(&can).await, 204);
        assert_eq!(read(&phone).await, (200, can.clone()));
        assert_eq!(read(&tv).await.0, 404);

        can["tried"] = json!(vec![&clip; 200]);
        assert_eq!(save(&can).await, 204);
        can["tried"] = json!(vec![&clip; 201]);
        assert_eq!(save(&can).await, 422);
        for name in [
            "/container",
            "/video/codec",
            "/video/profile",
            "/video/hdr",
            "/audio/codec",
            "/subtitles",
        ] {
            for (length, status) in [(0, 422), (1, 204), (64, 204), (65, 422)] {
                let mut clip = clip.clone();
                *clip.pointer_mut(name).unwrap() = json!("x".repeat(length));
                can["tried"] = json!([clip]);
                assert_eq!(save(&can).await, status, "{name}: {length}");
            }
        }
        // Only sound, as for music.
        can["tried"] =
            json!([{"way": "remux", "played": true, "audio": {"codec": "flac", "channels": 2}}]);
        assert_eq!(save(&can).await, 204);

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
