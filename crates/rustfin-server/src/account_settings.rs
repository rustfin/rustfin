//! What a person keeps for themselves: small values under a name, for apps to use.

use std::collections::BTreeMap;

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{SqliteConnection, types};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    db,
    sessions::{OrKey, SignedIn},
};

const LONGEST_NAME: usize = 64;
const LONGEST_VALUE: usize = 4 * 1024;
const MOST: i64 = 100;

/// Any JSON value under each name.
#[derive(Deserialize, Serialize, ToSchema)]
struct AccountSettings(BTreeMap<String, Value>);

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(mine, change))
}

async fn read(db: &mut SqliteConnection, account: &str) -> Result<Json<AccountSettings>, Failure> {
    let values: Vec<(String, types::Json<Value>)> =
        sqlx::query_as("SELECT name, value FROM account_settings WHERE account_id = ?")
            .bind(account)
            .fetch_all(db)
            .await?;
    let values = values.into_iter().map(|(name, value)| (name, value.0));
    Ok(Json(AccountSettings(values.collect())))
}

/// Your own settings: values that apps keep for you.
#[utoipa::path(
    get,
    path = "/me/settings",
    operation_id = "getMySettings",
    responses((status = 200, description = "Each value under its name", body = AccountSettings), GuardErrors, CommonErrors)
)]
async fn mine(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
) -> Result<Json<AccountSettings>, Failure> {
    read(&mut *app.db.acquire().await?, &by.account.id).await
}

/// Change your own settings. Those left out stay as they are, and `null` takes one away.
///
/// At most 100, each at most 4 KiB as JSON. A name has 1 to 64 of the characters `a-z 0-9 . _ -`.
#[utoipa::path(
    patch,
    path = "/me/settings",
    operation_id = "changeMySettings",
    request_body = AccountSettings,
    responses(
        (status = 200, description = "All of them, as they are now", body = AccountSettings),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn change(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
    Input(new): Input<AccountSettings>,
) -> Result<Json<AccountSettings>, Failure> {
    let refuse = |message| Err(Failure::from(ErrorCode::UnprocessableEntity).message(message));
    // Not through `accounts::Change`: this is no activity, and nobody else's business.
    let mut db = db::change(&app.db).await?;
    for (name, value) in &new.0 {
        let allowed = |c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '-');
        if name.is_empty() || name.len() > LONGEST_NAME || !name.chars().all(allowed) {
            return refuse("A name has 1 to 64 of these: small letters, digits, dot, _ and -.");
        }
        let query = if value.is_null() {
            sqlx::query("DELETE FROM account_settings WHERE account_id = ? AND name = ?")
                .bind(&by.account.id)
                .bind(name)
        } else {
            let value = value.to_string();
            if value.len() > LONGEST_VALUE {
                return refuse("A value can be at most 4 KiB.");
            }
            sqlx::query(
                "INSERT INTO account_settings (account_id, name, value) VALUES (?, ?, ?)
                 ON CONFLICT DO UPDATE SET value = excluded.value",
            )
            .bind(&by.account.id)
            .bind(name)
            .bind(value)
        };
        query.execute(&mut *db).await?;
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM account_settings WHERE account_id = ?")
            .bind(&by.account.id)
            .fetch_one(&mut *db)
            .await?;
    if count > MOST {
        return refuse("You can have at most 100 settings. Take one away first.");
    }
    let now = read(&mut db, &by.account.id).await?;
    db.commit().await?;
    Ok(now)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::{PASSWORD, TestServer};

    #[tokio::test]
    async fn people_keep_their_own_values_within_limits() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let sam = server.sign_in("sam", PASSWORD).await;
        let change = async |new: Value| {
            let answer = server.ask(&sam, "PATCH /v1/me/settings", new).await;
            (answer.status, answer.body)
        };
        let first = json!({"subtitles.size": 1.5, "home": {"rows": ["new"]}});
        assert_eq!(change(first.clone()).await, (200, first));
        let after = json!({"home": 1});
        let next = json!({"home": 1, "subtitles.size": null, "never.there": null});
        assert_eq!(change(next).await, (200, after.clone()));

        let many =
            |count: usize| -> Value { (0..count).map(|n| (format!("n{n}"), json!(n))).collect() };
        for wrong in [
            json!({"": 1}),
            json!({"Home": 1}),
            json!({"a b": 1}),
            json!({"x".repeat(65): 1}),
            json!({"ok": 1, "long": "x".repeat(LONGEST_VALUE)}),
            json!([1]),
            many(100),
        ] {
            assert_eq!(change(wrong.clone()).await.0, 422, "{wrong}");
        }
        // Nothing of a refused change is kept, and nobody sees another's.
        for (token, expected) in [(&sam, after), (&admin, json!({}))] {
            let answer = server.ask(token, "GET /v1/me/settings", Value::Null).await;
            assert_eq!(answer.body, expected);
        }
        assert_eq!(change(many(99)).await.0, 200);
    }
}
