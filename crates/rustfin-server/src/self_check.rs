//! The self-check: everything an admin should know about, in one list, for `/v1` and for the log.

use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicI64, Ordering::SeqCst},
    time::Duration,
};

use axum::{Json, extract::State};
use ipnet::IpNet;
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::{sync::Mutex, time::sleep};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, Failure, GuardErrors},
    clock::{DAY, HOUR},
    db, ffmpeg, https, outside,
    sessions::Admin,
    settings::Settings,
    updates,
};

pub const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);
const OUTSIDE_COUNTS_FOR: i64 = 7 * DAY;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(list_warnings))
}

/// What is wrong. Times are milliseconds since 1970.
// Each variant has its own `rename_all`, because utoipa ignores `rename_all_fields`.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schema(as = WarningKind)]
pub enum Warning {
    /// The copy of the access record beside the backups misses changes. A restore on another machine
    /// would not know about them. The server tries again every minute.
    #[serde(rename_all = "snake_case")]
    CopyIsBehind {
        /// The first change it misses.
        since: i64,
    },
    /// This server's data is older than the copy of the access record beside the backups, as when a
    /// machine that was replaced is switched on again. The copy stays as it is. Restoring the newest
    /// backup fixes it.
    #[serde(rename_all = "snake_case")]
    CopyIsNewer {
        /// The last change in the copy.
        copy_at: i64,
        /// The last change on this server.
        server_at: i64,
    },
    /// The backups are on the same disk as the data, so both are lost when it breaks.
    BackupsOnSameDisk,
    /// The data is inside the container, so it is lost when the container is replaced.
    DataWillBeLost,
    /// The data is on a network share, where the database can break.
    DataOnNetworkShare,
    /// An admin's password didn't meet the rule for admins when it was set or last used to sign in, or
    /// it was never judged. There is one warning for each such admin who is switched on.
    #[serde(rename_all = "snake_case")]
    WeakAdminPassword {
        /// The admin's account.
        id: String,
        name: String,
    },
    /// Someone reached the server from outside without HTTPS. It goes away 7 days after the last time.
    #[serde(rename_all = "snake_case")]
    OutsideWithoutHttps {
        /// The last time, or up to an hour before it.
        last_at: i64,
    },
    /// A setting has a range that holds every address.
    #[serde(rename_all = "snake_case")]
    NetworkTooWide {
        /// `http.home_networks` or `http.trusted_proxies`.
        setting: &'static str,
    },
    /// A release after the version that runs here fixes a security problem.
    #[serde(rename_all = "snake_case")]
    SecurityUpdate {
        /// The newest version, which has the fix too.
        version: String,
        /// When the first release with a security fix came out that this server doesn't have.
        released_at: i64,
    },
    /// The server looks for updates, but got no answer it could use for at least 7 days.
    #[serde(rename_all = "snake_case")]
    UpdateCheckFailing {
        /// The first time it failed. It starts again after more than 25 hours without a look, as when the
        /// server was off.
        since: i64,
    },
    /// HTTPS is set up, and something keeps it from working.
    #[serde(rename_all = "snake_case")]
    HttpsNotWorking { problem: https::Problem },
    /// The certificate for HTTPS should have been renewed long ago: less than a fifth of its life is left,
    /// or 14 days, whichever is less.
    #[serde(rename_all = "snake_case")]
    CertificateEndsSoon { ends_at: i64 },
    /// The server's name is right at the DNS host, but this machine's own DNS doesn't give its address at
    /// home.
    NameNotFoundAtHome,
    /// Outside access is on, and people can't get in from outside.
    #[serde(rename_all = "snake_case")]
    OutsideAccessNotWorking { problem: outside::Problem },
    /// There is no FFmpeg that the server can use. The server looks for it only at its start.
    #[serde(rename_all = "snake_case")]
    FfmpegMissing { problem: ffmpeg::Problem },
    /// A folder of a library can't be reached, or everything in it was suddenly gone. There is one warning for
    /// each. It goes away when a look finds films in it again, or when an admin says that it really is empty.
    #[serde(rename_all = "snake_case")]
    FolderOffline {
        /// The library's ID.
        library_id: String,
        library: String,
        path: String,
        /// The look that found it.
        since: i64,
    },
}

