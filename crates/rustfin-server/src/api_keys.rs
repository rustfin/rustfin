//! API keys: a person gives one to an app or script, which then acts as that person.

use axum::{Json, extract::State, http::StatusCode};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{Change, clean_name},
    activity::What,
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    db,
    sessions::{self, Confirmed, ConfirmedAdmin, SignedIn},
};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_mine, add))
        .routes(routes!(remove_mine))
        .routes(routes!(list_all))
        .routes(routes!(remove_any))
}

#[derive(FromRow, Serialize, ToSchema)]
struct ApiKey {
    id: String,
    name: String,
    /// Whose it is.
    account_id: String,
    account_name: String,
    /// Milliseconds since 1970.
    created_at: i64,
    /// Milliseconds since 1970, up to an hour behind. None: never used.
    last_used_at: Option<i64>,
}

/// `account`: only that one's.
async fn keys(app: &App, account: Option<&str>) -> Result<Json<Vec<ApiKey>>, Failure> {
    let keys = sqlx::query_as(
        "SELECT k.id, k.name, a.id AS account_id, a.name AS account_name, k.created_at,
             k.used_at AS last_used_at
         FROM api_keys k JOIN accounts a ON a.id = k.account_id
         WHERE ?1 IS NULL OR a.id = ?1 ORDER BY k.created_at DESC, k.id",
    )
    .bind(account);
    Ok(Json(keys.fetch_all(&app.db).await?))
}

