//! The log, and what keeps secrets out of it.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

use anyhow::{Context, Result};
use regex::Regex;
use time::OffsetDateTime;
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    clock::now,
    settings::{Log, LogFormat, LogLevel},
};

/// Holds a password, token or key. It prints as `[REDACTED]` and can't be written as text or JSON.
/// Reading it takes `expose_secret`, which `clippy.toml` allows only where a line says why.
pub type Secret = secrecy::SecretString;

const DAYS_KEPT: usize = 7;

/// Sends the log to stderr and to a file in `folder`, and panics to the log.
pub fn init(settings: &Log, folder: &Path) -> Result<()> {
    let own_level = match settings.level {
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    };
    // Other crates stay at warn: at lower levels some of them write whole addresses and headers.
    let filter = EnvFilter::new(format!("warn,rustfin={own_level}"));
    let console = tracing_subscriber::fmt::layer()
        .with_writer(|| Redacted(io::stderr()))
        // It would say on stderr that stderr can't be written to. That panics, which ends the server.
        .log_internal_errors(false);
    let console = match settings.format {
        LogFormat::Text => console.with_ansi(io::stderr().is_terminal()).boxed(),
        LogFormat::Json => console.json().boxed(),
    };
    let file = DailyFile::open(folder, now())
        .with_context(|| format!("can't write the log in {}", folder.display()))?;
    // Always JSON, whatever the console gets: `logs.rs` reads it back.
    let file = tracing_subscriber::fmt::layer()
        .with_writer(Mutex::new(Redacted(file)))
        // A line that can't be written, on a full disk for example, is still on the console.
        .log_internal_errors(false)
        .json();
    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(file)
        .init();
    std::panic::set_hook(Box::new(|panic| {
        let location = panic.location().map(ToString::to_string);
        tracing::error!(
            location,
            "panic (its message is left out: it can hold private data)"
        );
    }));
    Ok(())
}

/// Shortens every Rustfin token (`rf_k_abc…`) to its prefix, wherever it is in the text.
pub fn redact(text: &str) -> String {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(rf_[a-z]_)[A-Za-z0-9_-]+").expect("a valid pattern"));
    TOKEN.replace_all(text, "$1…").into_owned()
}

/// The second net, for a token that got into a message from an error or another crate.
/// The log hands over one whole line at a time, so a token is never split between two writes.
struct Redacted<W>(W);

impl<W: Write> Write for Redacted<W> {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        self.0
            .write_all(redact(&String::from_utf8_lossy(line)).as_bytes())?;
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// The log file of one day, in UTC, which goes on in the next day's by itself.
struct DailyFile {
    folder: PathBuf,
    day: String,
    file: File,
}

impl DailyFile {
    fn open(folder: &Path, now: i64) -> io::Result<Self> {
        let day = day(now);
        let mut options = OpenOptions::new();
        options.create(true).append(true).mode(0o600);
        let file = options.open(day_file(folder, &day))?;
        for old in days(folder)?.iter().skip(DAYS_KEPT) {
            // One that can't be removed is no reason to have no log. The next day tries again.
            let _ = fs::remove_file(day_file(folder, old));
        }
        Ok(Self {
            folder: folder.to_owned(),
            day,
            file,
        })
    }

    fn write_at(&mut self, now: i64, line: &[u8]) -> io::Result<()> {
        if day(now) != self.day {
            *self = Self::open(&self.folder, now)?;
        }
        self.file.write_all(line)
    }
}

impl Write for DailyFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        self.write_at(now(), line)?;
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Such as `2026-12-21`.
fn day(now: i64) -> String {
    let time = OffsetDateTime::from_unix_timestamp(now / 1000);
    time.unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .date()
        .to_string()
}

pub fn day_file(folder: &Path, day: &str) -> PathBuf {
    folder.join(format!("rustfin.{day}.log"))
}

pub fn is_day(text: &str) -> bool {
    let form = "0000-00-00".bytes();
    let fits = |(byte, form): (u8, u8)| byte == form || (form == b'0' && byte.is_ascii_digit());
    text.len() == form.len() && text.bytes().zip(form).all(fits)
}

/// The days there are log files for, the newest first. Other files in the folder are not ours.
pub fn days(folder: &Path) -> io::Result<Vec<String>> {
    let mut days = Vec::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        let day = name.to_str().and_then(|name| {
            let day = name.strip_prefix("rustfin.")?.strip_suffix(".log")?;
            Some(day).filter(|day| is_day(day))
        });
        days.extend(day.map(ToOwned::to_owned));
    }
    days.sort_unstable_by(|a, b| b.cmp(a));
    Ok(days)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use axum::{Router, body::Body, http::Request, routing::get};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    use super::*;
    use crate::clock::DAY;