impl Warning {
    /// It goes in the log too, so never anyone's name or address.
    pub fn message(&self) -> String {
        match self {
            Self::CopyIsBehind { .. } => "The copy of the access record beside the backups misses changes, so a restore on another machine would not know about them. Check that the backups folder is there, has room and can be written to: the server tries again every minute.",
            Self::CopyIsNewer { .. } => "This server's data is older than the copy of the access record beside the backups, as when a machine that was replaced is switched on again. Restore the newest backup, or take the copy away if you are sure that it is wrong.",
            Self::BackupsOnSameDisk => "The backups are on the same disk as the data, so both are lost when it breaks. Set folders.backups to a folder on another disk.",
            Self::DataWillBeLost => "The config folder is inside the container, so everything in it is lost when the container is replaced. Attach a folder or a volume from outside to it.",
            Self::DataOnNetworkShare => "The config folder is on a network share, where the database can break. Move it to a local disk.",
            Self::WeakAdminPassword { .. } => "An admin's password is too easy to guess, or the server has not judged it yet. That admin should sign in again, and choose a password of at least 15 characters if this warning stays.",
            Self::OutsideWithoutHttps { .. } => "Someone reached the server from outside your home network without HTTPS, so others on the way can read passwords. Let visitors from outside in through HTTPS only, and if a proxy does that already, it has to say so with the header X-Forwarded-Proto.",
            Self::NetworkTooWide { setting } => return format!(
                "The setting {setting} has a range that holds every address, so the server can't tell who is at home. List only your own there."
            ),
            Self::SecurityUpdate { version, .. } => return format!(
                "The version that runs here has a security problem that is fixed in Rustfin {version}. Update the server."
            ),
            Self::UpdateCheckFailing { .. } => "The server could not look for updates for at least 7 days, so it would not know about a security update. Check that it can reach api.github.com: the job \"look for updates\" says what went wrong. Or set updates.check to false.",
            Self::HttpsNotWorking { problem } => problem.message(),
            Self::CertificateEndsSoon { .. } => "The certificate for HTTPS ends soon or has ended, and then browsers refuse to open the server. The server renews its own long before that, so look at what the job \"renew the certificate\" says. A certificate of your own needs new files in the same place.",
            Self::OutsideAccessNotWorking { problem } => problem.message(),
            Self::FfmpegMissing { problem } => problem.message(),
            Self::FolderOffline { .. } => "A folder of a library can't be reached, or everything in it is suddenly gone, so its films can't be played. The server forgets nothing about them. Check that the folder's disk is there and that the server may read it. If the folder really is empty, say so in the list of libraries.",
            Self::NameNotFoundAtHome => "Devices at home may not find the server by its name, because this machine's own DNS doesn't give the server's address for it. Many routers block names that lead to an address at home. Look for \"DNS rebinding protection\" in the router's settings and allow the name there, or use another DNS server at home. With outside access it can also be the second name, the one with -home. Until then, open the server by its IP address.",
        }
        .to_owned()
    }

    /// Whoever finds these says so in the log right then: `record.rs` and `db.rs`.
    fn is_logged_already(&self) -> bool {
        matches!(
            self,
            Self::CopyIsBehind { .. } | Self::CopyIsNewer { .. } | Self::DataOnNetworkShare
        )
    }
}

pub struct SelfCheck {
    /// What stays as it is until the next start.
    since_start: Vec<Warning>,
    /// What the last look found. Locked for as long as one takes, or two would say the same.
    logged: Mutex<BTreeSet<String>>,
    outside_at: AtomicI64,
}

