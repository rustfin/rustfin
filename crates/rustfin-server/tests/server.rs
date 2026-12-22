//! Runs the real `rustfin` program on a temporary folder and a free port.

use std::{
    fs::{self, Permissions},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, ChildStderr, Command, Output, Stdio},
    time::{Duration, Instant},
};

use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_rustfin");

/// The program with every folder inside `dir`, and none of the caller's own settings.
fn rustfin(dir: &Path, port: u16) -> Command {
    // A usual umask, so the checks on file rights don't pass only because the caller's is strict.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "umask 022; exec \"$@\"", "sh", BINARY])
        .env_clear()
        .env("RUSTFIN_HTTP__ADDRESS", "127.0.0.1")
        .env("RUSTFIN_HTTP__PORT", port.to_string());
    for name in ["config", "cache", "transcode"] {
        let variable = format!("RUSTFIN_FOLDERS__{}", name.to_uppercase());
        command.env(variable, dir.join(name));
    }
    command
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

struct Server {
    process: Child,
    log: Option<BufReader<ChildStderr>>,
    port: u16,
}

impl Server {
    /// Starts the server and waits for the line that says it is ready.
    fn start(dir: &Path) -> Self {
        let port = free_port();
        let mut process = rustfin(dir, port).stderr(Stdio::piped()).spawn().unwrap();
        let log = process.stderr.take().map(BufReader::new);
        let mut server = Self { process, log, port };
        let line = server.wait_for_line("is listening on");
        let config = dir.join("config");
        for part in [
            env!("CARGO_PKG_VERSION"),
            &port.to_string(),
            config.to_str().unwrap(),
        ] {
            assert!(line.contains(part), "no {part} in: {line}");
        }
        server
    }

    fn wait_for_line(&mut self, text: &str) -> String {
        let mut line = String::new();
        let log = self.log.as_mut().unwrap();
        while log.read_line(&mut line).unwrap() > 0 {
            if line.contains(text) {
                return line;
            }
            line.clear();
        }
        panic!("the server ended without saying {text:?}");
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream
    }

    fn ask(&self, path: &str) -> String {
        let mut stream = self.connect();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    fn signal(&self, name: &str) {
        let id = self.process.id().to_string();
        assert!(
            Command::new("kill")
                .args([name, &id])
                .status()
                .unwrap()
                .success()
        );
    }

    fn stop(mut self, signal: &str) {
        self.signal(signal);
        assert_eq!(self.process.wait().unwrap().code(), Some(0));
    }
}

impl Drop for Server {
    // A failed test must not leave its server running.
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

async fn database(dir: &Path) -> SqlitePool {
    let file = SqliteConnectOptions::new().filename(dir.join("config/rustfin.db"));
    SqlitePool::connect_with(file).await.unwrap()
}

async fn server_id(dir: &Path) -> String {
    let db = database(dir).await;
    sqlx::query_scalar("SELECT id FROM server")
        .fetch_one(&db)
        .await
        .unwrap()
}

/// Runs a start that must fail, and returns what it said.
fn refused(command: &mut Command) -> String {
    let Output { status, stderr, .. } = command.output().unwrap();
    assert_eq!(status.code(), Some(1));
    String::from_utf8(stderr).unwrap()
}

#[tokio::test]
async fn starts_on_an_empty_folder_and_keeps_its_data() {
    let dir = TempDir::new().unwrap();
    let server = Server::start(dir.path());
    let answer = server.ask("/health");
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with(r#"{"status":"ok"}"#));
    let answer = server.ask("/v1/nothing/here");
    assert!(answer.starts_with("HTTP/1.1 404") && answer.ends_with(r#"{"error":"not_found"}"#));
    let healthy = |port| {
        rustfin(dir.path(), port)
            .arg("health")
            .status()
            .unwrap()
            .code()
    };
    let port = server.port;
    assert_eq!(healthy(port), Some(0));
    server.stop("-TERM");
    assert_eq!(healthy(port), Some(1));

    let mode = |path| {
        fs::metadata(dir.path().join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("config"), 0o700);
    assert_eq!(mode("config/backups"), 0o700);
    assert_eq!(mode("config/rustfin.db"), 0o600);

    let id = server_id(dir.path()).await;
    assert_eq!(id.len(), 32);
    Server::start(dir.path()).stop("-INT");
    assert_eq!(server_id(dir.path()).await, id);
}

#[test]
fn the_committed_description_is_the_one_the_program_prints() {
    // No settings and no home folder: it must not need any.
    let output = Command::new(BINARY).arg("openapi").env_clear().output();
    let output = output.unwrap();
    assert!(output.status.success());
    let committed = include_str!("../../../api/openapi.json");
    assert!(
        String::from_utf8(output.stdout).unwrap() == committed,
        "/v1 changed. Write its description again: cargo run -- openapi > api/openapi.json"
    );
}

#[test]
fn v1_says_what_it_is_and_live_updates_end_at_the_stop() {
    let dir = TempDir::new().unwrap();
    let server = Server::start(dir.path());
    let answer = server.ask("/v1/server");
    let version = env!("CARGO_PKG_VERSION");
    let expected = format!(r#"{{"name":"Rustfin","version":"{version}","your_place":"home"}}"#);
    assert!(answer.ends_with(&expected), "{answer}");
    assert!(server.ask("/v1/openapi.json").contains("openLive"));

    let mut live = server.connect();
    write!(live, "GET /v1/live HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut live = BufReader::new(live);
    let mut line = String::new();
    while !line.contains(r#""type":"hello""#) {
        line.clear();
        assert!(live.read_line(&mut line).unwrap() > 0);
    }
    let start = Instant::now();
    server.stop("-TERM");
    // Well before open requests are cut off, which is after 4 seconds.
    assert!(start.elapsed() < Duration::from_secs(3));
    // The end of a chunked answer: it was finished, not cut off.
    let mut rest = String::new();
    live.read_to_string(&mut rest).unwrap();
    assert!(rest.ends_with("0\r\n\r\n"), "{rest:?}");
}

#[tokio::test]
async fn refuses_a_database_from_a_newer_version() {
    let dir = TempDir::new().unwrap();
    Server::start(dir.path()).stop("-TERM");
    let db = database(dir.path()).await;
    sqlx::query("INSERT INTO _sqlx_migrations SELECT 9999, 'later', installed_on, 1, checksum, 0 FROM _sqlx_migrations LIMIT 1")
        .execute(&db)
        .await
        .unwrap();
    db.close().await;
    let said = refused(&mut rustfin(dir.path(), free_port()));
    assert!(
        said.contains("newer Rustfin") && said.contains("9999"),
        "{said}"
    );
}

#[test]
fn refuses_wrong_settings_and_shows_no_token() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("rustfin.toml");
    fs::write(&file, "[http]\nprot = 1\n").unwrap();
    for command in ["serve", "health"] {
        let said = refused(
            rustfin(dir.path(), 1)
                .arg(command)
                .arg("--config")
                .arg(&file),
        );
        assert!(
            said.contains("prot") && said.contains("rustfin.toml"),
            "{said}"
        );
    }
    let said = refused(rustfin(dir.path(), 1).env("RUSTFIN_HTTP__PORT", "rf_k_MARKED"));
    assert!(
        said.contains("http.port") && !said.contains("MARKED"),
        "{said}"
    );
    assert!(
        !dir.path().join("config").exists(),
        "a refused start made a folder"
    );
}

#[test]
fn names_the_folder_it_cannot_write_to() {
    let dir = TempDir::new().unwrap();
    let cache = dir.path().join("cache");
    fs::create_dir(&cache).unwrap();
    fs::set_permissions(&cache, Permissions::from_mode(0o500)).unwrap();
    let said = refused(&mut rustfin(dir.path(), free_port()));
    assert!(
        said.contains(cache.to_str().unwrap()) && said.contains("folders.cache"),
        "{said}"
    );
}

#[test]
fn goes_on_when_nobody_reads_its_log_anymore() {
    let dir = TempDir::new().unwrap();
    let mut server = Server::start(dir.path());
    server.log = None;
    for _ in 0..2 {
        assert!(server.ask("/v1/server").starts_with("HTTP/1.1 200"));
    }
    server.stop("-TERM");
}

#[test]
fn stops_cleanly_with_a_request_in_flight() {
    let dir = TempDir::new().unwrap();
    let mut server = Server::start(dir.path());
    let mut open = server.connect();
    write!(open, "GET /health HTTP/1.1\r\nHost: x\r\n").unwrap();
    // Answered after the half request above was accepted, so that one is being read by now.
    server.ask("/health");
    server.signal("-TERM");
    server.wait_for_line("stopping");
    write!(open, "\r\n").unwrap();
    let mut answer = String::new();
    open.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(server.process.wait().unwrap().code(), Some(0));
}

#[tokio::test]
async fn a_job_that_came_due_while_off_runs_at_the_next_start() {
    let finished = async |db: &SqlitePool| -> Option<i64> {
        let query =
            sqlx::query_scalar("SELECT finished_at FROM jobs WHERE name = 'database upkeep'");
        query.fetch_optional(db).await.unwrap()
    };
    let wait_for_run = async |db: &SqlitePool, after: i64| {
        let start = Instant::now();
        while finished(db).await.is_none_or(|time| time <= after) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the job never ran"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    let dir = TempDir::new().unwrap();
    let server = Server::start(dir.path());
    let db = database(dir.path()).await;
    wait_for_run(&db, 0).await;
    server.stop("-TERM");

    let two_days = 2 * 24 * 60 * 60 * 1000_i64;
    let long_ago = finished(&db).await.unwrap() - two_days;
    sqlx::query("UPDATE jobs SET finished_at = ?")
        .bind(long_ago)
        .execute(&db)
        .await
        .unwrap();
    let server = Server::start(dir.path());
    wait_for_run(&db, long_ago).await;
    server.stop("-TERM");
}
