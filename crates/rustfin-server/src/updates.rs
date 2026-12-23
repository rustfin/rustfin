//! Looking for updates: once a day it reads this project's releases on GitHub. It never downloads one.

use std::{fmt, time::Duration};

use anyhow::{Result, anyhow, ensure};
use axum::{Json, extract::State};
use reqwest::{Client, StatusCode, header::ACCEPT, redirect::Policy};
use semver::Version;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use sqlx::{FromRow, SqlitePool};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, Failure, GuardErrors},
    clock::{DAY, HOUR, SECOND},
    self_check::Warning,
    sessions::{Admin, OrKey},
};

/// Fixed, and not a setting: whoever can change settings could make the server call any address.
const RELEASES: &str = "https://api.github.com/repos/rustfin/rustfin/releases?per_page=100";
/// As many as the address asks for, and the most that are saved.
const MOST_RELEASES: usize = 100;
const WHOLE_ANSWER: Duration = Duration::from_secs(30);
/// Room for 100 releases with 160 KB each.
const LARGEST_ANSWER: usize = 16 * 1024 * 1024;
const MOST_REDIRECTS: usize = 3;
const LONGEST_TAG: usize = 64;
const FAILING_COUNTS_AFTER: i64 = 7 * DAY;
/// While it fails, the job tries at least once a day. A longer silence means that the server was off or its
/// clock was wrong, and then a failure starts counting again.
const LONGEST_BETWEEN_TRIES: i64 = DAY + HOUR;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(show))
}

/// What is kept of a release. Nothing anyone wrote about it, because that could be anything.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Release {
    version: Version,
    released_at: i64,
    is_prerelease: bool,
    is_security: bool,
}

/// What GitHub says about one.
#[derive(Deserialize)]
struct Described {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: String,
    body: Option<String>,
}

/// Takes the first items of a list, whatever they are, and skips the rest. As pieces of the answer's own
/// text, because reading them into values can take 40 times the room.
struct FirstItems;

impl<'de> Visitor<'de> for FirstItems {
    type Value = Vec<&'de RawValue>;

    fn expecting(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
        let mut first = Vec::new();
        while let Some(item) = list.next_element()? {
            if first.len() < MOST_RELEASES {
                first.push(item);
            }
        }
        Ok(first)
    }
}

impl Described {
    /// None: it doesn't count.
    fn read(self) -> Option<Release> {
        let version = self.tag_name.strip_prefix('v')?;
        if self.draft || version.len() > LONGEST_TAG {
            return None;
        }
        let version = Version::parse(version).ok()?;
        let released_at = OffsetDateTime::parse(&self.published_at, &Rfc3339).ok()?;
        let notes = self.body.unwrap_or_default();
        Some(Release {
            is_prerelease: self.prerelease || !version.pre.is_empty(),
            is_security: notes
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case("security: yes")),
            released_at: released_at.unix_timestamp() * SECOND,
            version,
        })
    }
}

/// Reads the releases. Its errors never repeat what came back.
async fn ask(address: &str) -> Result<Vec<Release>> {
    let only_https = Policy::custom(|next| {
        if next.url().scheme() == "https" {
            Policy::limited(MOST_REDIRECTS).redirect(next)
        } else {
            next.error("it leads to an address without https")
        }
    });
    // Made each time: this fails on a machine without a list of certificates, and one may be there by the
    // next try.
    let client = Client::builder()
        .user_agent("Rustfin")
        .referer(false)
        .redirect(only_https)
        .timeout(WHOLE_ANSWER)
        .build()?;
    let request = client
        .get(address)
        .header(ACCEPT, "application/vnd.github+json")
        .header("x-github-api-version", "2026-03-10");
    let mut answer = request.send().await.map_err(reqwest::Error::without_url)?;
    let status = answer.status();
    ensure!(status == StatusCode::OK, "GitHub answered {status}");
    let mut text = Vec::new();
    while let Some(piece) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(
            text.len() + piece.len() <= LARGEST_ANSWER,
            "GitHub's answer is too long"
        );
        text.extend_from_slice(&piece);
    }
    let wrong = || anyhow!("GitHub's answer is not a list of releases");
    let mut json = serde_json::Deserializer::from_slice(&text);
    let list = json.deserialize_seq(FirstItems).map_err(|_| wrong())?;
    json.end().map_err(|_| wrong())?;
    let releases: Vec<Described> = list
        .iter()
        .filter_map(|item| serde_json::from_str(item.get()).ok())
        .collect();
    // Or a new form of the answer would look like "no updates" for ever.
    ensure!(list.is_empty() || !releases.is_empty(), wrong());
    Ok(releases.into_iter().filter_map(Described::read).collect())
}