impl SelfCheck {
    pub fn new(settings: &Settings) -> Self {
        let (http, folders) = (&settings.http, &settings.folders);
        let mut since_start = Vec::new();
        // Once, because a share that is gone can hold up whoever looks at it. So a disk that is attached or
        // lost later needs a restart to be seen.
        let disk = |folder: &Path| fs::metadata(folder).map(|data| data.dev()).ok();
        if disk(&folders.config) == disk(&folders.backups()) {
            since_start.push(Warning::BackupsOnSameDisk);
        }
        since_start.extend(db::warning_about(&folders.config));
        for (setting, networks) in [
            ("http.home_networks", &http.home_networks),
            ("http.trusted_proxies", &http.trusted_proxies),
        ] {
            if networks.iter().any(|net: &IpNet| net.prefix_len() == 0) {
                since_start.push(Warning::NetworkTooWide { setting });
            }
        }
        Self {
            since_start,
            logged: Mutex::default(),
            outside_at: AtomicI64::new(i64::MIN),
        }
    }

    /// Someone came from outside without HTTPS. Whoever asks doesn't wait for this to be saved.
    pub fn outside_without_https(&self, db: &SqlitePool, now: i64) {
        let last = self.outside_at.load(SeqCst);
        // Also when it is in the future, after the clock was set back.
        let is_saved = last <= now && now.saturating_sub(last) < HOUR;
        let is_first = || self.outside_at.compare_exchange(last, now, SeqCst, SeqCst);
        if is_saved || is_first().is_err() {
            return;
        }
        let db = db.clone();
        tokio::spawn(async move {
            let saved = sqlx::query(
                "INSERT INTO self_check (only_row, outside_at) VALUES (1, ?)
                 ON CONFLICT DO UPDATE SET outside_at = excluded.outside_at",
            );
            if let Err(error) = saved.bind(now).execute(&db).await {
                tracing::error!(%error, "can't save that someone came without HTTPS");
            }
        });
    }

    /// Says in the log what is new since the last look. After a start that is everything.
    pub async fn look(&self, app: &App) {
        match self.news(app).await {
            Ok(news) => news.iter().for_each(|message| tracing::warn!("{message}")),
            Err(error) => tracing::error!(%error, "the self-check can't read the database"),
        }
    }

    async fn news(&self, app: &App) -> sqlx::Result<Vec<String>> {
        let mut logged = self.logged.lock().await;
        let found = warnings(app).await?;
        let found = found.iter().filter(|warning| !warning.is_logged_already());
        let found: BTreeSet<_> = found.map(Warning::message).collect();
        let news = found.difference(&logged).cloned().collect();
        *logged = found;
        Ok(news)
    }

    pub async fn watch(&self, app: &App, every: Duration) {
        loop {
            sleep(every).await;
            self.look(app).await;
        }
    }
}

async fn warnings(app: &App) -> sqlx::Result<Vec<Warning>> {
    let mut found = app.record.warnings(&app.db).await?;
    found.extend(app.self_check.since_start.iter().cloned());
    let weak: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, name FROM accounts
         WHERE role = 'admin' AND password_hash IS NOT NULL AND password_meets IS NOT 'admin'
             AND id NOT IN (SELECT account_id FROM account_off)
         ORDER BY name_key",
    )
    .fetch_all(&app.db)
    .await?;
    let weak = weak.into_iter();
    found.extend(weak.map(|(id, name)| Warning::WeakAdminPassword { id, name }));
    let last: Option<i64> = sqlx::query_scalar("SELECT outside_at FROM self_check")
        .fetch_optional(&app.db)
        .await?
        .flatten();
    let now = app.clock.now();
    if last.is_some_and(|at| at > now) {
        // The clock was ahead then. Left like this, the warning would stay until that time and 7 days more.
        app.self_check.outside_without_https(&app.db, now);
    }
    let last = last.map(|at| at.min(now));
    if let Some(last_at) = last.filter(|at| now - at < OUTSIDE_COUNTS_FOR) {
        found.push(Warning::OutsideWithoutHttps { last_at });
    }
    found.extend(updates::warnings(app).await?);
    found.extend(app.https.warnings(now));
    found.extend(app.outside.warning());
    let problem = app.ffmpeg.problem();
    found.extend(problem.map(|problem| Warning::FfmpegMissing { problem }));
    let offline: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT library_id, name, path, offline_since FROM library_folders JOIN libraries ON id = library_id
         WHERE confirmed AND offline_since IS NOT NULL ORDER BY name, path",
    )
    .fetch_all(&app.db)
    .await?;
    let offline = offline.into_iter();
    found.extend(offline.map(
        |(library_id, library, path, since)| Warning::FolderOffline {
            library_id,
            library,
            path,
            since,
        },
    ));
    Ok(found)
}

