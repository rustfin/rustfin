//! For tests: a server with a real database, a first admin (or none yet) and a clock that can be moved.

use std::{
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    panic::Location,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, Method, Request},
};
use serde_json::{Value, json};
use tokio::{
    sync::OnceCell,
    time::{sleep, timeout},
};
use tower::ServiceExt;

use crate::{
    accounts::{self, Role},
    api::App,
    convert::Conversions,
    db::random_id,
    ffmpeg::Ffmpeg,
    probe::{self, Audio, Tracks, Video},
    settings::{Http, Https, Settings},
    titles,
};

pub const ADMIN_PASSWORD: &str = "seven green lamps by the harbour";
/// Good enough for everyone but an admin.
pub const PASSWORD: &str = "soupy tractor";
pub const HOUSEHOLD_PASSWORD: &str = "yellow kettle drum";

/// The settings of a server with every folder in `folder`.
pub fn settings(folder: &Path, http: &Http) -> Settings {
    let folder = folder.to_str().unwrap().to_owned();
    let env = [
        ("HOME", folder.clone()),
        ("RUSTFIN_FOLDERS__CONFIG", folder),
    ];
    let env = env.map(|(name, value)| (name.to_owned(), value));
    let mut settings = Settings::load(None, env.into()).unwrap();
    settings.http = http.clone();
    settings
}

/// The program that the tests use, whatever else is on this machine.
pub fn ffmpeg() -> PathBuf {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ffmpeg/ffmpeg");
    assert!(
        program.exists(),
        "there is no FFmpeg for the tests in target/ffmpeg: run scripts/ffmpeg.sh first"
    );
    program
}

/// Far longer than it ever takes, so that a test that hangs says where.
#[track_caller]
pub fn until(mut is_so: impl AsyncFnMut() -> bool) -> impl Future<Output = ()> {
    let place = Location::caller();
    async move {
        let looks = async {
            while !is_so().await {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let in_time = timeout(Duration::from_secs(60), looks).await;
        assert!(in_time.is_ok(), "it never got there: {place}");
    }
}

/// A program that gives way to everything else, because some tests measure how long something takes.
pub fn with_low_priority(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("nice");
    command.args(["-n", "19"]).arg(program);
    command
}

/// Makes a film, or something else, from FFmpeg's own test patterns. `args`: see its manual.
pub fn run_ffmpeg(args: &[&str]) {
    let mut command = with_low_priority(&ffmpeg());
    command.args(["-nostdin", "-v", "error", "-y"]).args(args);
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {said}");
}

async fn find_ffmpeg(program: &Path) -> Arc<Ffmpeg> {
    let mut settings = settings(Path::new("/nowhere"), &Http::default());
    settings.ffmpeg_path = Some(program.to_owned());
    let found = Ffmpeg::find(&settings).await;
    assert_eq!(found.problem(), None);
    found.into()
}

/// The program that the tests use, checked once for all of them.
async fn found_ffmpeg() -> Arc<Ffmpeg> {
    static FOUND: OnceCell<Arc<Ffmpeg>> = OnceCell::const_new();
    FOUND
        .get_or_init(async || find_ffmpeg(&ffmpeg()).await)
        .await
        .clone()
}

/// What a look through a library finds in a file that a test made.
pub async fn look_into(path: &Path) -> Film<'static> {
    let film = std::fs::File::open(path).unwrap();
    let found = probe::look_into(&*found_ffmpeg().await, film, probe::LONGEST).await;
    let Ok(inside) = found.unwrap() else {
        panic!("ffprobe can't read {}", path.display());
    };
    Film {
        container: inside.container.leak(),
        duration_ms: inside.duration_ms,
        tracks: *inside.tracks,
        broken: None,
    }
}

pub struct TestServer {
    pub app: App,
    pub router: Router,
    settings: Settings,
    _folder: tempfile::TempDir,
    /// Not in the server's own folders, because no library can be there.
    media: tempfile::TempDir,
}

/// What ffprobe would find in a film. As it is made, every browser plays it.
pub struct Film<'a> {
    pub container: &'a str,
    pub duration_ms: Option<i64>,
    pub tracks: Tracks,
    pub broken: Option<&'a str>,
}