/// Looks for updates and saves what it found, or that it failed.
pub async fn look(app: &App) -> Result<()> {
    look_at(app, RELEASES).await
}

async fn look_at(app: &App, address: &str) -> Result<()> {
    let found = ask(address).await;
    let now = app.clock.now();
    let save = match &found {
        Ok(releases) => sqlx::query(
            "INSERT INTO self_check (only_row, checked_at, releases) VALUES (1, ?, ?)
             ON CONFLICT DO UPDATE SET checked_at = excluded.checked_at, releases = excluded.releases,
                 failing_since = NULL, failed_at = NULL",
        )
        .bind(now)
        .bind(serde_json::to_string(releases)?),
        Err(_) => sqlx::query(
            "INSERT INTO self_check (only_row, failing_since, failed_at) VALUES (1, ?1, ?1)
             ON CONFLICT DO UPDATE SET failed_at = ?1, failing_since =
                 CASE WHEN ?1 - failed_at BETWEEN 0 AND ?2 THEN failing_since ELSE ?1 END",
        )
        .bind(now)
        .bind(LONGEST_BETWEEN_TRIES),
    };
    save.execute(&app.db).await?;
    found.map(drop)
}

/// What the looks so far found. It is compared with the running version only when it is read, so it is
/// right at the first start after an update.
#[derive(Default, FromRow)]
struct Known {
    #[sqlx(json)]
    releases: Vec<Release>,
    checked_at: Option<i64>,
    failing_since: Option<i64>,
    failed_at: Option<i64>,
}

impl Known {
    async fn read(db: &SqlitePool) -> sqlx::Result<Self> {
        let known =
            sqlx::query_as("SELECT releases, checked_at, failing_since, failed_at FROM self_check");
        Ok(known.fetch_optional(db).await?.unwrap_or_default())
    }

    /// The newest release, if it isn't older than `ours`. A prerelease only counts for another one.
    fn newest(&self, ours: &Version) -> Option<&Release> {
        self.releases
            .iter()
            .filter(|release| !release.is_prerelease || !ours.pre.is_empty())
            .filter(|release| release.version.cmp_precedence(ours).is_ge())
            .max_by(|a, b| a.version.cmp_precedence(&b.version))
    }

    /// When the first security release after `ours` came out, up to the newest. A prerelease counts here
    /// also for a server that would never get one: the release that followed it has the same fix.
    fn security_since(&self, ours: &Version) -> Option<i64> {
        let newest = &self.newest(ours)?.version;
        self.releases
            .iter()
            .filter(|release| {
                release.is_security
                    && release.version.cmp_precedence(ours).is_gt()
                    && release.version.cmp_precedence(newest).is_le()
            })
            .map(|release| release.released_at)
            .min()
    }

    fn warnings(&self, ours: &Version, now: i64) -> Vec<Warning> {
        let mut found = Vec::new();
        if let (Some(newest), Some(released_at)) = (self.newest(ours), self.security_since(ours)) {
            found.push(Warning::SecurityUpdate {
                version: newest.version.to_string(),
                released_at,
            });
        }
        // After a longer silence it has to try again first.
        let is_trying = |at| now - at <= LONGEST_BETWEEN_TRIES;
        let since = self
            .failing_since
            .filter(|_| self.failed_at.is_some_and(is_trying));
        if let Some(since) = since.filter(|since| now - since >= FAILING_COUNTS_AFTER) {
            found.push(Warning::UpdateCheckFailing { since });
        }
        found
    }
}