/// Something an admin should know about.
#[derive(Serialize, ToSchema)]
#[schema(as = Warning)]
struct Shown {
    #[serde(flatten)]
    warning: Warning,
    /// What is wrong and how to fix it, in English. For apps that don't know the kind.
    message: String,
}

/// What is wrong with the server right now. Empty: nothing it knows of. For admins.
#[utoipa::path(
    get,
    path = "/warnings",
    operation_id = "listWarnings",
    responses((status = 200, description = "The warnings", body = Vec<Shown>), GuardErrors, CommonErrors)
)]
async fn list_warnings(_by: Admin, State(app): State<App>) -> Result<Json<Vec<Shown>>, Failure> {
    let shown = |warning: Warning| Shown {
        message: warning.message(),
        warning,
    };
    let found = warnings(&app).await?;
    Ok(Json(found.into_iter().map(shown).collect()))
}

#[cfg(test)]
mod tests {
    use std::slice;

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        accounts::Role,
        db,
        settings::Http,
        testing::{ADMIN_PASSWORD, PASSWORD, TestServer, settings},
    };

    const OUTSIDE: [u8; 4] = [203, 0, 113, 5];

    #[test]
    fn settings_that_take_everyone_in_and_backups_beside_the_data_are_warnings() {
        let folder = tempfile::tempdir().unwrap();
        let found = |http: &Http| SelfCheck::new(&settings(folder.path(), http)).since_start;
        let nets = |list: &[&str]| list.iter().map(|net| net.parse().unwrap()).collect();
        std::fs::create_dir(folder.path().join("backups")).unwrap();
        let narrow = Http {
            trusted_proxies: nets(&["192.0.2.0/24", "2001:db8::/32"]),
            home_networks: nets(&["10.0.0.0/8", "128.0.0.0/1"]),
            ..Http::default()
        };
        assert_eq!(found(&narrow), [Warning::BackupsOnSameDisk]);
        for wide in ["0.0.0.0/0", "::/0"] {
            let wide = Http {
                trusted_proxies: nets(&["192.0.2.1/32", wide]),
                home_networks: nets(&[wide]),
                ..Http::default()
            };
            let too_wide = |setting| Warning::NetworkTooWide { setting };
            let expected = [
                Warning::BackupsOnSameDisk,
                too_wide("http.home_networks"),
                too_wide("http.trusted_proxies"),
            ];
            assert_eq!(found(&wide), expected);
        }

        // In memory, so on another disk than the rest.
        let elsewhere = tempfile::tempdir_in("/dev/shm").unwrap();
        let env = [
            ("HOME", folder.path()),
            ("RUSTFIN_FOLDERS__CONFIG", folder.path()),
            ("RUSTFIN_FOLDERS__BACKUPS", elsewhere.path()),
        ];
        let env = env.map(|(name, path)| (name.to_owned(), path.to_str().unwrap().to_owned()));
        let settings = Settings::load(None, env.into()).unwrap();
        assert_eq!(SelfCheck::new(&settings).since_start, []);
    }

    #[tokio::test]
    async fn an_admins_password_is_a_warning_until_it_meets_the_rule() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        server.add(&admin, "sam", "regular").await;
        let robin = server.add(&admin, "robin", "admin").await;
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);

        let judged = async |meets: Option<&str>| {
            sqlx::query("UPDATE accounts SET password_meets = ? WHERE name IN ('robin', 'sam')")
                .bind(meets)
                .execute(&server.app.db)
                .await
                .unwrap();
        };
        let expected = json!({"kind": "weak_admin_password", "id": robin, "name": "robin"});
        for meets in [None, Some("regular")] {
            judged(meets).await;
            assert_eq!(
                server.other_warnings(&admin).await,
                slice::from_ref(&expected)
            );
            // Judged again, and it is a good one.
            server.sign_in("robin", ADMIN_PASSWORD).await;
            assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        }

        // Who is switched off can't sign in, so can't do anything about it.
        judged(None).await;
        let off = format!("POST /v1/accounts/{robin}/switch-off");
        let on = off.replace("-off", "-on");
        assert_eq!(server.ask(&admin, &off, Value::Null).await.status, 200);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        assert_eq!(server.ask(&admin, &on, Value::Null).await.status, 200);
        assert_eq!(
            server.other_warnings(&admin).await,
            slice::from_ref(&expected)
        );

        // One that is weak stays a warning until there is another.
        let weak = PASSWORD.into();
        let weak = server.app.passwords.make(&weak, "robin", Role::Regular);
        sqlx::query("UPDATE accounts SET password_hash = ?, password_meets = NULL WHERE id = ?")
            .bind(weak.await.unwrap().hash)
            .bind(&robin)
            .execute(&server.app.db)
            .await
            .unwrap();
        let token = server.sign_in("robin", PASSWORD).await;
        assert_eq!(server.other_warnings(&admin).await, [expected]);
        let new = json!({"current": PASSWORD, "new": "nine red kites over the hill"});
        let answer = server.ask(&token, "POST /v1/me/password", new).await;
        assert_eq!(answer.status, 204);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);

        // Without a password there is none to judge, and nobody who could sign in again.
        judged(None).await;
        sqlx::query("UPDATE accounts SET password_hash = NULL, password_stamp = NULL WHERE id = ?")
            .bind(&robin)
            .execute(&server.app.db)
            .await
            .unwrap();
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }

    async fn saved(server: &TestServer) -> Option<i64> {
        let saved = sqlx::query_scalar("SELECT outside_at FROM self_check");
        saved.fetch_optional(&server.app.db).await.unwrap()
    }

    /// Until it is saved, which nobody waits for. A test that hangs here has failed.
    async fn saved_after(server: &TestServer, last: i64) -> i64 {
        loop {
            if let Some(at) = saved(server).await.filter(|at| *at > last) {
                return at;
            }
            sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn a_visit_from_outside_without_https_is_a_warning_for_7_days() {
        let mut server = TestServer::with(&Http {
            public_address: Some("https://tv.example.com".into()),
            ..Http::default()
        })
        .await;
        let admin = server.admin().await;
        let visit = async |server: &TestServer, from, what, headers: &[(&str, &str)]| {
            let sent = json!({"name": "alex", "password": "wrong"});
            let body = if what == "GET /v1/me" {
                Value::Null
            } else {
                sent
            };
            assert_eq!(server.ask_from(from, what, body, headers).await.status, 401);
        };
        // At home, over HTTPS, and through a proxy that isn't listed, so nobody knows from where.
        visit(&server, [192, 168, 77, 5], "GET /v1/me", &[]).await;
        visit(
            &server,
            OUTSIDE,
            "GET /v1/me",
            &[("host", "tv.example.com")],
        )
        .await;
        visit(
            &server,
            OUTSIDE,
            "GET /v1/me",
            &[("x-forwarded-for", "203.0.113.9")],
        )
        .await;
        assert_eq!(server.app.self_check.outside_at.load(SeqCst), i64::MIN);

        // What the web app asks first, also when nobody is signed in.
        visit(&server, OUTSIDE, "GET /v1/me", &[]).await;
        let first = saved_after(&server, 0).await;
        let expected = |at: i64| json!({"kind": "outside_without_https", "last_at": at});
        assert_eq!(server.other_warnings(&admin).await, [expected(first)]);

        // Not again within the hour.
        visit(&server, OUTSIDE, "GET /v1/me", &[]).await;
        assert_eq!(server.app.self_check.outside_at.load(SeqCst), first);
        server.app.clock.move_on(Duration::from_secs(60 * 60));
        visit(&server, OUTSIDE, "POST /v1/tokens", &[]).await;
        let second = saved_after(&server, first).await;
        assert!(second - first >= HOUR);

        server.start_again().await;
        // The start gave it the real time, and this visit was an hour later.
        server.app.clock.move_on(Duration::from_secs(60 * 60));
        assert_eq!(server.other_warnings(&admin).await, [expected(second)]);
        let left = second + 7 * DAY - server.app.clock.now();
        server
            .app
            .clock
            .move_on(Duration::from_millis((left - HOUR) as u64));
        assert_eq!(server.other_warnings(&admin).await, [expected(second)]);
        server.app.clock.move_on(Duration::from_secs(60 * 60));
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }

    #[tokio::test]
    async fn a_visit_while_the_clock_was_ahead_is_no_warning_for_longer() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let days = |days: u64| Duration::from_secs(days * 24 * 60 * 60);
        server.app.clock.move_on(days(30));
        server
            .ask_from(OUTSIDE, "GET /v1/server", Value::Null, &[])
            .await;
        let ahead = saved_after(&server, 0).await;
        // With the right time again.
        server.start_again().await;
        let found = server.other_warnings(&admin).await;
        assert!(found[0]["last_at"].as_i64().unwrap() <= server.app.clock.now());
        while saved(&server).await == Some(ahead) {
            sleep(Duration::from_millis(5)).await;
        }
        server.app.clock.move_on(days(7));
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }

    #[tokio::test]
    async fn a_visitor_from_outside_never_waits_for_the_database() {
        let server = TestServer::new().await;
        // Nobody else can write until this ends.
        let change = db::change(&server.app.db).await.unwrap();
        let answer = server
            .ask_from(OUTSIDE, "GET /v1/server", Value::Null, &[])
            .await;
        assert_eq!(answer.body["your_place"], "outside");
        assert_eq!(saved(&server).await, None);
        drop(change);
        saved_after(&server, 0).await;
    }

    #[tokio::test]
    async fn the_log_has_each_warning_once_until_it_comes_back() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        for name in ["sam", "robin"] {
            server.add(&admin, name, "admin").await;
        }
        let news = async || server.app.self_check.news(&server.app).await.unwrap();
        let judged = async |meets: Option<&str>| {
            sqlx::query("UPDATE accounts SET password_meets = ?")
                .bind(meets)
                .execute(&server.app.db)
                .await
                .unwrap();
        };
        let problem = ffmpeg::Problem::NotFound;
        let always = [
            Warning::BackupsOnSameDisk,
            Warning::FfmpegMissing { problem },
        ];
        assert_eq!(news().await, always.map(|warning| warning.message()));
        for _ in 0..2 {
            judged(None).await;
            let news_now = news().await;
            // One line for all three, without their names.
            assert_eq!(news_now.len(), 1);
            assert!(news_now[0].starts_with("An admin's password"));
            assert_eq!(news().await, [""; 0]);
            judged(Some("admin")).await;
            assert_eq!(news().await, [""; 0]);
        }

        // The server looks by itself again and again, not just once. A test that hangs here has failed.
        let app = server.app.clone();
        let watch = async move { app.self_check.watch(&app, Duration::from_millis(5)).await };
        let watch = tokio::spawn(watch);
        for count in [3, 2, 3] {
            judged((count == 2).then_some("admin")).await;
            while server.app.self_check.logged.lock().await.len() != count {
                sleep(Duration::from_millis(5)).await;
            }
        }
        watch.abort();
    }
}