/// `account`: only if it is that one's.
async fn remove(
    app: &App,
    by: &SignedIn,
    id: &str,
    account: Option<&str>,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(app, by).await?;
    let owner: Option<(String, String)> = sqlx::query_as(
        "SELECT a.id, a.name FROM api_keys k JOIN accounts a ON a.id = k.account_id
         WHERE k.id = ?1 AND (?2 IS NULL OR a.id = ?2)",
    )
    .bind(id)
    .bind(account)
    .fetch_optional(&mut **change)
    .await?;
    let Some((owner, name)) = owner else {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no such API key."));
    };
    sqlx::query("DELETE FROM api_keys WHERE id = ?")
        .bind(id)
        .execute(&mut **change)
        .await?;
    change.save(What::ApiKeyRemoved, (&owner, &name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Your API keys. After your own password.
#[utoipa::path(
    get,
    path = "/me/api-keys",
    operation_id = "listMyApiKeys",
    responses((status = 200, description = "The keys, the newest first", body = Vec<ApiKey>), GuardErrors, CommonErrors)
)]
async fn list_mine(by: Confirmed, State(app): State<App>) -> Result<Json<Vec<ApiKey>>, Failure> {
    keys(&app, Some(&by.account.id)).await
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewApiKey {
    /// What it is for.
    #[schema(min_length = 1, max_length = 64)]
    name: String,
}

#[derive(Serialize, ToSchema)]
struct AddedApiKey {
    /// Send it with every request, as `Authorization: Bearer <token>`. It is shown only now.
    token: String,
    #[serde(flatten)]
    key: ApiKey,
}

/// Make an API key. After your own password.
///
/// It acts as you, but only for: who you are, your libraries, your own settings, live updates and, for
/// an admin, listing and starting jobs. Everything else needs a sign-in.
#[utoipa::path(
    post,
    path = "/me/api-keys",
    operation_id = "addApiKey",
    request_body = NewApiKey,
    responses(
        (status = 201, description = "The new key", body = AddedApiKey),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add(
    by: Confirmed,
    State(app): State<App>,
    Input(new): Input<NewApiKey>,
) -> Result<(StatusCode, Json<AddedApiKey>), Failure> {
    let (token, token_hash) = sessions::new_token("rf_k_");
    let key = ApiKey {
        id: db::random_id(),
        name: clean_name(&new.name)?,
        account_id: by.account.id.clone(),
        account_name: by.account.name.clone(),
        created_at: app.clock.now(),
        last_used_at: None,
    };
    let mut change = Change::start(&app, &by).await?;
    sqlx::query(
        "INSERT INTO api_keys (id, account_id, name, token_hash, created_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&key.id)
    .bind(&key.account_id)
    .bind(&key.name)
    .bind(&token_hash[..])
    .bind(key.created_at)
    .execute(&mut **change)
    .await?;
    let owner = (&*key.account_id, &*key.account_name);
    change.save(What::ApiKeyAdded, owner).await?;
    #[expect(clippy::disallowed_methods, reason = "this is how its owner gets it")]
    let token = token.expose_secret().to_owned();
    Ok((StatusCode::CREATED, Json(AddedApiKey { token, key })))
}

/// Remove one of your API keys. After your own password.
#[utoipa::path(
    delete,
    path = "/me/api-keys/{id}",
    operation_id = "removeMyApiKey",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "Not one of your keys", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_mine(
    by: Confirmed,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    remove(&app, &by, &id, Some(&by.account.id)).await
}

/// Everyone's API keys. For admins, after their own password.
#[utoipa::path(
    get,
    path = "/api-keys",
    operation_id = "listApiKeys",
    responses((status = 200, description = "The keys, the newest first", body = Vec<ApiKey>), GuardErrors, CommonErrors)
)]
async fn list_all(
    _by: ConfirmedAdmin,
    State(app): State<App>,
) -> Result<Json<Vec<ApiKey>>, Failure> {
    keys(&app, None).await
}

/// Remove anyone's API key. For admins, after their own password.
#[utoipa::path(
    delete,
    path = "/api-keys/{id}",
    operation_id = "removeApiKey",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "No such key", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_any(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    remove(&app, &by, &id, None).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use crate::{
        clock::HOUR,
        testing::{PASSWORD, TestServer},
    };

    async fn get(server: &TestServer, token: &str, path: &str) -> (u16, Value) {
        let answer = server.ask(token, &format!("GET {path}"), Value::Null).await;
        (answer.status, answer.body)
    }

    #[tokio::test]
    async fn a_key_is_its_owner_as_they_are_at_that_moment() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let sam = server.add(&admin, "sam", "admin").await;
        let token = server.sign_in("sam", crate::testing::ADMIN_PASSWORD).await;
        let (key, _) = server.add_key(&token).await;
        let account = format!("/v1/accounts/{sam}");
        let change = async |what: String, body: Value| {
            let answer = server.ask(&admin, &what, body).await;
            assert_eq!(answer.status, 200, "{}", answer.body);
        };

        let (status, me) = get(&server, &key, "/v1/me").await;
        assert_eq!((status, &me["account"]["name"]), (200, &json!("sam")));
        assert_eq!(me["device_id"], Value::Null);
        assert_eq!(get(&server, &key, "/v1/jobs").await.0, 200);
        assert_eq!(get(&server, &key, "/v1/libraries").await.1[0]["id"], *films);

        change(format!("PATCH {account}"), json!({"role": "regular"})).await;
        assert_eq!(get(&server, &key, "/v1/jobs").await.0, 403);
        assert_eq!(get(&server, &key, "/v1/libraries").await, (200, json!([])));
        change(format!("POST {account}/switch-off"), Value::Null).await;
        assert_eq!(get(&server, &key, "/v1/me").await.0, 401);
        change(format!("POST {account}/switch-on"), Value::Null).await;
        assert_eq!(get(&server, &key, "/v1/me").await.0, 200);

        // No route takes a password away, but a restored database can hold this.
        sqlx::query("UPDATE accounts SET password_hash = NULL, password_stamp = NULL WHERE id = ?")
            .bind(&sam)
            .execute(&server.app.db)
            .await
            .unwrap();
        assert_eq!(get(&server, &key, "/v1/me").await.0, 401);
    }

    #[tokio::test]
    async fn people_have_their_own_keys_and_admins_see_and_remove_all() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let sam = server.sign_in("sam", PASSWORD).await;
        let (alexs_key, alexs_id) = server.add_key(&admin).await;
        let (key, id) = server.add_key(&sam).await;
        assert!(key.starts_with("rf_k_"));
        let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_keys WHERE id = ?")
            .bind(&id)
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(hash, Sha256::digest(&key).to_vec());

        let (_, mine) = get(&server, &sam, "/v1/me/api-keys").await;
        assert_eq!(mine.as_array().unwrap().len(), 1);
        assert_eq!(
            (&mine[0]["id"], &mine[0]["account_name"]),
            (&json!(id), &json!("sam"))
        );
        let (_, all) = get(&server, &admin, "/v1/api-keys").await;
        assert_eq!(all.as_array().unwrap().len(), 2);
        assert!(!all.to_string().contains("rf_k_"), "{all}");

        let remove = async |token: &str, path: String| {
            let what = format!("DELETE /v1/{path}");
            server.ask(token, &what, Value::Null).await.status
        };
        assert_eq!(remove(&sam, format!("me/api-keys/{alexs_id}")).await, 404);
        assert_eq!(get(&server, &alexs_key, "/v1/me").await.0, 200);
        assert_eq!(remove(&admin, format!("api-keys/{id}")).await, 204);
        assert_eq!(get(&server, &key, "/v1/me").await.0, 401);
        assert_eq!(remove(&admin, format!("me/api-keys/{alexs_id}")).await, 204);
        assert_eq!(get(&server, &alexs_key, "/v1/me").await.0, 401);

        let empty = json!({"name": " "});
        let answer = server.ask(&sam, "POST /v1/me/api-keys", empty).await;
        assert_eq!(answer.status, 422);
    }

    #[tokio::test]
    async fn when_a_key_was_last_used_is_written_at_most_once_an_hour() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let (key, _) = server.add_key(&admin).await;
        let used = async || -> Option<i64> {
            let used = sqlx::query_scalar("SELECT used_at FROM api_keys");
            used.fetch_one(&server.app.db).await.unwrap()
        };
        assert_eq!(used().await, None);
        let mut seen = Vec::new();
        for minutes in [0, 59, 1] {
            server.app.clock.move_on(Duration::from_secs(minutes * 60));
            get(&server, &key, "/v1/me").await;
            seen.push(used().await.unwrap());
        }
        assert_eq!(seen[0], seen[1]);
        assert!(seen[2] >= seen[0] + HOUR);
    }
}