    #[test]
    fn a_file_a_day_and_only_the_newest_seven() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("rustfin.my-notes.log"), "").unwrap();
        let mut file = DailyFile::open(folder.path(), 0).unwrap();
        for n in 0..10 {
            file.write_at(n * DAY, b"one\n").unwrap();
            // A start on the same day goes on in the same file.
            file = DailyFile::open(folder.path(), n * DAY).unwrap();
            file.write_at(n * DAY + DAY - 1, b"two\n").unwrap();
        }
        let days = days(folder.path()).unwrap();
        assert_eq!(
            (days.len(), &*days[0], &*days[6]),
            (7, "1970-01-10", "1970-01-04")
        );
        for day in days {
            let text = fs::read_to_string(day_file(folder.path(), &day)).unwrap();
            assert_eq!(text, "one\ntwo\n");
        }
        assert!(folder.path().join("rustfin.my-notes.log").exists());
    }

    const TOKEN: &str = "rf_k_MARKED-token_1";
    // Has no prefix, so only the first line of defense can stop it.
    const PASSWORD: &str = "MARKED-password";

    /// Not a test by itself: `no_secret_reaches_the_log` runs it as a program of its own, with the
    /// real log and panic hook, and reads everything it prints.
    #[tokio::test]
    #[ignore = "run by no_secret_reaches_the_log"]
    async fn use_every_path_to_the_log() {
        let format = match std::env::var("TEST_FORMAT").as_deref() {
            Ok("json") => LogFormat::Json,
            _ => LogFormat::Text,
        };
        let server = crate::testing::TestServer::new().await;
        let log = Log {
            format,
            level: LogLevel::Trace,
        };
        init(&log, &server.app.log_folder).unwrap();

        let secret = Secret::from(PASSWORD);
        tracing::info!(?secret, "a secret in a field");
        tracing::warn!(target: "some_library", "GET /s/{TOKEN}/film.mp4 failed");
        tracing::debug!(target: "some_library", "headers: {PASSWORD}");
        let error = anyhow::anyhow!("bad key {TOKEN}").context("can't sign in");
        tracing::error!(error = format!("{error:#}"), "an error");
        tracing::error!(?error, "an error with its causes on lines of their own");

        let app = crate::http::with_limits(
            Router::new()
                .route(
                    "/panic/{text}",
                    get(async || -> () { panic!("{PASSWORD}") }),
                )
                .route("/s/{pass}/{file}", get(async || "ok")),
        );
        // Signing in, right and wrong, with the secret in every field.
        let admin = server.admin().await;
        for (what, body) in [
            (
                "POST /v1/sign-in",
                json!({"name": PASSWORD, "password": PASSWORD}),
            ),
            (
                "POST /v1/tokens",
                json!({"name": "alex", "password": PASSWORD}),
            ),
            ("POST /v1/tokens", json!({"name": "alex", PASSWORD: TOKEN})),
            ("POST /v1/me/confirm", json!({"password": PASSWORD})),
            (
                "POST /v1/me/password",
                json!({"current": PASSWORD, "new": PASSWORD}),
            ),
            (
                "POST /v1/accounts",
                json!({"name": PASSWORD, "role": "regular", "password": PASSWORD}),
            ),
            ("POST /v1/me/api-keys", json!({"name": PASSWORD})),
            ("PATCH /v1/settings/log.level", json!({"value": PASSWORD})),
            ("PUT /v1/https/dns-token", json!({"token": PASSWORD})),
            ("PUT /v1/https/dns-token", json!({"token": [PASSWORD]})),
            (
                "PATCH /v1/me/settings",
                json!({"name": PASSWORD, "x": TOKEN}),
            ),
        ] {
            server.ask(&admin, what, body.clone()).await;
            let headers = [
                ("cookie", "rustfin_http=MARKED"),
                ("origin", "https://MARKED.example"),
            ];
            server.ask_with(what, body, &headers).await;
        }

        // The self-check: an admin with a weak password is named to admins, but not here.
        server.add(&admin, "MARKED name", "admin").await;
        sqlx::query("UPDATE accounts SET password_meets = NULL WHERE name = 'MARKED name'")
            .execute(&server.app.db)
            .await
            .unwrap();
        let warnings = server.other_warnings(&admin).await;
        assert_eq!(warnings[0]["name"], "MARKED name");
        server.app.self_check.look(&server.app).await;

        // Links: their secret where it belongs and where it doesn't, refused and used for real.
        let sam = server.add(&admin, "sam", "regular").await;
        let reset_link = format!("POST /v1/accounts/{sam}/reset-link");
        let (invite, reset) = ("rf_i_MARKED-invite", "rf_r_MARKED-reset");
        for (make, secret) in [("POST /v1/invites", invite), (&*reset_link, reset)] {
            let made = server.ask(&admin, make, json!({})).await;
            sqlx::query("UPDATE links SET token_hash = ? WHERE id = ?")
                .bind(&Sha256::digest(secret)[..])
                .bind(made.body["id"].as_str())
                .execute(&server.app.db)
                .await
                .unwrap();
        }
        let password = "MARKED lamps by the harbour";
        let join = json!({"secret": invite, "name": "robin", "password": password});
        let set = json!({"secret": reset, "password": password});
        for (what, body, status) in [
            ("POST /v1/invites", json!({"libraries": [invite]}), 422),
            ("POST /v1/check-link", json!({"secret": PASSWORD}), 404),
            ("POST /v1/check-link", json!({"secret": invite}), 200),
            ("POST /v1/check-link", json!({reset: reset}), 422),
            ("POST /v1/join", json!({"secret": invite}), 422),
            ("POST /v1/join", join.clone(), 200),
            ("POST /v1/join", join, 409),
            ("POST /v1/reset-password", set.clone(), 200),
            ("POST /v1/reset-password", set, 409),
            ("GET /v1/links", Value::Null, 200),
            ("GET /v1/activity", Value::Null, 200),
            (&*format!("DELETE /v1/links/{invite}"), Value::Null, 404),
        ] {
            let answer = server.ask(&admin, what, body).await;
            assert_eq!(answer.status, status, "{what}: {}", answer.body);
            assert!(!answer.body.to_string().contains("rf_"), "{what}");
        }

        // The link of an outside check.
        let check = "rf_o_MARKED-check";
        sqlx::query("INSERT INTO outside_check (only_row, token_hash, ends_at) VALUES (1, ?, ?)")
            .bind(&Sha256::digest(check)[..])
            .bind(i64::MAX)
            .execute(&server.app.db)
            .await
            .unwrap();
        for (what, body, status) in [
            (
                "POST /v1/outside-access/check/answer",
                json!({"secret": check}),
                200,
            ),
            ("GET /v1/outside-access/check", Value::Null, 200),
            (
                &*format!("GET /v1/outside-access/{check}"),
                Value::Null,
                404,
            ),
        ] {
            let answer = server.ask(&admin, what, body).await;
            assert_eq!(answer.status, status, "{what}: {}", answer.body);
            assert!(!answer.body.to_string().contains("rf_"), "{what}");
        }

        // A video pass, in the address where it belongs and in others, working and stopped.
        let library = server.add_library(&admin, "Films").await;
        server.add_title(&library, "film", None, b"film").await;
        let new = json!({"title_id": "film"});
        let made = server.ask(&admin, "POST /v1/me/playback", new).await;
        let id = made.body["id"].as_str().unwrap();
        let pass = "rf_v_MARKED-pass";
        sqlx::query("UPDATE playbacks SET pass_hash = ? WHERE id = ?")
            .bind(&Sha256::digest(pass)[..])
            .bind(id)
            .execute(&server.app.db)
            .await
            .unwrap();
        for (what, body, status) in [
            (&*format!("GET /s/{pass}/video"), Value::Null, 200),
            (&*format!("GET /s/{pass}/{pass}?{pass}"), Value::Null, 404),
            (&*format!("GET /v1/me/playback/{pass}"), Value::Null, 404),
            (
                &*format!("POST /v1/me/playback/{pass}/pass"),
                Value::Null,
                404,
            ),
            ("POST /v1/me/playback", json!({"title_id": pass}), 404),
            (&*format!("DELETE /v1/playback/{id}"), Value::Null, 204),
            (&*format!("GET /s/{pass}/video"), Value::Null, 404),
        ] {
            let answer = server.ask(&admin, what, body).await;
            assert_eq!(answer.status, status, "{what}: {}", answer.body);
        }

        // Setting up, on a server that still waits for it.
        let server = crate::testing::TestServer::not_set_up(&Default::default()).await;
        let sent = json!({"code": PASSWORD, "name": PASSWORD, "password": PASSWORD});
        let host = [("host", "192.168.77.2")];
        let refused = server.ask_with("POST /v1/setup", sent, &host).await;
        assert_eq!(refused.body["error"], "wrong_code");

        // The whole app connection, asked through a proxy that isn't listed.
        let v1 = crate::http::tests::app();
        for path in ["/v1/server".to_owned(), format!("/v1/{PASSWORD}")] {
            let mut request = crate::http::tests::from_home(&format!("{path}?key={PASSWORD}"));
            let headers = request.headers_mut();
            headers.insert("x-forwarded-for", PASSWORD.parse().unwrap());
            headers.insert("origin", PASSWORD.parse().unwrap());
            v1.clone().oneshot(request).await.unwrap();
        }
        for path in [
            format!("/panic/{PASSWORD}"),
            format!("/s/{PASSWORD}/film.mp4"),
            format!("/nothing/{PASSWORD}"),
        ] {
            let request = Request::get(format!("{path}?key={PASSWORD}"))
                .header("authorization", format!("Bearer {PASSWORD}"))
                .header("cookie", PASSWORD)
                .body(Body::empty())
                .unwrap();
            app.clone().oneshot(request).await.unwrap();
        }

        // Where else the log can be read. What is printed here is checked with the rest.
        let answer = server.ask(&admin, "GET /v1/logs", Value::Null).await;
        println!("the route: {}", answer.body);
        for file in std::fs::read_dir(&*server.app.log_folder).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            println!("the file: {text}");
            for expected in ["[REDACTED]", "bad key rf_k_…", "/panic/{text}"] {
                assert!(text.contains(expected), "no {expected} in the file");
                let route = answer.body.to_string();
                assert!(route.contains(expected), "no {expected} from the route");
            }
        }
    }

    #[test]
    fn no_secret_reaches_the_log() {
        for format in ["text", "json"] {
            let mut program = Command::new(std::env::current_exe().unwrap());
            program
                .args(["--ignored", "--exact", "--nocapture"])
                .arg("logging::tests::use_every_path_to_the_log")
                .env("TEST_FORMAT", format);
            let output = program.output().unwrap();
            let printed = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
            assert!(output.status.success(), "{printed}");
            assert!(!printed.contains("MARKED"), "{printed}");
            // Proof that each path did write its line.
            for expected in [
                "[REDACTED]",
                "GET /s/rf_k_…/film.mp4 failed",
                "bad key rf_k_…",
                "logging.rs:",
                "/panic/{text}",
                "/s/{pass}/{file}",
                "/s/{pass}/video",
                "/v1/me/playback/{id}/pass",
                "unmatched",
                "/v1/server",
                "/v1/me/password",
                "/v1/https/dns-token",
                "/v1/setup",
                "/v1/join",
                "/v1/reset-password",
                "/v1/links/{id}",
                "192.168.77.5 sends a proxy's headers",
                "An admin's password is too easy to guess",
            ] {
                assert!(printed.contains(expected), "no {expected} in: {printed}");
            }
        }
    }
}