fn our_version() -> Version {
    let version = Version::parse(env!("CARGO_PKG_VERSION"));
    version.expect("cargo only takes a semantic version")
}

/// Nothing while the check is off.
pub async fn warnings(app: &App) -> sqlx::Result<Vec<Warning>> {
    if !app.looks_for_updates {
        return Ok(Vec::new());
    }
    let known = Known::read(&app.db).await?;
    Ok(known.warnings(&our_version(), app.clock.now()))
}

/// What the server knows about newer versions of itself. Times are milliseconds since 1970.
#[derive(Serialize, ToSchema)]
struct Updates {
    /// The version that runs here.
    version: &'static str,
    /// The server looks for updates. False: the setting `updates.check` is off, and all below is none.
    is_on: bool,
    /// The newest release. None: the server knows of none that is at least as new as the version here.
    newest: Option<NewestRelease>,
    /// When GitHub last gave an answer that could be used.
    checked_at: Option<i64>,
    /// The first time it failed after that. It starts again after more than 25 hours without a look, as
    /// when the server was off. None: it works, or it didn't look yet.
    failing_since: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct NewestRelease {
    version: String,
    released_at: i64,
    /// It fixes a security problem that the version here has, itself or in a release in between.
    is_security_update: bool,
}

/// Whether there is a newer version. For admins, and their API keys.
///
/// The server looks once a day. To look now, start the job `look for updates`. It never installs anything.
#[utoipa::path(
    get,
    path = "/updates",
    operation_id = "getUpdates",
    responses((status = 200, description = "What the server knows", body = Updates), GuardErrors, CommonErrors)
)]
async fn show(_by: OrKey<Admin>, State(app): State<App>) -> Result<Json<Updates>, Failure> {
    let is_on = app.looks_for_updates;
    let known = if is_on {
        Known::read(&app.db).await?
    } else {
        Known::default()
    };
    let ours = our_version();
    Ok(Json(Updates {
        version: env!("CARGO_PKG_VERSION"),
        is_on,
        newest: known.newest(&ours).map(|newest| NewestRelease {
            version: newest.version.to_string(),
            released_at: newest.released_at,
            is_security_update: known.security_since(&ours).is_some(),
        }),
        checked_at: known.checked_at,
        failing_since: known.failing_since,
    }))
}

#[cfg(test)]
mod tests {
    use std::slice;

