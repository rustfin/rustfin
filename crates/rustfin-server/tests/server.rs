//! Runs the real `rustfin` program on a temporary folder and a free port.

use std::{
    fs::{self, Permissions},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, ChildStderr, Command, Output, Stdio},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tempfile::TempDir;

const PASSWORD: &str = "seven green lamps by the harbour";

const BINARY: &str = env!("CARGO_BIN_EXE_rustfin");

/// The program with every folder inside `dir`, and none of the caller's own settings.
fn rustfin(dir: &Path, port: u16) -> Command {
    // A usual umask, so the checks on file rights don't pass only because the caller's is strict.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "umask 022; exec \"$@\"", "sh", BINARY])
        .env_clear()
        .env("RUSTFIN_HTTP__ADDRESS", "127.0.0.1")
        .env("RUSTFIN_HTTP__PORT", port.to_string())
        // No test may call GitHub. The one about that puts a stand-in in its way.
        .env("RUSTFIN_UPDATES__CHECK", "false");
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
        Self::run(&mut rustfin(dir, port), dir, port)
    }

    fn run(command: &mut Command, dir: &Path, port: u16) -> Self {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut process = command.spawn().unwrap();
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
        self.send(&format!("GET {path} HTTP/1.1\r\n"), "")
    }

    /// `head` is the first line and any headers of its own.
    fn send(&self, head: &str, body: &str) -> String {
        let mut stream = self.connect();
        let length = body.len();
        write!(
            stream,
            "{head}Host: 127.0.0.1\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    /// Asks for a token, and returns the whole answer.
    fn sign_in(&self, name: &str, password: &str) -> String {
        let head = "POST /v1/tokens HTTP/1.1\r\nContent-Type: application/json\r\n";
        self.send(
            head,
            &format!(r#"{{"name":"{name}","password":"{password}"}}"#),
        )
    }

    /// Opens the live updates and reads the first one.
    fn live(&self, token: &str) -> BufReader<TcpStream> {
        let mut live = self.connect();
        write!(
            live,
            "GET /v1/live HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
        .unwrap();
        let mut live = BufReader::new(live);
        let mut line = String::new();
        while !line.contains(r#""type":"hello""#) {
            line.clear();
            assert!(live.read_line(&mut line).unwrap() > 0);
        }
        live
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

    /// Stops the server and returns what it wrote to the console, and to the log since its start.
    fn output(mut self) -> (String, String) {
        self.signal("-TERM");
        let (mut console, mut log) = (String::new(), String::new());
        let stdout = self.process.stdout.as_mut().unwrap();
        stdout.read_to_string(&mut console).unwrap();
        self.log.as_mut().unwrap().read_to_string(&mut log).unwrap();
        assert_eq!(self.process.wait().unwrap().code(), Some(0));
        (console, log)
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

fn token(answer: &str) -> &str {
    let (_, rest) = answer.split_once(r#""token":""#).expect(answer);
    rest.split('"').next().unwrap()
}

/// Runs `rustfin recover-admin` with the password on its standard input.
fn recover_admin(dir: &Path, name: &str, password: &str) -> Output {
    let mut command = rustfin(dir, 1);
    command.args(["recover-admin", name]).stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut process = command.spawn().unwrap();
    // It can have ended already, without reading.
    let _ = writeln!(process.stdin.take().unwrap(), "{password}");
    process.wait_with_output().unwrap()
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

    assert!(server.ask("/v1/live").starts_with("HTTP/1.1 401"));
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let mut live = server.live(token(&server.sign_in("alex", PASSWORD)));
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

/// A child must not see a film for even a moment that is for 16 in the new country.
#[tokio::test]
async fn age_ratings_of_another_country_are_gone_before_the_server_answers() {
    let dir = TempDir::new().unwrap();
    Server::start(dir.path()).stop("-TERM");
    let db = database(dir.path()).await;
    let add = "INSERT INTO libraries (id, name) VALUES ('films', 'Films');
        INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at, match, age_rating, rated_for,
            tmdb_got_at)
        VALUES ('here', 'films', '', '', '', '', 0, 'matched', 6, 'DE', unixepoch() * 1000),
            ('there', 'films', '', '', '', '', 0, 'matched', 6, 'US', unixepoch() * 1000),
            -- Nobody knows from where or since when, so these would never go.
            ('from-nowhere', 'films', '', '', '', '', 0, 'matched', 0, NULL, unixepoch() * 1000),
            ('since-never', 'films', '', '', '', '', 0, 'matched', 0, 'DE', NULL),
            ('of-no-film', 'films', '', '', '', '', 0, 'none', 0, 'DE', unixepoch() * 1000)";
    sqlx::raw_sql(add).execute(&db).await.unwrap();
    db.close().await;
    let port = free_port();
    let mut command = rustfin(dir.path(), port);
    command.env("RUSTFIN_FILMS__COUNTRY", "DE");
    let server = Server::run(&mut command, dir.path(), port);
    let db = database(dir.path()).await;
    let ratings: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT id, age_rating FROM titles ORDER BY id")
            .fetch_all(&db)
            .await
            .unwrap();
    let expected = [
        ("from-nowhere", None),
        ("here", Some(6)),
        ("of-no-film", None),
        ("since-never", None),
        ("there", None),
    ];
    assert_eq!(
        ratings,
        expected.map(|(id, rating)| (id.to_owned(), rating))
    );
    db.close().await;
    server.stop("-TERM");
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

#[test]
fn recover_admin_lets_the_owner_back_in_while_the_server_runs() {
    let dir = TempDir::new().unwrap();
    let said = |output: Output| String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    // The wrong folder: it must not make a server there.
    let output = recover_admin(dir.path(), "alex", PASSWORD);
    assert_eq!(output.status.code(), Some(1));
    let text = said(output);
    let folder = dir.path().join("config");
    let expected = format!("no server found in {}", folder.display());
    assert!(text.contains(&expected), "{text}");
    assert!(!folder.exists());

    let server = Server::start(dir.path());
    let text = said(recover_admin(dir.path(), "alex", "too short"));
    assert!(text.contains("at least 15 characters"), "{text}");
    assert!(server.sign_in("alex", "too short").contains(" 401 "));
    let text = said(recover_admin(dir.path(), " alex", PASSWORD));
    assert!(text.contains("no account called alex"), "{text}");

    let first = server.sign_in("alex", PASSWORD);
    let head = format!(
        "POST /v1/households HTTP/1.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\n",
        token(&first)
    );
    let home = r#"{"name":"home","password":"yellow kettle drum"}"#;
    assert!(server.send(&head, home).contains(" 201 "));
    // Before it reads a password: this one would be refused too.
    let text = said(recover_admin(dir.path(), "Home", "short"));
    assert!(
        text.contains("a household can't be an admin") && text.ends_with("There is: alex\n"),
        "{text}"
    );
    let mut live = server.live(token(&first));
    for _ in 0..5 {
        assert!(server.sign_in("alex", "wrong").contains(" 401 "));
    }
    assert!(server.sign_in("alex", PASSWORD).contains(" 429 "));

    let new = "eight blue lamps by the station";
    let text = said(recover_admin(dir.path(), "ALEX", new));
    assert!(
        text.contains("alex is an admin") && !text.contains(new),
        "{text}"
    );
    let start = Instant::now();
    // The open live updates end by themselves, because that sign-in is gone.
    let mut line = String::new();
    while live.read_line(&mut line).unwrap() > 0 {
        // An open one says something every 15 seconds, so this can't wait for ever.
        assert!(start.elapsed() < Duration::from_secs(5), "{line}");
    }
    // And the wait is over.
    assert!(server.sign_in("alex", new).contains(" 200 "));
    server.stop("-TERM");
}

#[test]
fn every_start_says_what_is_wrong() {
    let dir = TempDir::new().unwrap();
    let port = free_port();
    let mut command = rustfin(dir.path(), port);
    command.env("RUSTFIN_HTTP__HOME_NETWORKS", "0.0.0.0/0");
    for _ in 0..2 {
        // Before it is ready, so it is there when someone looks for the setup code.
        let output = command.stderr(Stdio::piped()).stdout(Stdio::null());
        let mut process = output.spawn().unwrap();
        let log = BufReader::new(process.stderr.take().unwrap());
        let lines = log.lines().map(|line| line.unwrap());
        let start: Vec<_> = lines
            .take_while(|line| !line.contains("is listening on"))
            .collect();
        for warning in ["The setting http.home_networks has", "on the same disk"] {
            let said = start.iter().filter(|line| line.contains(warning));
            assert_eq!(said.count(), 1, "{warning}: {start:?}");
        }
        process.kill().unwrap();
        process.wait().unwrap();
    }

    // The machine that was replaced, with a copy that knows more.
    let server = Server::start(dir.path());
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    server.stop("-TERM");
    let copy = || {
        let backups = fs::read_dir(dir.path().join("config/backups")).unwrap();
        let mut files = backups.map(|file| file.unwrap().path());
        files.find(|file| file.extension().is_some_and(|kind| kind == "json"))
    };
    // The stop can have come before the copy was written.
    let mut server = Server::start(dir.path());
    let start = Instant::now();
    while copy().is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "no copy");
        std::thread::sleep(Duration::from_millis(10));
    }
    server.signal("-TERM");
    server.process.wait().unwrap();
    let copy = copy().unwrap();
    let text = fs::read_to_string(&copy).unwrap();
    let mut record: serde_json::Value = serde_json::from_str(&text).unwrap();
    record["change"] = (record["change"].as_i64().unwrap() + 100).into();
    fs::write(&copy, record.to_string()).unwrap();
    Server::start(dir.path()).wait_for_line("older than the copy of the access record");
}

#[test]
fn it_asks_github_only_when_it_may_and_goes_on_without_certificates() {
    let github = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", github.local_addr().unwrap());
    let run = |check: &str, certificates: Option<&str>| {
        let dir = TempDir::new().unwrap();
        let port = free_port();
        let mut command = rustfin(dir.path(), port);
        // Everything the program sends to `https://` addresses ends here.
        command.env("HTTPS_PROXY", &proxy);
        command.env("RUSTFIN_UPDATES__CHECK", check);
        if let Some(certificates) = certificates {
            command.env("SSL_CERT_FILE", certificates);
        }
        let server = Server::run(&mut command, dir.path(), port);
        assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
        (dir, server)
    };
    let jobs = |server: &Server| {
        let answer = server.sign_in("alex", PASSWORD);
        call(server, token(&answer), "GET /v1/jobs", "")
    };

    let (_dir, server) = run("false", None);
    let list = jobs(&server);
    assert!(
        list.contains("database upkeep") && !list.contains("updates"),
        "{list}"
    );
    server.stop("-TERM");

    let (_dir, mut server) = run("true", Some("/no/such/list"));
    let line = server.wait_for_line("job failed");
    assert!(
        line.contains("look for updates") && line.contains("certificates"),
        "{line}"
    );
    let list = jobs(&server);
    assert!(list.contains("look for updates"), "{list}");
    server.stop("-TERM");
    github.set_nonblocking(true).unwrap();
    assert!(github.accept().is_err(), "it asked");

    github.set_nonblocking(false).unwrap();
    let (_dir, mut server) = run("true", None);
    let (stream, _) = github.accept().unwrap();
    let head = read_head(&mut BufReader::new(&stream));
    assert!(head.starts_with("CONNECT api.github.com:443 "), "{head}");
    drop(stream);
    let line = server.wait_for_line("job failed");
    assert!(line.contains("look for updates"), "{line}");
    server.stop("-TERM");
}

#[tokio::test]
async fn a_new_warning_is_in_the_log_right_after_the_look_for_updates() {
    let github = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = TempDir::new().unwrap();
    let port = free_port();
    let mut command = rustfin(dir.path(), port);
    let proxy = format!("http://{}", github.local_addr().unwrap());
    command.env("HTTPS_PROXY", proxy);
    command.env("RUSTFIN_UPDATES__CHECK", "true");
    let mut server = Server::run(&mut command, dir.path(), port);
    // The look waits for its answer, and what comes next is after the look at the start.
    let (asked, _) = github.accept().unwrap();
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let db = database(dir.path()).await;
    sqlx::query("UPDATE accounts SET password_meets = NULL")
        .execute(&db)
        .await
        .unwrap();
    db.close().await;
    drop(asked);
    let log = server.log.as_mut().unwrap().lines();
    let mut until_done = log
        .map(|line| line.unwrap())
        .take_while(|line| !line.contains("job failed"));
    assert!(until_done.any(|line| line.contains("An admin's password")));
    server.stop("-TERM");
}

/// Reads an answer up to the end of its headers.
fn read_head(answer: &mut impl BufRead) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert!(answer.read_line(&mut head).unwrap() > 0, "{head}");
    }
    head
}

/// Adds a film as a look through its folder does, and presses play. Returns the address with the pass.
async fn play(server: &Server, dir: &Path, token: &str, file: &Path, tracks: &str) -> String {
    let db = database(dir).await;
    for query in [
        "INSERT INTO libraries (id, name) VALUES ('films', 'Films')",
        "INSERT INTO library_folders (library_id, path, confirmed) VALUES ('films', ?1, 1)",
        "INSERT INTO titles (id, library_id, name, sort_name, search_name, key, added_at)
         VALUES ('film', 'films', 'Film', 'film', 'film', 'film', 0)",
        "INSERT INTO files (id, title_id, library_id, folder, path, size, modified_at, fingerprint, container,
             duration_ms, tracks)
         VALUES ('film', 'film', 'films', ?1, ?2, 0, 0, 'film', 'mov,mp4,m4a,3gp,3g2,mj2', 600000, ?3)",
    ] {
        let query = sqlx::query(query).bind(file.parent().unwrap().to_str());
        let query = query.bind(file.to_str()).bind(tracks);
        query.execute(&db).await.unwrap();
    }
    let head = format!(
        "POST /v1/me/playback HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\n"
    );
    let started = server.send(&head, r#"{"title_id":"film"}"#);
    assert!(started.contains(" 201 "), "{started}");
    let (_, address) = started.split_once(r#""address":""#).unwrap();
    address.split('"').next().unwrap().to_owned()
}

#[tokio::test]
async fn a_video_pass_sends_parts_outlives_a_restart_and_is_cut_off_in_the_middle() {
    let dir = TempDir::new().unwrap();
    let server = Server::start(dir.path());
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let answer = server.sign_in("alex", PASSWORD);
    let token = token(&answer);
    // Far more than what fits between the server and a player that doesn't read.
    let size = 64 * 1024 * 1024;
    let film: Vec<u8> = (0..size).map(|n: usize| (n / 1000) as u8).collect();
    let media = TempDir::new().unwrap();
    let folder = media.path().canonicalize().unwrap();
    let file = folder.join("film.mkv");
    fs::write(&file, &film).unwrap();
    let address = play(
        &server,
        dir.path(),
        token,
        &file,
        r#"{"audio": [{"codec": "aac"}]}"#,
    )
    .await;
    server.stop("-TERM");

    let server = Server::start(dir.path());
    let part = |method: &str, range: &str| {
        let mut stream = server.connect();
        write!(
            stream,
            "{method} {address} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nRange: {range}\r\n\r\n"
        )
        .unwrap();
        let mut answer = BufReader::new(stream);
        (read_head(&mut answer), answer)
    };
    let from = size / 2;
    let (head, mut answer) = part("GET", &format!("bytes={from}-{}", from + 1999));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    let range = format!("content-range: bytes {from}-{}/{size}\r\n", from + 1999);
    assert!(head.contains(&range) && head.contains("content-type: video/mp4"));
    let mut body = Vec::new();
    answer.read_to_end(&mut body).unwrap();
    assert!(body == film[from..from + 2000]);
    let (head, mut answer) = part("HEAD", "bytes=0-9");
    assert!(head.contains("content-length: 10\r\n"), "{head}");
    assert_eq!(answer.read_to_end(&mut body).unwrap(), 0);

    // All of it, but the player stops reading and the person signs out.
    let (head, mut answer) = part("GET", "bytes=0-");
    assert!(head.contains(&format!("content-length: {size}\r\n")));
    let mut first = [0; 1000];
    answer.read_exact(&mut first).unwrap();
    let head = format!("POST /v1/sign-out HTTP/1.1\r\nAuthorization: Bearer {token}\r\n");
    assert!(server.send(&head, "").contains(" 204 "));
    // The time after which the server has to look again.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let mut rest = Vec::new();
    // Closed or reset, that is up to the system.
    let _ = answer.read_to_end(&mut rest);
    assert!(rest.len() < size - 1000, "it got the whole film");
    assert!(film[1000..].starts_with(&rest));
    server.stop("-TERM");
}

/// Of FFmpeg, by the folder it writes to: whether each waits.
fn conversions(dir: &Path) -> Vec<bool> {
    let folder = dir.join("transcode");
    let all = fs::read_dir("/proc").unwrap().filter_map(|entry| {
        let path = entry.ok()?.path();
        let said = fs::read(path.join("cmdline")).ok()?;
        let is_ours = String::from_utf8_lossy(&said).contains(folder.to_str()?);
        let stat = fs::read_to_string(path.join("stat"))
            .ok()
            .filter(|_| is_ours)?;
        Some(stat.rsplit_once(") ")?.1.starts_with('T'))
    });
    all.collect()
}

#[tokio::test]
async fn no_conversion_outlives_the_server() {
    let dir = TempDir::new().unwrap();
    let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ffmpeg/ffmpeg");
    let media = TempDir::new().unwrap();
    let film = media.path().canonicalize().unwrap().join("film.mp4");
    // It takes many seconds to convert, so that a busy machine has the time to stop FFmpeg on the way. 10 seconds,
    // 60 times.
    let short = media.path().join("short.mp4");
    let make = |from: &[&str], file: &Path| {
        let made = Command::new(&ffmpeg)
            .args(["-v", "error"])
            .args(from)
            .arg(file)
            .status();
        assert!(made.unwrap().success(), "run scripts/ffmpeg.sh first");
    };
    let pattern = "testsrc2=s=480x270:r=24:d=10";
    make(
        &["-f", "lavfi", "-i", pattern, "-c:v", "mpeg4", "-q:v", "9"],
        &short,
    );
    let short = short.to_str().unwrap();
    make(&["-stream_loop", "59", "-i", short, "-c", "copy"], &film);
    let start = || {
        let port = free_port();
        let mut command = rustfin(dir.path(), port);
        Server::run(
            command.env("RUSTFIN_FFMPEG_PATH", &ffmpeg),
            dir.path(),
            port,
        )
    };
    let left = || fs::read_dir(dir.path().join("transcode")).unwrap().count();
    let mut server = start();
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let answer = server.sign_in("alex", PASSWORD);
    let token = token(&answer).to_owned();
    let tracks =
        r#"{"video": {"codec": "mpeg4", "width": 480, "height": 270, "frames_per_second": 24}}"#;
    let address = play(&server, dir.path(), &token, &film, tracks).await;
    // Both are harder for one that waits.
    wait_until(|| conversions(dir.path()) == [true]);

    // Killed, as when the memory is full, while FFmpeg works: left alone, it would make all 150 parts.
    let folder = dir.path().join("transcode").display().to_string();
    let go_on = Command::new("pkill")
        .args(["-CONT", "-f", &folder])
        .status();
    assert!(go_on.unwrap().success());
    server.process.kill().unwrap();
    server.process.wait().unwrap();
    wait_until(|| conversions(dir.path()).is_empty());
    assert_eq!(left(), 1);
    let found = Command::new("find")
        .args([&folder, "-name", "*.ts"])
        .output();
    assert!(found.unwrap().stdout.split(|byte| *byte == b'\n').count() < 100);
    server = start();
    assert_eq!(left(), 0);

    // The same address goes on, from any place in the film.
    let part = address.replace("index.m3u8", "50.ts");
    let mut stream = server.connect();
    write!(
        stream,
        "GET {part} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let head = read_head(&mut BufReader::new(stream));
    assert!(
        head.contains(" 200 ") && head.contains("content-type: video/mp2t"),
        "{head}"
    );
    assert!(head.contains("cache-control: private"), "{head}");
    assert!(head.contains("access-control-allow-origin: *"), "{head}");
    wait_until(|| conversions(dir.path()) == [true]);
    server.stop("-TERM");
    assert_eq!((conversions(dir.path()), left()), (vec![], 0));
}

/// Runs `rustfin setup-code`, and returns whether it worked and what it said.
fn setup_code(dir: &Path) -> (bool, String) {
    let output = rustfin(dir, 1).arg("setup-code").output().unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(said).unwrap())
}

#[test]
fn the_setup_code_is_shown_until_there_is_an_admin() {
    let dir = TempDir::new().unwrap();
    let config = dir.path().join("config");
    let (worked, said) = setup_code(dir.path());
    assert!(!worked && said.contains("no server found in"), "{said}");
    assert!(!config.exists());

    let (console, _) = Server::start(dir.path()).output();
    let file = config.join("setup-code");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let code = fs::read_to_string(&file).unwrap();
    let code = code.trim();
    assert_eq!(code.len(), 19);
    assert!(
        console.contains(code) && console.contains("http://127.0.0.1:"),
        "{console}"
    );

    // The same one at the next start. Every line stays JSON, and the log doesn't have it.
    let port = free_port();
    let mut json = rustfin(dir.path(), port);
    json.env("RUSTFIN_LOG__FORMAT", "json");
    json.env("RUSTFIN_LOG__LEVEL", "trace");
    let server = Server::run(&mut json, dir.path(), port);
    let sent = format!(r#"{{"code":"{code}","name":"alex","password":"too short"}}"#);
    let head = "POST /v1/setup HTTP/1.1\r\nContent-Type: application/json\r\n";
    assert!(server.send(head, &sent).contains(" 422 "));
    let (console, log) = server.output();
    assert!(console.contains(code), "{console}");
    assert!(
        log.contains("/v1/setup") && !log.contains(code) && !log.contains(&code.replace('-', "")),
        "{log}"
    );
    for line in console.lines().chain(log.lines()) {
        let line: serde_json::Value = serde_json::from_str(line).expect(line);
        for field in ["timestamp", "level", "target"] {
            assert!(line[field].is_string(), "no {field} in {line}");
        }
    }

    let server = Server::start(dir.path());
    let (worked, said) = setup_code(dir.path());
    assert!(worked && said.contains(code), "{said}");
    let sent = sent.replace("too short", PASSWORD);
    let answer = server.send(head, &sent);
    assert!(
        answer.contains(" 200 ") && answer.contains("rustfin_http=rf_s_"),
        "{answer}"
    );
    assert!(!file.exists());
    let (worked, said) = setup_code(dir.path());
    assert!(worked && said.contains("already set up"), "{said}");
    server.stop("-TERM");

    // As if it was killed between saving the admin and deleting the file.
    fs::write(&file, code).unwrap();
    let server = Server::start(dir.path());
    assert!(server.send(head, &sent).contains(" 409 "));
    let (console, _) = server.output();
    assert_eq!(console, "");
    assert!(!file.exists());
}

#[test]
fn a_command_that_makes_the_first_admin_deletes_the_setup_code() {
    let dir = TempDir::new().unwrap();
    Server::start(dir.path()).stop("-TERM");
    let file = dir.path().join("config/setup-code");
    assert!(file.exists());
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    assert!(!file.exists());
    assert_eq!(Server::start(dir.path()).output().0, "");
}

#[tokio::test]
async fn recover_admin_leaves_an_older_server_alone() {
    let dir = TempDir::new().unwrap();
    Server::start(dir.path()).stop("-TERM");
    let db = database(dir.path()).await;
    let forget = "DELETE FROM _sqlx_migrations WHERE version > 1";
    sqlx::query(forget).execute(&db).await.unwrap();
    db.close().await;
    let output = recover_admin(dir.path(), "alex", PASSWORD);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("not the same version"), "{text}");
}

#[cfg(target_env = "gnu")]
#[test]
fn password_checks_give_their_memory_back() {
    let dir = TempDir::new().unwrap();
    let server = Server::start(dir.path());
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let memory = || -> i64 {
        let status = fs::read_to_string(format!("/proc/{}/status", server.process.id())).unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let line = line.unwrap().split_whitespace().nth(1);
        line.unwrap().parse::<i64>().unwrap() / 1024
    };
    // The first one loads the word lists, and those stay.
    assert!(server.sign_in("alex", PASSWORD).contains(" 200 "));
    let before = memory();
    for _ in 0..5 {
        // As many at once as are let through before one of them turned out right.
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert!(server.sign_in("alex", PASSWORD).contains(" 200 ")));
            }
        });
    }
    let after = memory();
    println!("{before} MiB before, {after} MiB after");
    // Each check takes 19 MiB, on whichever thread it runs.
    assert!(
        after - before < 10,
        "{before} MiB before, {after} MiB after"
    );
}

#[test]
fn a_changed_setting_counts_after_a_restart_that_an_admin_asks_for() {
    let dir = TempDir::new().unwrap();
    let logs = dir.path().join("config/logs");
    fs::create_dir_all(&logs).unwrap();
    for day in 1..=9 {
        fs::write(logs.join(format!("rustfin.2020-01-0{day}.log")), "").unwrap();
    }
    let mut server = Server::start(dir.path());
    assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
    let answer = server.sign_in("alex", PASSWORD);
    let token = token(&answer);
    let ask = |server: &Server, what: &str, body: &str| {
        let head = format!(
            "{what} HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\n"
        );
        server.send(&head, body)
    };
    let port = server.port;
    let value = r#"{"value":"json"}"#;
    let changed = ask(&server, "PATCH /v1/settings/log.format", value);
    assert!(changed.contains(r#""after_restart":true"#), "{changed}");
    let process = server.process.id();
    assert!(ask(&server, "POST /v1/restart", "").contains(" 204 "));
    server.wait_for_line("stopping");
    let line = server.wait_for_line("is listening on");
    assert!(
        line.starts_with('{') && line.contains(&port.to_string()),
        "{line}"
    );
    assert_eq!(server.process.id(), process);
    let now = ask(&server, "GET /v1/settings", "");
    assert!(
        now.contains(r#""value":"json""#) && !now.contains(r#""after_restart":true"#),
        "{now}"
    );
    // The log goes on in the same file, and only the newest seven are kept.
    let log = ask(&server, "GET /v1/logs", "");
    assert!(log.contains(r#""text":"stopping""#), "{log}");
    assert_eq!(fs::read_dir(&logs).unwrap().count(), 7);
    server.stop("-TERM");
}

/// Runs a command that has to work, with `input` typed, and returns what it said.
fn run(dir: &Path, words: &[&str], input: &str) -> String {
    let (worked, said) = try_run(dir, words, input);
    assert!(worked, "{said}");
    said
}

fn try_run(dir: &Path, words: &[&str], input: &str) -> (bool, String) {
    let mut command = rustfin(dir, 1);
    command.args(words).stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut process = command.spawn().unwrap();
    // It can have ended already, without reading.
    let _ = writeln!(process.stdin.take().unwrap(), "{input}");
    let output = process.wait_with_output().unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(said).unwrap())
}

/// Makes a backup with the command and returns its name.
fn back_up(dir: &Path) -> String {
    let said = run(dir, &["backup"], "");
    let (_, name) = said.trim().rsplit_once('/').unwrap();
    name.to_owned()
}

/// Calls a route as whoever has this token.
fn call(server: &Server, token: &str, what: &str, body: &str) -> String {
    let head = format!(
        "{what} HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\n"
    );
    server.send(&head, body)
}

/// Never with a start after `on`: the server would then look at the real router.
#[test]
fn outside_access_is_switched_by_command_while_the_server_runs() {
    let dir = TempDir::new().unwrap();
    let dir = dir.path();
    let server = Server::start(dir);
    assert!(recover_admin(dir, "alex", PASSWORD).status.success());
    let answer = server.sign_in("alex", PASSWORD);
    let file = dir.join("config/rustfin.toml");

    let (worked, said) = try_run(dir, &["outside-access", "on"], "");
    assert!(
        !worked && said.contains("Set up HTTPS first: rustfin https"),
        "{said}"
    );
    assert!(!file.exists());
    let named =
        "[https]\nport = 9443\nname = \"tv.example.com\"\nhome_address = \"192.168.77.2\"\n";
    fs::write(&file, named).unwrap();

    let mut command = rustfin(dir, 1);
    command.env("RUSTFIN_HTTPS__OUTSIDE_ACCESS", "off");
    let said = refused(command.args(["outside-access", "on"]));
    assert!(said.contains("a variable sets"), "{said}");
    assert_eq!(fs::read_to_string(&file).unwrap(), named);

    for (word, mode, parts) in [
        (
            "on",
            "on",
            &["TCP port 9443", "anyone", "https://tv.example.com:9443"][..],
        ),
        (
            "by-hand",
            "by_hand",
            &["TCP port 9443, to 192.168.77.2, port 9443"],
        ),
        ("off", "off", &["closes the port", "Until then"]),
    ] {
        let said = run(dir, &["outside-access", word], "");
        for part in parts.iter().chain(&["estart the server"]) {
            assert!(said.contains(part), "{word}, no {part}: {said}");
        }
        let expected = format!("{named}outside_access = \"{mode}\"\n");
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    let activity = call(&server, token(&answer), "GET /v1/activity", "");
    let changes = activity.matches(r#""subject_name":"https.outside_access""#);
    assert_eq!(changes.count(), 3, "{activity}");
    server.stop("-TERM");
}

#[test]
fn the_outside_check_waits_beside_the_server() {
    let dir = TempDir::new().unwrap();
    let dir = dir.path();
    let port = free_port();
    let command = || {
        let mut command = rustfin(dir, port);
        command.env("RUSTFIN_HTTP__TRUSTED_PROXIES", "127.0.0.1");
        command
    };
    let server = Server::run(&mut command(), dir, port);
    let said = refused(command().args(["outside-access", "check"]));
    assert!(said.contains("rustfin outside-access on"), "{said}");

    let mut check = command();
    check
        .args(["outside-access", "check"])
        .env("RUSTFIN_HTTP__PUBLIC_ADDRESS", "https://films.example.com")
        .stdout(Stdio::piped());
    let mut check = check.spawn().unwrap();
    let mut said = BufReader::new(check.stdout.take().unwrap()).lines();
    let mut wait_for = |text: &str| {
        let mut lines = said.by_ref().map(Result::unwrap);
        let line = lines.find(|line| line.contains(text));
        line.unwrap_or_else(|| panic!("it ended without saying {text:?}"))
    };
    let link = wait_for("https://");
    let secret = link.strip_prefix("https://films.example.com/outside-check#");
    let body = format!(r#"{{"secret":"{}"}}"#, secret.unwrap());
    let open = |from: &str| {
        let head = format!(
            "POST /v1/outside-access/check/answer HTTP/1.1\r\nX-Forwarded-For: {from}\r\nContent-Type: application/json\r\n"
        );
        server.send(&head, &body)
    };
    assert!(open("192.168.77.5").contains(r#""from":"home""#));
    wait_for("A device at home opened it");
    // Tailscale. For a device that is surely outside the server asks 1.1.1.1 first, so that is tried in
    // scripts/made-up-home.sh.
    assert!(open("100.64.0.9").contains(r#""from":"not_sure""#));
    wait_for("can't tell where that is");
    check.kill().unwrap();
    check.wait().unwrap();
    server.stop("-TERM");
}

/// A server with alex, an admin, and sam. After its backup sam is removed and robin joins.
struct Changed {
    dir: TempDir,
    backup: String,
}

impl Changed {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let server = Server::start(dir.path());
        assert!(recover_admin(dir.path(), "alex", PASSWORD).status.success());
        let answer = server.sign_in("alex", PASSWORD);
        let alex = token(&answer);
        let add = |name: &str| {
            let new = format!(r#"{{"name":"{name}","role":"regular","password":"soupy tractor"}}"#);
            let answer = call(&server, alex, "POST /v1/accounts", &new);
            assert!(answer.contains(" 201 "), "{answer}");
            let (_, id) = answer.split_once(r#""id":""#).unwrap();
            id[..32].to_owned()
        };
        let set = |website: &str| {
            let new = format!(r#"{{"value":["{website}"]}}"#);
            call(
                &server,
                alex,
                "PATCH /v1/settings/http.allowed_websites",
                &new,
            )
        };
        let sam = add("sam");
        let website = set("https://one.example.com");
        assert!(website.contains(" 200 "), "{website}");
        let backup = back_up(dir.path());
        let website = set("https://two.example.com");
        assert!(website.contains(" 200 "), "{website}");
        let removed = call(&server, alex, &format!("DELETE /v1/accounts/{sam}"), "");
        assert!(removed.contains(" 200 "), "{removed}");
        add("robin");
        server.stop("-TERM");
        Self { dir, backup }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Everything that tells the data before a restore from the data after it.
    async fn state(&self) -> (Vec<(String, String)>, i64, String) {
        let db = database(self.path()).await;
        let accounts =
            "SELECT name, (SELECT group_concat(reason) FROM account_off WHERE account_id = id)
             FROM accounts ORDER BY name";
        let accounts: Vec<(String, Option<String>)> =
            sqlx::query_as(accounts).fetch_all(&db).await.unwrap();
        let change = sqlx::query_scalar("SELECT access_change FROM server");
        let change = change.fetch_one(&db).await.unwrap();
        db.close().await;
        let accounts = accounts
            .into_iter()
            .map(|(name, off)| (name, off.unwrap_or_default()));
        let settings = fs::read_to_string(self.path().join("config/rustfin.toml")).unwrap();
        (accounts.collect(), change, settings)
    }

    /// Nothing of a restore is left over, whichever way it ended.
    fn is_tidy(&self) -> bool {
        !self.path().join("config/restore").exists()
    }
}

fn names(accounts: &[(&str, &str)]) -> Vec<(String, String)> {
    let texts = |(name, off): &(&str, &str)| ((*name).to_owned(), (*off).to_owned());
    accounts.iter().map(texts).collect()
}

/// Starts the server, which kills itself when it gets to this step. Returns whether it did: when it is
/// listening instead, the step was behind it already.
fn dies_at(dir: &Path, step: &str) -> bool {
    let mut command = rustfin(dir, free_port());
    command.env("KILL_RUSTFIN_AT", step);
    let mut process = command
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let log = BufReader::new(process.stderr.take().unwrap());
    let is_up = log
        .lines()
        .any(|line| line.unwrap().contains("is listening on"));
    let _ = process.kill();
    process.wait().unwrap();
    !is_up
}

// The threads, because these wait for the programs they start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_killed_at_any_step_changes_nothing_or_everything() {
    // Every step there is, from the source, so a new one can't be forgotten.
    let source = include_str!("../src/restore.rs");
    let steps: Vec<_> = source
        .split("step(\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    let ready = steps.iter().position(|step| *step == "ready").unwrap();
    assert!(ready > 1 && steps.len() > ready + 8, "{steps:?}");

    // One after the other would take long: each has a server of its own.
    let tests = steps.iter().enumerate().map(|(i, step)| {
        let step = (*step).to_owned();
        tokio::spawn(async move {
            let server = Changed::new();
            let dir = server.path();
            let before = server.state().await;
            let is_command = i <= ready;
            let mut command = rustfin(dir, 1);
            command
                .args(["restore", &server.backup])
                .stdin(Stdio::piped());
            command.stdout(Stdio::null()).stderr(Stdio::null());
            if is_command {
                command.env("KILL_RUSTFIN_AT", &step);
            }
            let mut process = command.spawn().unwrap();
            let _ = writeln!(process.stdin.take().unwrap(), "yes");
            assert_eq!(process.wait().unwrap().success(), !is_command, "{step}");
            if !is_command {
                assert!(dies_at(dir, &step), "never got to {step}");
                // And once more at the same place, unless that is behind it already.
                dies_at(dir, &step);
            }
            Server::start(dir).stop("-TERM");
            let after = server.state().await;
            assert!(server.is_tidy(), "{step}");
            if i < ready {
                assert!(after == before, "{step}: {after:?}");
                assert!(!dir.join("config/replaced").exists(), "{step}");
            } else {
                let (accounts, change, settings) = after;
                assert_eq!(
                    accounts,
                    names(&[("alex", ""), ("sam", "restore_review")]),
                    "{step}"
                );
                assert_eq!(change, before.1, "{step}: a restore is no change of access");
                assert!(settings.contains("one.example"), "{step}: {settings}");
                // The variable had it off when the backup was made.
                assert!(settings.contains("check = false"), "{step}: {settings}");
                // What was replaced is all there, and undoes it.
                run(dir, &["restore", "replaced"], "yes");
                Server::start(dir).stop("-TERM");
                let back = server.state().await;
                assert_eq!(back.0, before.0, "{step}");
                assert!(back.2.contains("two.example"), "{step}: {}", back.2);
            }
        })
    });
    for test in tests.collect::<Vec<_>>() {
        test.await.unwrap();
    }
}

/// Asks as alex, in a thread of its own, because the answer can take long.
fn ask_beside(server: &Server, token: &str, what: &str, body: &str) -> JoinHandle<String> {
    let head = format!(
        "{what} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = server.connect();
    std::thread::spawn(move || {
        stream.write_all(head.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    })
}

/// Only so that a fault fails instead of standing still.
fn wait_until(mut is_so: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(120);
    while !is_so() {
        assert!(Instant::now() < limit, "it never got there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A large backup takes long to unpack, and Docker kills a container that doesn't stop in time.
#[test]
fn a_stop_does_not_wait_until_a_backup_is_unpacked() {
    let changed = Changed::new();
    let config = changed.path().join("config");
    // It stands still there until the server stops.
    fs::write(config.join("hold-unpacking"), "").unwrap();
    let mut server = Server::start(changed.path());
    let answer = server.sign_in("alex", PASSWORD);
    let backup = &changed.backup;
    let body = format!(r#"{{"attempt":"0123456789abcdef","backup":"{backup}"}}"#);
    let asking = ask_beside(&server, token(&answer), "POST /v1/restore", &body);
    wait_until(|| config.join("restore").exists());
    server.signal("-TERM");
    wait_until(|| server.process.try_wait().unwrap().is_some());
    // It never says that the backup is damaged.
    let answer = asking.join().unwrap();
    assert!(answer.contains(" 503 "), "{answer}");
    let mut log = String::new();
    let rest = server.log.as_mut().unwrap();
    rest.read_to_string(&mut log).unwrap();
    assert!(!log.contains("failed") && !log.contains("damaged"), "{log}");
    assert!(changed.is_tidy());
}

/// Asks for a restart while a backup is being made, and lets the backup go on once the server waits for it.
/// `meanwhile` comes just before that.
fn restart_during_a_backup(dir: &Path, meanwhile: impl Fn(&Server)) -> (Server, String) {
    let config = dir.join("config");
    let mut server = Server::start(dir);
    assert!(recover_admin(dir, "alex", PASSWORD).status.success());
    let answer = server.sign_in("alex", PASSWORD);
    let alex = token(&answer);
    let hold = config.join("hold-backup");
    fs::write(&hold, "").unwrap();
    let asking = ask_beside(&server, alex, "POST /v1/backups", "");
    wait_until(|| config.join("making-backup/rustfin.db").exists());
    assert!(call(&server, alex, "POST /v1/restart", "").contains(" 204 "));
    let log = server.log.as_mut().unwrap();
    let mut lines = log.by_ref().lines().map(Result::unwrap);
    let next = lines.find(|line| line.contains("waiting until") || line.contains("is listening"));
    assert!(next.unwrap().contains("waiting until a backup is made"));
    // The request itself was cut off.
    assert_eq!(asking.join().unwrap(), "");
    meanwhile(&server);
    fs::remove_file(&hold).unwrap();
    let alex = alex.to_owned();
    (server, alex)
}

#[test]
fn a_backup_that_is_being_made_is_finished_before_a_restart() {
    let dir = TempDir::new().unwrap();
    let (mut server, alex) = restart_during_a_backup(dir.path(), |_| {});
    let alex = &*alex;
    server.wait_for_line("is listening on");
    let list = call(&server, alex, "GET /v1/backups", "");
    assert!(list.contains("rustfin-") && list.contains(".zip"), "{list}");
    let activity = call(&server, alex, "GET /v1/activity", "");
    assert!(activity.contains("backup_made"), "{activity}");
    assert!(!dir.path().join("config/making-backup").exists());
    server.stop("-TERM");
}

#[test]
fn a_stop_counts_also_after_a_restart_was_asked_for() {
    let dir = TempDir::new().unwrap();
    let (mut server, _) = restart_during_a_backup(dir.path(), |server| server.signal("-TERM"));
    let mut lines = server.log.as_mut().unwrap().lines().map(Result::unwrap);
    let again = lines.find(|line| line.contains("is listening"));
    assert_eq!(again, None, "it started again");
    assert_eq!(server.process.wait().unwrap().code(), Some(0));
    // The backup is there all the same.
    let list = run(dir.path(), &["backup", "list"], "");
    assert!(list.contains("rustfin-") && list.contains(".zip"), "{list}");
}

#[test]
fn a_start_removes_what_is_left_of_a_backup_that_was_cut_off() {
    let changed = Changed::new();
    let dir = changed.path();
    let cut_off = || {
        let mut command = rustfin(dir, 1);
        command.arg("backup").env("KILL_RUSTFIN_AT", "packed");
        assert!(!command.output().unwrap().status.success());
    };
    cut_off();
    let left = || {
        let backups = fs::read_dir(dir.join("config/backups")).unwrap();
        let names = backups.map(|file| file.unwrap().file_name().into_string().unwrap());
        let new = names.filter(|name| name.starts_with(".rustfin-") && name.ends_with(".new"));
        let work = dir.join("config/making-backup/rustfin.db");
        (new.count(), work.exists())
    };
    assert_eq!(left(), (1, true));
    // As if the command was still at it.
    let making = hold(dir, ".backup.lock");
    Server::start(dir).stop("-TERM");
    assert_eq!(left(), (1, true));
    drop(making);
    Server::start(dir).stop("-TERM");
    assert_eq!(left(), (0, false));
    assert!(dir.join("config/backups").join(&changed.backup).exists());

    // Also when the backup of another server takes this one's place.
    let other = Changed::new();
    let from = other.path().join("config/backups").join(&other.backup);
    fs::copy(from, dir.join("config/backups/other.zip")).unwrap();
    cut_off();
    assert_eq!(left(), (1, true));
    run(dir, &["restore", "other.zip"], "yes");
    Server::start(dir).stop("-TERM");
    assert_eq!(left(), (0, false));
}

#[tokio::test]
async fn a_restore_by_command_restarts_the_running_server() {
    let changed = Changed::new();
    let dir = changed.path();
    let mut server = Server::start(dir);
    let said = refused(&mut rustfin(dir, free_port()));
    assert!(said.contains("another server uses"), "{said}");
    let answer = server.sign_in("alex", PASSWORD);
    let list = run(dir, &["backup", "list"], "");
    assert!(list.contains(&changed.backup), "{list}");

    let before = changed.state().await;
    let said = run(dir, &["restore", &changed.backup], "no");
    assert!(
        said.contains("1: robin") && said.contains("Nothing was restored"),
        "{said}"
    );
    assert!(changed.is_tidy());
    assert!(changed.state().await == before);
    let (worked, said) = try_run(dir, &["restore", "../config/rustfin.db"], "yes");
    assert!(!worked && said.contains("no such backup"), "{said}");

    let process = server.process.id();
    let said = run(dir, &["restore", &changed.backup], "yes");
    assert!(
        said.contains("is ready") && !said.contains("recover-admin"),
        "{said}"
    );
    server.wait_for_line("the backup is restored");
    server.wait_for_line("is listening on");
    assert_eq!(server.process.id(), process);
    assert!(call(&server, token(&answer), "GET /v1/me", "").contains(" 401 "));
    let answer = server.sign_in("alex", PASSWORD);
    let waiting = call(&server, token(&answer), "GET /v1/restored-accounts", "");
    assert!(
        waiting.contains(r#""name":"sam""#) && waiting.contains(r#""removed_after_backup":true"#),
        "{waiting}"
    );
    server.stop("-TERM");
    for file in ["access-record.json", "rustfin.db", "replaced/rustfin.db"] {
        let mode = fs::metadata(dir.join("config").join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
    for file in fs::read_dir(dir.join("config/backups")).unwrap() {
        let file = file.unwrap();
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{:?}", file.file_name());
    }
}

/// A command holds this while it uses the database, and a server that restores waits for it.
fn hold(dir: &Path, name: &str) -> fs::File {
    let mut options = fs::OpenOptions::new();
    let options = options.create(true).append(true);
    let file = options.open(dir.join("config").join(name)).unwrap();
    file.lock().unwrap();
    file
}

/// The answer names this command, so people run it at once: before the swap, in the middle, or after it.
#[tokio::test]
async fn recover_admin_never_changes_the_data_that_a_restore_replaces() {
    let changed = Changed::new();
    let dir = changed.path();
    let mut server = Server::start(dir);
    let mut command = rustfin(dir, 1);
    command
        .args(["recover-admin", "alex"])
        .stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    // It asks for the password, and gets it when all is over.
    let mut early = command.spawn().unwrap();
    run(dir, &["restore", &changed.backup], "yes");
    let said = recover_admin(dir, "alex", "nine red kites over the hill");
    // Refused before the swap, or done after it. Never done and lost.
    let was_done = said.status.success();
    server.wait_for_line("the backup is restored");
    server.wait_for_line("is listening on");
    if was_done {
        server.sign_in("alex", "nine red kites over the hill");
    }
    let password = "three slow boats to the island";
    writeln!(early.stdin.take().unwrap(), "{password}").unwrap();
    assert!(early.wait().unwrap().success());
    let answer = server.sign_in("alex", password);
    let list = call(&server, token(&answer), "GET /v1/restored-accounts", "");
    assert!(
        list.contains(r#""name":"sam""#),
        "it is the restored data: {list}"
    );
    server.stop("-TERM");
}

#[tokio::test]
async fn the_swap_waits_for_whoever_uses_the_data_and_a_start_for_the_swap() {
    let changed = Changed::new();
    let dir = changed.path();
    run(dir, &["restore", &changed.backup], "yes");
    let in_use = hold(dir, ".database.lock");
    let mut server = rustfin(dir, free_port());
    let mut server = server
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut log = BufReader::new(server.stderr.take().unwrap()).lines();
    let mut wait_for = |text: &str| assert!(log.any(|line| line.unwrap().contains(text)), "{text}");
    wait_for("waiting for a rustfin command");
    // It can be stopped meanwhile, and goes on at the next start.
    let id = server.id().to_string();
    Command::new("kill").args(["-TERM", &id]).status().unwrap();
    assert!(server.wait().unwrap().success());
    let mut server = rustfin(dir, free_port());
    let mut server = server
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut log = BufReader::new(server.stderr.take().unwrap()).lines();
    let mut wait_for = |text: &str| assert!(log.any(|line| line.unwrap().contains(text)), "{text}");
    wait_for("waiting for a rustfin command");
    assert!(!dir.join("config/restore/old").exists());
    drop(in_use);
    wait_for("the backup is restored");
    wait_for("is listening on");
    server.kill().unwrap();
    server.wait().unwrap();

    // Another server on this folder is in the middle of it, so there is no database now.
    run(dir, &["restore", "replaced"], "yes");
    let swapping = hold(dir, ".restore.lock");
    let (database, away) = (dir.join("config/rustfin.db"), dir.join("away"));
    fs::rename(&database, &away).unwrap();
    let second = std::thread::spawn({
        let dir = dir.to_owned();
        move || Server::start(&dir).stop("-TERM")
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!database.exists(), "it made an empty one");
    fs::rename(&away, &database).unwrap();
    drop(swapping);
    second.join().unwrap();
    let accounts = changed.state().await.0;
    assert_eq!(accounts, names(&[("alex", ""), ("robin", "")]));
}
