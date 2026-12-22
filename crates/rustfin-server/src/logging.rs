//! The log, and what keeps secrets out of it.

use std::{
    io::{self, IsTerminal, Write},
    sync::LazyLock,
};

use regex::Regex;
use tracing_subscriber::EnvFilter;

use crate::settings::{Log, LogFormat, LogLevel};

/// Holds a password, token or key. It prints as `[REDACTED]` and can't be written as text or JSON.
/// Reading it takes `expose_secret`, which `clippy.toml` allows only where a line says why.
pub type Secret = secrecy::SecretString;

/// Sends the log to stderr, and panics to the log.
pub fn init(settings: &Log) {
    let own_level = match settings.level {
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    };
    // Other crates stay at warn: at lower levels some of them write whole addresses and headers.
    let filter = EnvFilter::new(format!("warn,rustfin={own_level}"));
    let log = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(|| Redacted(io::stderr()))
        // It would say on stderr that stderr can't be written to. That panics, which ends the server.
        .log_internal_errors(false);
    match settings.format {
        LogFormat::Text => log.with_ansi(io::stderr().is_terminal()).init(),
        LogFormat::Json => log.json().init(),
    }
    std::panic::set_hook(Box::new(|panic| {
        let location = panic.location().map(ToString::to_string);
        tracing::error!(
            location,
            "panic (its message is left out: it can hold private data)"
        );
    }));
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

#[cfg(test)]
mod tests {
    use std::process::Command;

    use axum::{Router, body::Body, http::Request, routing::get};
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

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
        init(&Log {
            format,
            level: LogLevel::Trace,
        });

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
        let server = crate::testing::TestServer::new().await;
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
        ] {
            server.ask(&admin, what, body.clone()).await;
            let headers = [
                ("cookie", "rustfin_http=MARKED"),
                ("origin", "https://MARKED.example"),
            ];
            server.ask_with(what, body, &headers).await;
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
                "unmatched",
                "/v1/server",
                "/v1/me/password",
                "/v1/setup",
                "192.168.77.5 sends a proxy's headers",
            ] {
                assert!(printed.contains(expected), "no {expected} in: {printed}");
            }
        }
    }
}