    use serde_json::{Value, json};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::mpsc::{UnboundedReceiver, unbounded_channel},
        time::{pause, sleep, timeout},
    };

    use super::*;
    use crate::testing::TestServer;

    const RELEASED: &str = "2026-12-01T10:00:00Z";
    const RELEASED_AT: i64 = 1_796_119_200_000;

    async fn no_more(_: TcpStream) {}

    /// Twice what is taken, and then silence: without the limit this fails, and doesn't fill the memory.
    async fn endless(mut stream: TcpStream) {
        let piece = format!("10000\r\n{}\r\n", " ".repeat(0x10000));
        for _ in 0..2 * LARGEST_ANSWER / 0x10000 {
            if stream.write_all(piece.as_bytes()).await.is_err() {
                return;
            }
        }
        std::future::pending().await
    }

    async fn trickle(mut stream: TcpStream) {
        while stream.write_all(b" ").await.is_ok() {
            sleep(Duration::from_secs(5)).await;
        }
    }

    /// Stands in for GitHub: gives everyone `answer`, then does `rest`. Returns its address, and the head of
    /// each request it got.
    async fn stand_in<F: Future<Output = ()> + Send + 'static>(
        answer: impl Into<String>,
        rest: fn(TcpStream) -> F,
    ) -> (String, UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/releases", listener.local_addr().unwrap());
        let (heard, requests) = unbounded_channel();
        let answer = answer.into();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(stream.read_u8().await.unwrap());
                }
                stream.write_all(answer.as_bytes()).await.unwrap();
                let _ = heard.send(String::from_utf8(head).unwrap());
                rest(stream).await;
            }
        });
        (address, requests)
    }

    fn with_status(status: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nconnection: close\r\n\r\n{body}")
    }

    async fn gives(body: &Value) -> String {
        let answer = with_status("200 OK", &body.to_string());
        stand_in(answer, no_more).await.0
    }

    fn release(tag: &str, notes: &str) -> Value {
        json!({"tag_name": tag, "draft": false, "prerelease": false, "published_at": RELEASED,
            "body": notes, "name": "MARKED", "html_url": "https://MARKED.example"})
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// The versions that are kept of a list, with whether each is a security release.
    async fn kept(list: Value) -> Vec<(String, bool)> {
        let releases = ask(&gives(&list).await).await.unwrap();
        let pair = |release: Release| (release.version.to_string(), release.is_security);
        releases.into_iter().map(pair).collect()
    }

    #[tokio::test]
    async fn the_request_says_nothing_about_this_server() {
        let (address, mut requests) = stand_in(with_status("200 OK", "[]"), no_more).await;
        assert_eq!(ask(&address).await.unwrap(), []);
        let request = requests.recv().await.unwrap().to_lowercase();
        let mut lines: Vec<_> = request.trim_end().split("\r\n").collect();
        lines.sort_unstable();
        let host = address.strip_prefix("http://").unwrap();
        let host = format!("host: {}", host.strip_suffix("/releases").unwrap());
        let expected = [
            "accept: application/vnd.github+json",
            "get /releases http/1.1",
            &host,
            "user-agent: rustfin",
            "x-github-api-version: 2026-03-10",
        ];
        assert_eq!(lines, expected);
    }

    #[tokio::test]
    async fn only_releases_with_a_version_count_and_the_rest_is_skipped() {
        let mut draft = release("v2.0.0", "");
        draft["draft"] = json!(true);
        let mut no_date = release("v2.0.1", "");
        no_date["published_at"] = Value::Null;
        let mut odd_date = release("v2.0.2", "");
        odd_date["published_at"] = json!("yesterday");
        let mut no_notes = release("v1.2.0", "");
        no_notes["body"] = Value::Null;
        let long = format!("v3.0.0-{}", "a".repeat(LONGEST_TAG));
        let list = json!([
            draft, no_date, odd_date, 5, null, {"tag_name": "v9.9.9"}, [],
            release("2.0.0", ""), release("v2", ""), release("V2.0.0", ""), release("vv2.0.0", ""),
            release("v2.0.0 ", ""), release("v02.0.0", ""), release("v2.0.0/../x", ""),
            release("v99999999999999999999.0.0", ""), release("", ""), release(&long, ""),
            no_notes, release("v1.0.0", ""), release("v1.3.0-beta.1", ""), release("v1.1.0+build", ""),
        ]);
        let versions: Vec<_> = kept(list).await.into_iter().map(|(name, _)| name).collect();
        assert_eq!(versions, ["1.2.0", "1.0.0", "1.3.0-beta.1", "1.1.0+build"]);
    }

    #[tokio::test]
    async fn an_answer_full_of_items_takes_no_more_room_than_its_text() {
        // The items after the first 100 aren't kept.
        let many = json!(vec![release("v1.0.0", ""); 2 * MOST_RELEASES]);
        assert_eq!(kept(many).await.len(), MOST_RELEASES);
        let mut late = vec![json!(0); MOST_RELEASES];
        late.push(release("v1.0.0", ""));
        ask(&gives(&json!(late)).await).await.unwrap_err();
        // And what isn't needed is never read into values: serde stops at 128 levels when it does that.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let body = json!([release("v1.0.0", "")]).to_string();
        let body = body.replace("\"MARKED\"", &deep);
        assert!(body.contains(&deep));
        let (address, _) = stand_in(with_status("200 OK", &body), no_more).await;
        assert_eq!(ask(&address).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_line_of_its_own_makes_it_a_security_release() {
        for (notes, expected) in [
            ("Security: yes", true),
            ("Fixes.\r\n\r\nSecurity: yes\r\nThanks!\r\n", true),
            ("Fixes.\n  SECURITY: YES \t\n", true),
            ("", false),
            ("Security: no", false),
            ("Add the line Security: yes to the notes", false),
            ("Security: yes, a little", false),
            ("- Security: yes", false),
            ("Security:\nyes", false),
        ] {
            let found = kept(json!([release("v1.0.0", notes)])).await;
            assert_eq!(found, [("1.0.0".to_owned(), expected)], "{notes:?}");
        }
    }

    #[tokio::test]
    async fn a_bad_answer_is_a_failure_that_repeats_nothing_and_loses_nothing() {
        let server = TestServer::new().await;
        let app = &server.app;
        let good = gives(&json!([release("v1.0.0", "")])).await;
        look_at(app, &good).await.unwrap();
        let long = "x".repeat(LARGEST_ANSWER);
        let leads_to = |place: &str| format!("302 Found\r\nlocation: {place}");
        for (status, body, expected) in [
            ("200 OK", "", "not a list"),
            ("200 OK", "[{\"tag_name\": \"MARKED", "not a list"),
            ("200 OK", "<h1>MARKED</h1>", "not a list"),
            ("200 OK", "{\"MARKED\": 1}", "not a list"),
            ("200 OK", "\"MARKED\"", "not a list"),
            ("200 OK", "[] MARKED", "not a list"),
            ("200 OK", "[{\"MARKED\": 1}]", "not a list"),
            ("200 OK", &*long, "not a list"),
            ("403 Forbidden", "MARKED", "403"),
            ("429 Too Many Requests", "MARKED", "429"),
            ("500 Internal Server Error", "[]", "500"),
            ("204 No Content", "", "204"),
            ("302 Found", "[]", "302"),
            // The stand-in itself, so it would get an answer if this was followed.
            (&*leads_to(&good), "MARKED", "without https"),
            (&*leads_to("http://MARKED.example/"), "", "without https"),
            (&*leads_to("file:///MARKED"), "", ""),
        ] {
            let (address, _) = stand_in(with_status(status, body), no_more).await;
            let error = format!("{:#}", look_at(app, &address).await.unwrap_err());
            assert!(error.contains(expected), "{status}: {error}");
            assert!(
                !error.contains("MARKED") && !error.contains("http://"),
                "{error}"
            );
            let known = Known::read(&app.db).await.unwrap();
            assert_eq!(known.releases[0].version, version("1.0.0"));
            assert!(known.failing_since.is_some());
        }
        // Nobody is there.
        let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", nobody.local_addr().unwrap());
        drop(nobody);
        look_at(app, &address).await.unwrap_err();
        look_at(app, &good).await.unwrap();
        assert_eq!(Known::read(&app.db).await.unwrap().failing_since, None);
    }

    #[tokio::test]
    async fn an_answer_without_an_end_is_cut_off_at_the_limit() {
        // It says it is short.
        let answer = "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";
        let (address, _) = stand_in(answer, endless).await;
        let error = ask(&address).await.unwrap_err().to_string();
        assert!(error.contains("too long"), "{error}");
    }

    #[tokio::test]
    async fn an_answer_that_trickles_in_is_given_up_after_30_seconds() {
        let (address, mut requests) = stand_in(with_status("200 OK", "["), trickle).await;
        let asked = tokio::spawn(async move { ask(&address).await });
        requests.recv().await.unwrap();
        // From here the clock jumps ahead whenever nothing else is left to do.
        pause();
        let given_up = timeout(2 * WHOLE_ANSWER, asked).await;
        given_up.expect("it still waits").unwrap().unwrap_err();
    }

    #[tokio::test]
    async fn a_security_release_counts_until_we_have_it_or_it_is_gone() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        // As many as fit in an answer, the newest first. The one with the fix is not the newest.
        let list: Vec<_> = (1..=100)
            .rev()
            .map(|n| {
                let mut release = release(&format!("v0.{n}.0"), "Fixes.");
                if n == 40 || n == 60 {
                    release["body"] = json!("Fixes.\r\nSecurity: yes\r\n");
                }
                if n == 60 {
                    release["published_at"] = json!("2026-12-02T10:00:00Z");
                }
                release
            })
            .collect();
        look_at(&server.app, &gives(&json!(list)).await)
            .await
            .unwrap();
        let expected =
            json!({"kind": "security_update", "version": "0.100.0", "released_at": RELEASED_AT});
        assert_eq!(
            server.other_warnings(&admin).await,
            slice::from_ref(&expected)
        );
        server.start_again().await;
        assert_eq!(server.other_warnings(&admin).await, [expected]);

        // The same list, read by later versions of this program.
        let known = Known::read(&server.app.db).await.unwrap();
        let since = |ours: &str| known.security_since(&version(ours));
        assert_eq!(since("0.39.9"), Some(RELEASED_AT));
        assert_eq!(since("0.40.0"), Some(RELEASED_AT + DAY));
        assert_eq!(since("0.40.0+own"), Some(RELEASED_AT + DAY));
        assert_eq!(since("0.60.0"), None);
        assert_eq!(
            known.newest(&version("0.100.0")).unwrap().version,
            version("0.100.0")
        );
        assert_eq!(known.newest(&version("0.101.0")), None);

        // Both were taken back.
        let list: Vec<_> = list
            .into_iter()
            .filter(|release| release["body"] == "Fixes.")
            .collect();
        look_at(&server.app, &gives(&json!(list)).await)
            .await
            .unwrap();
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }

    #[tokio::test]
    async fn a_prerelease_only_counts_for_another_one() {
        let mut marked = release("v1.2.0", "Security: yes");
        marked["prerelease"] = json!(true);
        let list = json!([
            marked,
            release("v1.1.0-beta.2", "Security: yes"),
            release("v1.0.0", ""),
        ]);
        let known = Known {
            releases: ask(&gives(&list).await).await.unwrap(),
            ..Known::default()
        };
        for (ours, newest, is_security) in [
            ("0.9.0", Some("1.0.0"), false),
            ("1.0.0", Some("1.0.0"), false),
            ("1.1.0", None, false),
            ("1.0.0-beta.1", Some("1.2.0"), true),
            ("1.1.0-beta.2", Some("1.2.0"), true),
            ("1.2.0-beta.1", Some("1.2.0"), true),
            ("1.2.1-beta.1", None, false),
        ] {
            let found = known.newest(&version(ours));
            assert_eq!(
                found.map(|found| found.version.clone()),
                newest.map(version),
                "{ours}"
            );
            assert_eq!(
                known.security_since(&version(ours)).is_some(),
                is_security,
                "{ours}"
            );
        }
    }

    #[tokio::test]
    async fn a_fix_from_a_beta_counts_for_everyone_once_the_release_after_it_is_out() {
        let known = async |list: Value| Known {
            releases: ask(&gives(&list).await).await.unwrap(),
            ..Known::default()
        };
        let mut marked = release("v1.2.0", "Security: yes");
        marked["prerelease"] = json!(true);
        for beta in [release("v1.1.0-beta.1", "Security: yes"), marked] {
            let before = known(json!([beta, release("v1.0.0", "")])).await;
            assert_eq!(before.security_since(&version("1.0.0")), None);
            let list = json!([release("v1.3.0", ""), beta, release("v1.0.0", "")]);
            let after = known(list).await;
            assert_eq!(after.security_since(&version("1.0.0")), Some(RELEASED_AT));
            assert_eq!(after.security_since(&version("1.2.0")), None);
        }
    }

    #[tokio::test]
    async fn a_clock_that_was_wrong_makes_no_warning_and_hides_none() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let (bad, _) = stand_in(with_status("403 Forbidden", ""), no_more).await;
        let days = |days: u64| Duration::from_secs(days * 24 * 60 * 60);
        // It ran behind until the network was there.
        look_at(&server.app, &bad).await.unwrap_err();
        server.app.clock.move_on(days(30));
        look_at(&server.app, &bad).await.unwrap_err();
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);

        // It ran ahead: a start gives the right time again.
        look_at(&server.app, &gives(&json!([])).await)
            .await
            .unwrap();
        look_at(&server.app, &bad).await.unwrap_err();
        server.start_again().await;
        for _ in 0..8 {
            look_at(&server.app, &bad).await.unwrap_err();
            server.app.clock.move_on(days(1));
        }
        let warnings = server.other_warnings(&admin).await;
        assert_eq!(warnings[0]["kind"], "update_check_failing");
        assert!(warnings[0]["since"].as_i64().unwrap() <= server.app.clock.now() - 7 * DAY);
    }

    #[tokio::test]
    async fn a_week_without_a_good_answer_is_a_warning_but_not_a_week_off() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let days = |days: u64| {
            server
                .app
                .clock
                .move_on(Duration::from_secs(days * 24 * 60 * 60))
        };
        let good = gives(&json!([])).await;
        let (bad, _) = stand_in(with_status("403 Forbidden", ""), no_more).await;
        look_at(&server.app, &good).await.unwrap();
        // Off for a month, and then the first try fails: it doesn't fail for a week yet.
        days(30);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        look_at(&server.app, &bad).await.unwrap_err();
        let since = Known::read(&server.app.db).await.unwrap().failing_since;
        for _ in 0..6 {
            assert_eq!(server.other_warnings(&admin).await, [""; 0]);
            days(1);
            look_at(&server.app, &bad).await.unwrap_err();
        }
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        days(1);
        let expected = json!({"kind": "update_check_failing", "since": since});
        assert_eq!(
            server.other_warnings(&admin).await,
            slice::from_ref(&expected)
        );
        look_at(&server.app, &good).await.unwrap();
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        // Off for a month in the middle of it: a week of tries has to fail again.
        look_at(&server.app, &bad).await.unwrap_err();
        days(30);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        look_at(&server.app, &bad).await.unwrap_err();
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }

    #[tokio::test]
    async fn admins_see_what_is_known_and_nothing_while_the_check_is_off() {
        let mut server = TestServer::new().await;
        let admin = server.admin().await;
        let show = async |server: &TestServer| {
            let answer = server.ask(&admin, "GET /v1/updates", Value::Null).await;
            assert_eq!(answer.status, 200);
            answer.body
        };
        let here = env!("CARGO_PKG_VERSION");
        let nothing = json!({"version": here, "is_on": true, "newest": null, "checked_at": null,
            "failing_since": null});
        assert_eq!(show(&server).await, nothing);
        let list = json!([
            release("v900.0.0", "MARKED"),
            release("v899.0.0", "Security: yes")
        ]);
        look_at(&server.app, &gives(&list).await).await.unwrap();
        let shown = show(&server).await;
        let newest =
            json!({"version": "900.0.0", "released_at": RELEASED_AT, "is_security_update": true});
        assert_eq!(shown["newest"], newest);
        assert!(shown["checked_at"].is_i64() && shown["failing_since"].is_null());
        let saved: String = sqlx::query_scalar("SELECT releases FROM self_check")
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert!(!saved.contains("MARKED"), "{saved}");
        let (bad, _) = stand_in(with_status("403 Forbidden", ""), no_more).await;
        look_at(&server.app, &bad).await.unwrap_err();
        let failing = show(&server).await;
        assert!(failing["failing_since"].is_i64() && failing["newest"] == newest);

        server.app.looks_for_updates = false;
        server.router = crate::http::router(server.app.db.clone(), server.app.clone(), Vec::new());
        let mut off = nothing;
        off["is_on"] = json!(false);
        assert_eq!(show(&server).await, off);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
    }
}
