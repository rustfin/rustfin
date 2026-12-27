//! The activity table: who did what, when and from where. Admins read it.

use std::net::IpAddr;

use axum::{
    Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, Failure, GuardErrors, QueryErrors},
    sessions::Admin,
};

/// How many lines one answer has at most.
const PAGE: usize = 100;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list))
}

/// A kind of activity.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = ActivityKind)]
pub enum What {
    SetUp,
    SignIn,
    SignInRefused,
    SignOut,
    PasswordChanged,
    AccountAdded,
    AccountChanged,
    AccountSwitchedOff,
    AccountSwitchedOn,
    PasswordRequired,
    AccountRemoved,
    AdminRecovered,
    LibraryAdded,
    /// Its name or its folders, or an admin said that a folder is really empty.
    LibraryChanged,
    LibraryRemoved,
    ApiKeyAdded,
    ApiKeyRemoved,
    SettingChanged,
    ServerRestarted,
    /// The token for the domain's DNS, for HTTPS.
    DnsTokenSet,
    DnsTokenRemoved,
    TmdbKeySet,
    TmdbKeyRemoved,
    InviteAdded,
    InviteCancelled,
    InviteUsed,
    ResetLinkAdded,
    ResetLinkCancelled,
    ResetLinkUsed,
    PinSet,
    PinRemoved,
    BackupMade,
    BackupRemoved,
    /// This server's data came from a backup.
    BackupRestored,
    RestoredAccountAllowed,
    RestoredAccountsAllowed,
    /// About the title.
    PlaybackStarted,
    /// By an admin. About the person who was watching.
    PlaybackStopped,
}

/// An ID and a name. The name is kept because the account, library or title can be removed later. Empty
/// text is none: a setting has no ID, an invite no name.
pub type Named<'a> = (&'a str, &'a str);

pub struct Entry<'a> {
    pub at: i64,
    pub what: What,
    pub about: Named<'a>,
    pub by: Option<Named<'a>>,
    pub address: Option<IpAddr>,
}

impl Entry<'_> {
    pub async fn add(self, db: &mut SqliteConnection) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO activity (at, what, subject_id, subject_name, by_id, by_name, address)
             VALUES (?, ?, nullif(?, ''), nullif(?, ''), ?, ?, ?)",
        )
        .bind(self.at)
        .bind(self.what)
        .bind(self.about.0)
        .bind(self.about.1)
        .bind(self.by.map(|by| by.0))
        .bind(self.by.map(|by| by.1))
        .bind(self.address.map(|address| address.to_string()))
        .execute(db)
        .await?;
        Ok(())
    }
}