impl Default for Film<'_> {
    fn default() -> Self {
        let video = Video {
            codec: "h264".into(),
            profile: Some("High".into()),
            level: Some(41),
            width: 1920,
            height: 1080,
            pixel_format: Some("yuv420p".into()),
            ..Video::default()
        };
        let audio = Audio {
            index: 1,
            codec: "aac".into(),
            channels: 2,
            ..Audio::default()
        };
        Self {
            container: "mov,mp4,m4a,3gp,3g2,mj2",
            duration_ms: Some(6_000_000),
            tracks: Tracks {
                video: Some(video),
                audio: vec![audio],
                subtitles: Vec::new(),
            },
            broken: None,
        }
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A device that a household signed in, with the number its screen has.
#[derive(Clone)]
pub struct Tv {
    pub token: String,
    pub number: String,
}

impl Tv {
    fn read(token: &Value, me: &Value) -> Self {
        Self {
            token: token.as_str().unwrap().to_owned(),
            number: me["switch_number"].to_string(),
        }
    }

    /// What a route gets, for a test of what happens while it works.
    pub async fn guard<G: FromRequestParts<App>>(&self, server: &TestServer) -> G {
        let peer = SocketAddr::from(([192, 168, 77, 5], 40000));
        let request = Request::get("/")
            .header("authorization", format!("Bearer {}", self.token))
            .header("rustfin-switch-number", &self.number)
            .extension(ConnectInfo(peer));
        let mut parts = request.body(()).unwrap().into_parts().0;
        let guard = G::from_request_parts(&mut parts, &server.app).await;
        guard.ok().unwrap()
    }
}

/// What to send to prepare a restore, as a new attempt.
pub fn choice(backup: &str) -> Value {
    json!({"attempt": crate::db::random_id(), "backup": backup})
}

impl TestServer {
    /// With `alex`, an admin.
    pub async fn new() -> Self {
        Self::with(&Http::default()).await
    }

    pub async fn with(settings: &Http) -> Self {
        let server = Self::not_set_up(settings).await;
        server.recover("alex").await;
        server
    }

    /// With `alex`, and HTTPS as it is when nobody started the listener and the jobs.
    pub async fn with_https(https: &Https) -> Self {
        Self::with_both(&Http::default(), https).await
    }

    pub async fn with_both(http: &Http, https: &Https) -> Self {
        let server = Self::made_with(http, https).await;
        server.recover("alex").await;
        server
    }

    pub async fn not_set_up(settings: &Http) -> Self {
        Self::made_with(settings, &Https::default()).await
    }

    async fn made_with(http: &Http, https: &Https) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = self::settings(folder.path(), http);
        settings.https = https.clone();
        settings.folders.create().unwrap();
        let db = crate::db::open(folder.path()).await.unwrap();
        let app = App::new(&settings, db.clone(), Ffmpeg::none().into());
        Self {
            router: crate::http::router(db, app.clone(), Vec::new()),
            app,
            settings,
            _folder: folder,
            media: tempfile::tempdir().unwrap(),
        }
    }

    /// As `new`, with the FFmpeg of `scripts/ffmpeg.sh`. All others have none.
    pub async fn with_ffmpeg() -> Self {
        let mut server = Self::new().await;
        // Whatever this machine has, or tests would hang on its number of processors.
        server.settings.playback.conversions = Some(2);
        server.settings.playback.threads = 2;
        server.app.conversions = Arc::new(Conversions::new(&server.settings));
        server.use_ffmpeg(ffmpeg()).await;
        server
    }

    pub async fn use_ffmpeg(&mut self, program: PathBuf) {
        self.settings.ffmpeg_path = Some(program);
        let found = Ffmpeg::find(&self.settings).await;
        assert_eq!(found.problem(), None);
        self.app.ffmpeg = Arc::new(found);
        let (db, app) = (self.app.db.clone(), self.app.clone());
        self.router = crate::http::router(db, app, Vec::new());
    }

    /// Puts a shell script in the place of `ffmpeg` or `ffprobe`, for what happens while they work. In it `$film` is
    /// the path of the film, `$real` the real program, and `$home` the folder `programs`. What is in a file
    /// `version` there makes it another version.
    pub async fn use_script(&mut self, programs: &Path, name: &str, script: &str) {
        for name in ["ffmpeg", "ffprobe"] {
            let real = ffmpeg().with_file_name(name);
            std::os::unix::fs::symlink(real, programs.join(name)).unwrap();
        }
        let script = format!(
            "#!/bin/sh\nPATH=/usr/bin:/bin\nhome={}\nreal={}\n\
             case \"$1\" in -version|-filters|-encoders) \"$real\" \"$1\"; cat \"$home/version\"; exit 0;; esac\n\
             film=$(readlink /proc/$$/fd/0)\n{script}\n",
            programs.display(),
            ffmpeg().with_file_name(name).display()
        );
        std::fs::remove_file(programs.join(name)).unwrap();
        std::fs::write(programs.join(name), script).unwrap();
        let all = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(programs.join(name), all).unwrap();
        self.use_ffmpeg(programs.join("ffmpeg")).await;
    }

    /// Stops and starts again, as the program does, and so finishes a restore that was decided.
    pub async fn start_again(&mut self) {
        self.app.db.close().await;
        while crate::restore::finish(&self.settings).await.unwrap() {}
        let db = crate::db::open(&self.settings.folders.config).await;
        let db = db.unwrap();
        self.app = App::new(&self.settings, db.clone(), self.app.ffmpeg.clone());
        self.app.record.save(&db).await.unwrap();
        self.router = crate::http::router(db, self.app.clone(), Vec::new());
    }

    /// The settings of HTTPS. They count from `start_again` on.
    pub fn https(&mut self) -> &mut Https {
        &mut self.settings.https
    }

    /// Makes a backup and returns its name.
    pub async fn back_up(&self) -> String {
        let made = crate::backup::make(&self.app.db, &self.settings, self.app.clock.now());
        made.await.unwrap().name
    }

    pub fn backups(&self) -> std::path::PathBuf {
        self.settings.folders.backups()
    }

    pub fn config(&self) -> &Path {
        &self.settings.folders.config
    }

    /// What `rustfin recover-admin` does after it has asked.
    pub async fn recover(&self, name: &str) {
        let password = ADMIN_PASSWORD.into();
        let made = self.app.passwords.make(&password, name, Role::Admin);
        let password = made.await.unwrap();
        accounts::recover_admin(
            &self.app.db,
            self.config(),
            name,
            &password,
            self.app.clock.now(),
        )
        .await
        .unwrap();
    }

    /// From one device at home. The word before the path is the method, such as `GET /v1/me`.
    pub async fn ask(&self, token: &str, what: &str, body: Value) -> Answer {
        self.ask_with(what, body, &[("authorization", &format!("Bearer {token}"))])
            .await
    }

    pub async fn ask_with(&self, what: &str, body: Value, headers: &[(&str, &str)]) -> Answer {
        self.ask_from([192, 168, 77, 5], what, body, headers).await
    }

    pub async fn ask_from(
        &self,
        address: [u8; 4],
        what: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> Answer {
        let (method, path) = what.split_once(' ').unwrap();
        let mut request = Request::builder()
            .method(method.parse::<Method>().unwrap())
            .uri(path)
            .extension(ConnectInfo(SocketAddr::from((address, 40000))));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = if body.is_null() {
            Body::empty()
        } else {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        };
        let response = self.router.clone().oneshot(request.body(body).unwrap());
        let (parts, body) = response.await.unwrap().into_parts();
        let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or_default(),
        }
    }

    pub async fn sign_in(&self, name: &str, password: &str) -> String {
        let sent = json!({"name": name, "password": password});
        let answer = self.ask_with("POST /v1/tokens", sent, &[]).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.body["token"].as_str().unwrap().to_owned()
    }

    /// Signs alex in.
    pub async fn admin(&self) -> String {
        self.sign_in("alex", ADMIN_PASSWORD).await
    }

    /// The warnings without their messages, and without the ones that a test server always has.
    pub async fn warnings(&self, admin: &str) -> Vec<Value> {
        let answer = self.ask(admin, "GET /v1/warnings", Value::Null).await;
        assert_eq!(answer.status, 200);
        let mut warnings = answer.body.as_array().unwrap().clone();
        for warning in &mut warnings {
            let message = warning.as_object_mut().unwrap().remove("message");
            assert!(message.unwrap().as_str().unwrap().ends_with('.'));
        }
        let on_same_disk = json!({"kind": "backups_on_same_disk"});
        assert!(warnings.contains(&on_same_disk));
        warnings.retain(|warning| *warning != on_same_disk);
        if self.app.ffmpeg.problem().is_some() {
            let no_ffmpeg = json!({"kind": "ffmpeg_missing", "problem": "not_found"});
            assert!(warnings.contains(&no_ffmpeg));
            warnings.retain(|warning| *warning != no_ffmpeg);
        }
        warnings
    }

    /// And without the one about the copy of the access record, which nothing keeps up to date here.
    pub async fn other_warnings(&self, admin: &str) -> Vec<Value> {
        let mut warnings = self.warnings(admin).await;
        warnings.retain(|warning| warning["kind"] != "copy_is_behind");
        warnings
    }

    /// Adds an account and returns its ID. An admin gets the admin password.
    pub async fn add(&self, admin: &str, name: &str, role: &str) -> String {
        let password = if role == "admin" {
            ADMIN_PASSWORD
        } else {
            PASSWORD
        };
        let new = json!({"name": name, "role": role, "password": password});
        let answer = self.ask(admin, "POST /v1/accounts", new).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        answer.body["id"].as_str().unwrap().to_owned()
    }

    /// Adds a library for films with an empty folder of its own.
    pub async fn add_library(&self, admin: &str, name: &str) -> String {
        let folder = self.media().join(random_id());
        std::fs::create_dir(&folder).unwrap();
        let new = json!({"name": name, "kind": "films", "folders": [folder]});
        let answer = self.ask(admin, "POST /v1/libraries", new).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        answer.body["id"].as_str().unwrap().to_owned()
    }

    /// Where the folders of libraries are, as they really are.
    pub fn media(&self) -> PathBuf {
        self.media.path().canonicalize().unwrap()
    }

    /// The first folder of a library.
    pub async fn folder_of(&self, library: &str) -> PathBuf {
        let folder = "SELECT path FROM library_folders WHERE library_id = ? ORDER BY path";
        let folder: String = sqlx::query_scalar(folder)
            .bind(library)
            .fetch_one(&self.app.db)
            .await
            .unwrap();
        folder.into()
    }

    /// Adds a film that every browser plays, with `file` as what is in its file. Its ID is its name.
    pub async fn add_title(&self, library: &str, name: &str, rating: Option<u8>, file: &[u8]) {
        self.add_film(library, name, rating, file, Film::default())
            .await;
    }

    /// The same, with something else in its file as ffprobe sees it. In the database as a look through the
    /// library leaves it. Its file's ID is its name too, and its path `<folder>/<name>.mp4`.
    pub async fn add_film(
        &self,
        library: &str,
        name: &str,
        rating: Option<u8>,
        file: &[u8],
        film: Film<'_>,
    ) {
        let folder = self.folder_of(library).await;
        let path = folder.join(format!("{name}.mp4"));
        std::fs::write(&path, file).unwrap();
        let now = self.app.clock.now();
        sqlx::query(
            "INSERT INTO titles (id, library_id, name, sort_name, search_name, age_rating, key, added_at)
             VALUES (?1, ?2, ?1, ?3, ?4, ?5, ?4, ?6)",
        )
        .bind(name)
        .bind(library)
        .bind(titles::sort_name(name, None))
        .bind(titles::fold(name))
        .bind(rating)
        .bind(now)
        .execute(&self.app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO files (id, title_id, library_id, folder, path, size, modified_at, fingerprint,
                 container, duration_ms, tracks, broken, name, key, known_key)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?1, ?7, ?8, ?9, ?10, ?1, ?11, ?11)",
        )
        .bind(name)
        .bind(library)
        .bind(folder.to_str())
        .bind(path.to_str())
        .bind(file.len() as i64)
        .bind(now)
        .bind(film.container)
        .bind(film.duration_ms)
        .bind(serde_json::to_string(&film.tracks).unwrap())
        .bind(film.broken)
        .bind(titles::fold(name))
        .execute(&self.app.db)
        .await
        .unwrap();
    }

    /// Adds a series without episodes. Its ID is its name.
    pub async fn add_series(&self, library: &str, name: &str, rating: Option<u8>) {
        sqlx::query(
            "INSERT INTO titles (id, library_id, kind, name, sort_name, search_name, age_rating, key, added_at)
             VALUES (?1, ?2, 'series', ?1, ?3, ?4, ?5, ?4, ?6)",
        )
        .bind(name)
        .bind(library)
        .bind(titles::sort_name(name, None))
        .bind(titles::fold(name))
        .bind(rating)
        .bind(self.app.clock.now())
        .execute(&self.app.db)
        .await
        .unwrap();
    }

    /// Adds an episode of 100 minutes to a series, and its season. `place`: the season, and the first and the last
    /// episode in its file. None: a video whose name says no episode.
    pub async fn add_episode(&self, series: &str, id: &str, place: Option<(i64, i64, i64)>) {
        let library = "SELECT library_id FROM titles WHERE id = ?";
        let library: String = sqlx::query_scalar(library)
            .bind(series)
            .fetch_one(&self.app.db)
            .await
            .unwrap();
        self.add_title(&library, id, None, b"film").await;
        let season = place.map(|(season, ..)| season);
        let set = "UPDATE titles SET kind = 'episode', series_id = ?, season = ?, episode = ?, last_episode = ? WHERE id = ?";
        sqlx::query(set)
            .bind(series)
            .bind(season)
            .bind(place.map(|(_, first, _)| first))
            .bind(place.map(|(.., last)| last))
            .bind(id)
            .execute(&self.app.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT OR IGNORE INTO titles (id, library_id, kind, series_id, season, name, sort_name, search_name, key, added_at)
             VALUES (?1 || '-' || ifnull(?2, 'other'), ?3, 'season', ?1, ?2, '', '', '', '', 1)",
        )
        .bind(series)
        .bind(season)
        .bind(&library)
        .execute(&self.app.db)
        .await
        .unwrap();
    }

    /// Makes an API key for whoever `token` belongs to, and returns it with its ID.
    pub async fn add_key(&self, token: &str) -> (String, String) {
        let new = json!({"name": "a script"});
        let answer = self.ask(token, "POST /v1/me/api-keys", new).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        let text = |name: &str| answer.body[name].as_str().unwrap().to_owned();
        (text("token"), text("id"))
    }

    /// Adds a household called `name` and returns its ID.
    pub async fn add_household(&self, admin: &str, name: &str) -> String {
        let new = json!({"name": name, "password": HOUSEHOLD_PASSWORD});
        let answer = self.ask(admin, "POST /v1/households", new).await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        answer.body["id"].as_str().unwrap().to_owned()
    }

    /// Changes an account, which has to work.
    pub async fn change(&self, admin: &str, account: &str, new: Value) {
        let what = format!("PATCH /v1/accounts/{account}");
        let answer = self.ask(admin, &what, new).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
    }

    /// Signs a device in with a household. It shows the picker.
    pub async fn tv(&self, household: &str) -> Tv {
        let sent = json!({"name": household, "password": HOUSEHOLD_PASSWORD});
        let answer = self.ask_with("POST /v1/tokens", sent, &[]).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["account"], Value::Null);
        Tv::read(&answer.body["token"], &answer.body)
    }

    pub async fn ask_tv(&self, tv: &Tv, what: &str, body: Value) -> Answer {
        let token = format!("Bearer {}", tv.token);
        let headers = [
            ("authorization", &*token),
            ("rustfin-switch-number", &tv.number),
        ];
        self.ask_with(what, body, &headers).await
    }

    /// Opens a profile (`to` is its ID) or goes back to the picker (`to` is empty). When it works, the
    /// device has its new token and number.
    pub async fn switch(&self, tv: &mut Tv, to: &str, body: Value) -> Answer {
        let what = if to.is_empty() {
            "POST /v1/profiles/leave".to_owned()
        } else {
            format!("POST /v1/profiles/{to}/open")
        };
        let answer = self.ask_tv(tv, &what, body).await;
        if answer.status == 200 {
            *tv = Tv::read(&answer.body["token"], &answer.body);
        }
        answer
    }

    /// Who is watching. Empty: nobody. As a screen that has just loaded asks it.
    pub async fn watching(&self, tv: &mut Tv) -> String {
        let answer = self.ask(&tv.token, "GET /v1/me", Value::Null).await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        tv.number = answer.body["switch_number"].to_string();
        let name = answer.body["account"]["name"].as_str();
        name.unwrap_or_default().to_owned()
    }
}