/// Something that happened.
#[derive(FromRow, Serialize, ToSchema)]
struct Activity {
    id: i64,
    /// Milliseconds since 1970.
    at: i64,
    what: What,
    /// The account, library, title or unused invite it is about. None for a setting, for the server
    /// itself, for the token for DNS or the TMDb key, and for a refused sign-in with a name nobody has.
    subject_id: Option<String>,
    /// What it was called then.
    subject_name: Option<String>,
    /// Who did it. None for a refused sign-in, for a reset link that was used, and for a command on
    /// the server's machine.
    by_id: Option<String>,
    by_name: Option<String>,
    address: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct ActivityPage {
    /// The newest first.
    activity: Vec<Activity>,
    /// Send it as `before` to get what is older. None: this was the last of it.
    next: Option<i64>,
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Wanted {
    /// The `next` of the page before.
    before: Option<i64>,
    /// Only what this account did, or what was done to it: an ID.
    account: Option<String>,
    /// Only this kind.
    what: Option<What>,
}

/// Who did what, the newest first. For admins.
#[utoipa::path(
    get,
    path = "/activity",
    operation_id = "listActivity",
    params(Wanted),
    responses(
        (status = 200, description = "Up to 100 lines", body = ActivityPage),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn list(
    _by: Admin,
    State(app): State<App>,
    Query(wanted): Query<Wanted>,
) -> Result<Json<ActivityPage>, Failure> {
    let mut activity: Vec<Activity> = sqlx::query_as(
        "SELECT id, at, what, subject_id, subject_name, by_id, by_name, address FROM activity
         WHERE (?1 IS NULL OR id < ?1) AND (?2 IS NULL OR subject_id = ?2 OR by_id = ?2)
             AND (?3 IS NULL OR what = ?3)
         ORDER BY id DESC LIMIT ?4",
    )
    .bind(wanted.before)
    .bind(wanted.account)
    .bind(wanted.what)
    // One more, to know if there is more.
    .bind(PAGE as i64 + 1)
    .fetch_all(&app.db)
    .await?;
    let is_last = activity.len() <= PAGE;
    activity.truncate(PAGE);
    let next = activity.last().filter(|_| !is_last).map(|last| last.id);
    Ok(Json(ActivityPage { activity, next }))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::testing::{PASSWORD, TestServer};

    #[tokio::test]
    async fn admins_read_it_newest_first_in_pages() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "regular").await;
        server.add_library(&admin, "Films").await;
        server.sign_in("sam", PASSWORD).await;
        let get = async |query: &str| {
            let what = format!("GET /v1/activity{query}");
            let answer = server.ask(&admin, &what, Value::Null).await;
            assert_eq!(answer.status, 200, "{query}: {}", answer.body);
            answer.body
        };
        let kinds = |page: &Value| -> Vec<String> {
            let lines = page["activity"].as_array().unwrap().iter();
            lines
                .map(|line| line["what"].as_str().unwrap().into())
                .collect()
        };
        let all = get("").await;
        let expected = [
            "sign_in",
            "library_added",
            "account_added",
            "sign_in",
            "admin_recovered",
        ];
        assert_eq!(
            (kinds(&all).as_slice(), &all["next"]),
            (&expected.map(String::from)[..], &Value::Null)
        );
        let line = &all["activity"][2];
        assert_eq!(
            json!([
                line["subject_id"],
                line["subject_name"],
                line["by_name"],
                line["address"]
            ]),
            json!([sam, "sam", "alex", "192.168.77.5"])
        );
        assert_eq!(
            kinds(&get(&format!("?account={sam}")).await),
            ["sign_in", "account_added"]
        );
        let both = format!("?account={sam}&what=sign_in");
        assert_eq!(kinds(&get(&both).await), ["sign_in"]);

        for _ in 0..200 {
            sqlx::query("INSERT INTO activity (at, what) VALUES (0, 'sign_out')")
                .execute(&server.app.db)
                .await
                .unwrap();
        }
        let (mut query, mut seen) = (String::new(), Vec::new());
        loop {
            let page = get(&query).await;
            let ids = page["activity"].as_array().unwrap().iter();
            seen.extend(ids.map(|line| line["id"].as_i64().unwrap()));
            let Some(next) = page["next"].as_i64() else {
                break;
            };
            query = format!("?before={next}");
        }
        assert_eq!(seen, (1..=205).rev().collect::<Vec<_>>());

        for wrong in ["?before=x", "?what=nothing", "?who=sam"] {
            let what = format!("GET /v1/activity{wrong}");
            let answer = server.ask(&admin, &what, Value::Null).await;
            assert_eq!(
                (answer.status, answer.body),
                (400, json!({"error": "bad_request"}))
            );
        }
    }

    #[tokio::test]
    async fn the_table_keeps_the_newest_hundred_thousand_lines() {
        let folder = tempfile::tempdir().unwrap();
        let db = crate::db::open(folder.path()).await.unwrap();
        for id in [1, 2, 100_001] {
            sqlx::query("INSERT INTO activity (id, at, what) VALUES (?, 0, 'sign_in')")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM activity ORDER BY id")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(left, [2, 100_001]);
    }
}
