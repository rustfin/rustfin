//! Libraries: adding, changing and removing them, their folders, and choosing a folder on the server.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection, types};
use tokio::task::spawn_blocking;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{Change, clean_name, wrong_input},
    activity::What,
    api::{
        ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors,
        QueryErrors,
    },
    db, jobs, pictures,
    scan::{self, Look, ask_disk},
    sessions::{Admin, ConfirmedAdmin, OrKey, SignedIn},
    tmdb,
};

const MOST_FOLDERS: usize = 20;
/// How many folders one answer of `listServerFolders` has at most.
const MOST_SHOWN: usize = 1000;
/// How long someone waits for a disk before the list of folders opens at `/`.
const LONGEST_LOOK: Duration = Duration::from_secs(3);

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, add))
        .routes(routes!(details))
        .routes(routes!(change, remove))
        .routes(routes!(look))
        .routes(routes!(confirm_folder))
        .routes(routes!(empty_folder))
        .routes(routes!(server_folders))
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = LibraryKind)]
pub enum Kind {
    Films,
    Series,
}

#[derive(FromRow, Serialize, ToSchema)]
struct Library {
    id: String,
    name: String,
    kind: Kind,
}

/// The libraries you reach.
#[utoipa::path(
    get,
    path = "/libraries",
    operation_id = "listLibraries",
    responses((status = 200, description = "The libraries, by name", body = Vec<Library>), GuardErrors, CommonErrors)
)]
async fn list(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
) -> Result<Json<Vec<Library>>, Failure> {
    let libraries = sqlx::query_as(
        "SELECT id, name, kind FROM libraries WHERE id IN (SELECT value FROM json_each(?))
         ORDER BY name, id",
    )
    .bind(types::Json(&by.account.libraries))
    .fetch_all(&app.db)
    .await?;
    Ok(Json(libraries))
}

/// How the server gets on with a library.
#[derive(FromRow, Serialize, ToSchema)]
struct LibraryDetails {
    id: String,
    name: String,
    kind: Kind,
    #[sqlx(skip)]
    folders: Vec<LibraryFolder>,
    /// How many films people can see in it.
    films: i64,
    /// How many series, and how many episodes and other videos in them.
    series: i64,
    episodes: i64,
    /// How many of the films and series TMDB was asked about and gave no information.
    unmatched: i64,
    /// How many files the server can't read.
    broken: i64,
    /// None: it isn't being looked through right now.
    #[sqlx(skip)]
    looking: Option<Look>,
    /// When the last look ended, in milliseconds since 1970. None: there was none yet.
    looked_at: Option<i64>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct LibraryFolder {
    path: String,
    state: FolderState,
    /// How many files of films and episodes are in it, as of the last look.
    files: i64,
}

#[derive(Clone, Copy, Debug, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
enum FolderState {
    Ready,
    /// At the last look it couldn't be read, or it was suddenly empty. What was in it stays as it was. If it
    /// really is empty, say so with `confirmEmptyFolder`.
    Offline,
    /// It came with a backup, and this machine didn't have it before. Nothing in it is read until an admin
    /// confirms it with `confirmFolder`.
    NotConfirmed,
}

/// Every library with its folders, and how the server gets on with it. For admins.
#[utoipa::path(
    get,
    path = "/libraries/details",
    operation_id = "listLibraryDetails",
    responses((status = 200, description = "The libraries, by name", body = Vec<LibraryDetails>), GuardErrors, CommonErrors)
)]
async fn details(_by: Admin, State(app): State<App>) -> Result<Json<Vec<LibraryDetails>>, Failure> {
    let mut db = app.db.begin().await?;
    let mut all: Vec<LibraryDetails> = sqlx::query_as(
        "SELECT id, name, kind, looked_at,
             (SELECT count(*) FROM titles WHERE library_id = l.id AND missing_since IS NULL AND kind = 'film') AS films,
             (SELECT count(*) FROM titles WHERE library_id = l.id AND missing_since IS NULL AND kind = 'series') AS series,
             (SELECT count(*) FROM titles WHERE library_id = l.id AND missing_since IS NULL AND kind = 'episode') AS episodes,
             (SELECT count(*) FROM titles WHERE library_id = l.id AND missing_since IS NULL AND series_id IS NULL
                 AND match <> 'matched' AND tmdb_at IS NOT NULL) AS unmatched,
             (SELECT count(*) FROM files WHERE library_id = l.id AND missing_since IS NULL
                 AND broken IS NOT NULL) AS broken
         FROM libraries l ORDER BY name, id",
    )
    .fetch_all(&mut *db)
    .await?;
    let looking = app.looking.lock().expect("no panic while locked").clone();
    for library in &mut all {
        let folders = sqlx::query_as(
            "SELECT path, iif(NOT confirmed, 'not_confirmed', iif(offline_since IS NULL, 'ready', 'offline')) AS state,
                 (SELECT count(*) FROM files WHERE library_id = ?1 AND folder = f.path
                      AND missing_since IS NULL) AS files
             FROM library_folders f WHERE library_id = ?1 ORDER BY path",
        );
        library.folders = folders.bind(&library.id).fetch_all(&mut *db).await?;
        library.looking = looking.get(&library.id).copied();
    }
    Ok(Json(all))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewLibrary {
    #[schema(min_length = 1, max_length = 64)]
    name: String,
    kind: Kind,
    /// Full paths of folders on the server, such as `/media/films`. The server only reads them.
    #[schema(min_items = 1, max_items = 20)]
    folders: Vec<String>,
}

/// Add a library, and look for films or series in its folders. For admins, after their own password.
///
/// When a folder is refused, `names` says which. A link is followed once, now: the library has the folder it
/// leads to.
#[utoipa::path(
    post,
    path = "/libraries",
    operation_id = "addLibrary",
    request_body = NewLibrary,
    responses(
        (status = 201, description = "The new library", body = Library),
        (status = 409, description = "A folder is inside or around one of another library, or one named here", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(new): Input<NewLibrary>,
) -> Result<(StatusCode, Json<Library>), Failure> {
    let library = Library {
        id: db::random_id(),
        name: clean_name(&new.name)?,
        kind: new.kind,
    };
    let folders = check_folders(&app, new.folders, HashSet::new()).await?;
    let mut change = Change::start(&app, &by).await?;
    sqlx::query("INSERT INTO libraries (id, name, kind) VALUES (?, ?, ?)")
        .bind(&library.id)
        .bind(&library.name)
        .bind(library.kind)
        .execute(&mut **change)
        .await?;
    set_folders(&mut change, &library.id, &folders, &HashSet::new()).await?;
    jobs::want(&mut **change, scan::JOB).await?;
    let about = (&*library.id, &*library.name);
    change.save(What::LibraryAdded, about).await?;
    app.jobs.start_wanted(scan::JOB);
    app.live.libraries_changed();
    Ok((StatusCode::CREATED, Json(library)))
}

/// What to change. Everything left out stays as it is.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct LibraryChange {
    #[schema(min_length = 1, max_length = 64)]
    name: Option<String>,
    /// All of them, not only new ones. Those that the library has already stay as they are: `confirmFolder`
    /// confirms one that isn't confirmed.
    #[schema(min_items = 1, max_items = 20)]
    folders: Option<Vec<String>>,
}

/// Change the name or the folders of a library. With folders, the server looks through it again. For admins,
/// after their own password.
///
/// A film or an episode that is only in a folder that is taken out disappears. If that folder comes back within 90
/// days, so does the film, with what is known about it.
#[utoipa::path(
    patch,
    path = "/libraries/{id}",
    operation_id = "changeLibrary",
    params(("id" = String, Path)),
    request_body = LibraryChange,
    responses(
        (status = 200, description = "The library as it is now", body = Library),
        (status = 404, description = "No such library", body = ApiError),
        (status = 409, description = "A folder is inside or around one of another library, or one named here", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn change(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
    Input(new): Input<LibraryChange>,
) -> Result<Json<Library>, Failure> {
    name_of(&mut *app.db.acquire().await?, &id).await?;
    let name = new.name.as_deref().map(clean_name).transpose()?;
    // One that is offline or not confirmed must not stand in the way of another change.
    let known: Vec<String> =
        sqlx::query_scalar("SELECT path FROM library_folders WHERE library_id = ?")
            .bind(&id)
            .fetch_all(&app.db)
            .await?;
    let known: HashSet<String> = known.into_iter().collect();
    let folders = match new.folders {
        Some(folders) => Some(check_folders(&app, folders, known.clone()).await?),
        None => None,
    };
    let mut change = Change::start(&app, &by).await?;
    let library = sqlx::query_as(
        "UPDATE libraries SET name = coalesce(?, name) WHERE id = ? RETURNING id, name, kind",
    );
    let library = library.bind(&name).bind(&id);
    let library: Option<Library> = library.fetch_optional(&mut **change).await?;
    let library = library.ok_or_else(no_library)?;
    if let Some(folders) = &folders {
        set_folders(&mut change, &id, folders, &known).await?;
        let now = app.clock.now();
        sqlx::query(
            "UPDATE files SET missing_since = ?1 WHERE library_id = ?2 AND missing_since IS NULL
                 AND folder NOT IN (SELECT path FROM library_folders WHERE library_id = ?2)",
        )
        .bind(now)
        .bind(&id)
        .execute(&mut **change)
        .await?;
        scan::group(&mut change, &id, &HashMap::new(), now).await?;
        jobs::want(&mut **change, scan::JOB).await?;
    }
    change
        .save(What::LibraryChanged, (&id, &library.name))
        .await?;
    if folders.is_some() {
        for job in [scan::JOB, tmdb::JOB, pictures::JOB] {
            app.jobs.start_wanted(job);
        }
        app.live.titles_changed();
    }
    app.live.libraries_changed();
    Ok(Json(library))
}

/// Remove a library, for everyone. Its files stay where they are. For admins, after their own password.
#[utoipa::path(
    delete,
    path = "/libraries/{id}",
    operation_id = "removeLibrary",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "No such library", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name = name_of(&mut change, &id).await?;
    sqlx::query("DELETE FROM libraries WHERE id = ?")
        .bind(&id)
        .execute(&mut **change)
        .await?;
    change.save(What::LibraryRemoved, (&id, &name)).await?;
    app.live.libraries_changed();
    app.live.titles_changed();
    Ok(StatusCode::NO_CONTENT)
}

/// Look for new, changed and missing films and episodes. For admins.
///
/// The server also does this every hour. It looks through all libraries, one after another, and one that
/// hasn't changed takes a moment. When an admin asks, it also tries the files again that FFmpeg couldn't
/// read.
#[utoipa::path(
    post,
    path = "/libraries/{id}/look",
    operation_id = "lookThroughLibrary",
    params(("id" = String, Path)),
    responses(
        (status = 202, description = "It begins, or it goes on and begins once more after that"),
        (status = 404, description = "No such library", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn look(_by: Admin, State(app): State<App>, Id(id): Id) -> Result<StatusCode, Failure> {
    let mut db = db::change(&app.db).await?;
    name_of(&mut db, &id).await?;
    sqlx::query("UPDATE files SET broken_by = NULL WHERE broken_by IS NOT NULL")
        .execute(&mut *db)
        .await?;
    jobs::want(&mut *db, scan::JOB).await?;
    db.commit().await?;
    app.jobs.start_wanted(scan::JOB);
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct FolderOfLibrary {
    /// As `listLibraryDetails` has it.
    path: String,
}

/// Let the server read a folder that came with a backup, and look for films or series in it. For admins, after their
/// own password.
///
/// A backup can come from anyone, and name any folder on this machine. So look at the path before you confirm it.
#[utoipa::path(
    post,
    path = "/libraries/{id}/confirm-folder",
    operation_id = "confirmFolder",
    params(("id" = String, Path)),
    request_body = FolderOfLibrary,
    responses(
        (status = 204, description = "Confirmed"),
        (status = 404, description = "No such library, or it has no such folder", body = ApiError),
        (status = 409, description = "The folder is confirmed already, or it is inside or around another one of a library", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn confirm_folder(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
    Input(folder): Input<FolderOfLibrary>,
) -> Result<StatusCode, Failure> {
    let path = folder.path;
    not_confirmed(&mut *app.db.acquire().await?, &id, &path).await?;
    let real = check_folders(&app, vec![path.clone()], HashSet::new()).await?;
    if real != [&*path] {
        // It was no link when it was added, so nobody has seen where this leads.
        let message = "This folder is a link to another place now. Take it out of the library, and add the folder it leads to.";
        return Err(wrong_input(message).names(vec![path]));
    }
    let mut change = Change::start(&app, &by).await?;
    let name = name_of(&mut change, &id).await?;
    not_confirmed(&mut change, &id, &path).await?;
    let own: Vec<String> =
        sqlx::query_scalar("SELECT path FROM library_folders WHERE library_id = ? AND path <> ?")
            .bind(&id)
            .bind(&path)
            .fetch_all(&mut **change)
            .await?;
    let others = folders_of_others(&mut change, &id).await?;
    refuse_overlap(&path, &own, &others)?;
    sqlx::query("UPDATE library_folders SET confirmed = 1 WHERE library_id = ? AND path = ?")
        .bind(&id)
        .bind(&path)
        .execute(&mut **change)
        .await?;
    jobs::want(&mut **change, scan::JOB).await?;
    change.save(What::LibraryChanged, (&id, &name)).await?;
    app.jobs.start_wanted(scan::JOB);
    app.live.libraries_changed();
    app.live.titles_changed();
    Ok(StatusCode::NO_CONTENT)
}

/// An error unless this library has this folder and nobody confirmed it.
async fn not_confirmed(
    db: &mut SqliteConnection,
    library: &str,
    path: &str,
) -> Result<(), Failure> {
    let query = "SELECT confirmed FROM library_folders WHERE library_id = ? AND path = ?";
    let is_confirmed = sqlx::query_scalar(query).bind(library).bind(path);
    if is_confirmed
        .fetch_optional(db)
        .await?
        .ok_or_else(no_folder)?
    {
        let message = "This folder is confirmed already. Load this again.";
        return Err(Failure::from(ErrorCode::Conflict).message(message));
    }
    Ok(())
}

fn no_folder() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such folder in this library.")
}

/// Say that a folder that counts as offline really is empty: its films or episodes are gone. For admins, after their
/// own password.
///
/// A folder that is suddenly empty is most often a disk that isn't there, so the server never decides this by
/// itself. If they come back within 90 days, what is known about them is still there.
#[utoipa::path(
    post,
    path = "/libraries/{id}/empty-folder",
    operation_id = "confirmEmptyFolder",
    params(("id" = String, Path)),
    request_body = FolderOfLibrary,
    responses(
        (status = 204, description = "What was in it is gone"),
        (status = 404, description = "No such library, or it has no such folder", body = ApiError),
        (status = 409, description = "The folder isn't offline", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn empty_folder(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
    Input(folder): Input<FolderOfLibrary>,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name = name_of(&mut change, &id).await?;
    let is_offline: Option<bool> = sqlx::query_scalar(
        "SELECT offline_since IS NOT NULL FROM library_folders WHERE library_id = ? AND path = ?",
    )
    .bind(&id)
    .bind(&folder.path)
    .fetch_optional(&mut **change)
    .await?;
    match is_offline {
        None => return Err(no_folder()),
        Some(false) => {
            return Err(Failure::from(ErrorCode::Conflict).message(
                "This folder isn't offline, so there is nothing to confirm. Load this again.",
            ));
        }
        Some(true) => {}
    }
    let now = app.clock.now();
    sqlx::query(
        "UPDATE files SET missing_since = ?
         WHERE library_id = ? AND folder = ? AND missing_since IS NULL",
    )
    .bind(now)
    .bind(&id)
    .bind(&folder.path)
    .execute(&mut **change)
    .await?;
    sqlx::query(
        "UPDATE library_folders SET offline_since = NULL WHERE library_id = ? AND path = ?",
    )
    .bind(&id)
    .bind(&folder.path)
    .execute(&mut **change)
    .await?;
    scan::group(&mut change, &id, &HashMap::new(), now).await?;
    change.save(What::LibraryChanged, (&id, &name)).await?;
    for job in [tmdb::JOB, pictures::JOB] {
        app.jobs.start_wanted(job);
    }
    app.live.libraries_changed();
    app.live.titles_changed();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct Where {
    /// The full path of a folder. Without it: the one around the folder of the newest library, because others are most
    /// often beside it, or `/` when there is none that can be read right now.
    path: Option<String>,
}

/// A folder on the server and the folders in it.
#[derive(Serialize, ToSchema)]
struct ServerFolder {
    /// With every link followed.
    path: String,
    /// The folder around it. None: this is `/`.
    parent: Option<String>,
    /// The names of the folders in it, sorted, at most 1,000. Without hidden ones, and in `/` without those of the
    /// system, such as `etc`. Whoever knows the path of one can still use it.
    folders: Vec<String>,
    /// False: the server may not look inside.
    is_readable: bool,
}

/// The folders on the server, one level at a time, for choosing those of a library. For admins, after their
/// own password.
#[utoipa::path(
    get,
    path = "/server-folders",
    operation_id = "listServerFolders",
    params(Where),
    responses(
        (status = 200, description = "The folder", body = ServerFolder),
        (status = 404, description = "No such folder on the server, or the server may not see it", body = ApiError),
        (status = 422, description = "`path` is not a full path", body = ApiError),
        GuardErrors,
        QueryErrors,
        CommonErrors,
    )
)]
async fn server_folders(
    _by: ConfirmedAdmin,
    State(app): State<App>,
    Query(wanted): Query<Where>,
) -> Result<Json<ServerFolder>, Failure> {
    if wanted.path.is_none()
        && let Some(folder) = beside_the_others(&app).await?
    {
        return Ok(Json(folder));
    }
    let path = PathBuf::from(wanted.path.unwrap_or_else(|| "/".to_owned()));
    if !path.is_absolute() {
        return Err(wrong_input(NOT_FULL));
    }
    let read = spawn_blocking(move || read_folder(&path)).await;
    let folder = read.map_err(|_| Failure::from(ErrorCode::InternalServerError))?;
    folder.map(Json).ok_or_else(|| {
        Failure::from(ErrorCode::NotFound)
            .message("There is no such folder on the server, or the server may not see it.")
    })
}

/// The folder around that of the newest library. None: there is no library, or that can't be read right now.
async fn beside_the_others(app: &App) -> sqlx::Result<Option<ServerFolder>> {
    let newest: Option<String> = sqlx::query_scalar(
        "SELECT f.path FROM library_folders f JOIN libraries l ON l.id = f.library_id
         WHERE f.confirmed AND f.offline_since IS NULL ORDER BY l.rowid DESC, f.path LIMIT 1",
    )
    .fetch_optional(&app.db)
    .await?;
    let Some(newest) = newest else {
        return Ok(None);
    };
    let around = Path::new(&newest).parent().map(Path::to_owned);
    // A disk that went away since must not keep the list from opening.
    let read = || spawn_blocking(move || read_folder(&around?));
    let folder = ask_disk(&newest, LONGEST_LOOK, read).await;
    let folder = folder.and_then(Result::ok).flatten();
    Ok(folder.filter(|folder| folder.is_readable))
}

fn read_folder(path: &Path) -> Option<ServerFolder> {
    let path = path.canonicalize().ok().filter(|path| path.is_dir())?;
    let entries = fs::read_dir(&path);
    let is_readable = entries.is_ok();
    // Asks only where a link leads: looking at anything else could wait for a disk that is off.
    let is_folder = |entry: &fs::DirEntry| match entry.file_type() {
        Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
        Ok(kind) => kind.is_dir(),
        Err(_) => false,
    };
    let entries = entries.into_iter().flatten().flatten();
    let names = entries.filter(is_folder).map(|entry| entry.file_name());
    // One that isn't UTF-8 can't be sent, or kept.
    let mut folders: Vec<String> = names.filter_map(|name| name.into_string().ok()).collect();
    let is_top = path.parent().is_none();
    folders.retain(|name| !(name.starts_with('.') || is_top && is_of_system(name)));
    folders.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    folders.truncate(MOST_SHOWN);
    Some(ServerFolder {
        parent: path.parent().and_then(Path::to_str).map(str::to_owned),
        path: path.to_str()?.to_owned(),
        folders,
        is_readable,
    })
}

/// Nobody keeps films or series in these, and they would hide the few that count. Not `run`: some desktops put disks there.
fn is_of_system(name: &str) -> bool {
    #[rustfmt::skip]
    const THEIRS: [&str; 17] = [
        "bin", "boot", "cdrom", "dev", "etc", "lib", "lib32", "lib64", "libx32", "lost+found", "nix", "proc", "sbin",
        "snap", "sys", "tmp", "usr",
    ];
    THEIRS.contains(&name.trim_end_matches(".usr-is-merged"))
}

const NOT_FULL: &str = "Use the full path of a folder, which starts with /.";

/// The folders as they really are, if they can be a library's. Waits for disks, so never inside a change.
/// `known` are used as they are.
async fn check_folders(
    app: &App,
    typed: Vec<String>,
    known: HashSet<String>,
) -> Result<Vec<String>, Failure> {
    if !(1..=MOST_FOLDERS).contains(&typed.len()) {
        return Err(wrong_input("A library has 1 to 20 folders."));
    }
    let own = app.restores.settings.folders.own();
    let check = move || {
        let folders = typed.into_iter().map(|path| {
            if known.contains(&path) {
                return Ok(path);
            }
            check_folder(&path, &own).map_err(|message| wrong_input(message).names(vec![path]))
        });
        folders.collect()
    };
    let checked = spawn_blocking(check).await;
    checked.unwrap_or_else(|_| Err(ErrorCode::InternalServerError.into()))
}

fn check_folder(path: &str, own: &[PathBuf]) -> Result<String, &'static str> {
    const CANT_READ: &str = "The server can't read this folder. Let the server's user read it and everything in it, or choose another one.";
    if !Path::new(path).is_absolute() {
        return Err(NOT_FULL);
    }
    let real = Path::new(path)
        .canonicalize()
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidInput => {
                "There is no such folder on the server. In Docker, only folders that were attached to the container are there."
            }
            _ => CANT_READ,
        })?;
    if !real.is_dir() {
        return Err("This is a file. Choose the folder it is in.");
    }
    if real.parent().is_none() {
        return Err("This is the whole server. Choose the folder that your films are in.");
    }
    if own.iter().any(|own| real.starts_with(own)) {
        return Err("The server keeps its own data in this folder. Choose another one.");
    }
    fs::read_dir(&real).map_err(|_| CANT_READ)?;
    let real = real.to_str();
    real.map(str::to_owned).ok_or(
        "The name of this folder has signs that the server can't keep. Give it another name.",
    )
}

/// Gives a library exactly these folders, and none that another one has a part of. Those it has stay as they are.
/// `known` are the ones that nobody looked at now, because the library had them.
async fn set_folders(
    db: &mut SqliteConnection,
    library: &str,
    folders: &[String],
    known: &HashSet<String>,
) -> Result<(), Failure> {
    let others = folders_of_others(db, library).await?;
    for (at, folder) in folders.iter().enumerate() {
        refuse_overlap(folder, &folders[..at], &others)?;
    }
    for query in [
        "DELETE FROM library_folders
         WHERE library_id = ?1 AND path NOT IN (SELECT value FROM json_each(?2))",
        // One that is known and was taken out a moment ago comes back without a yes to it.
        // The `WHERE` is for SQLite, which would take the conflict for a join.
        "INSERT INTO library_folders (library_id, path, confirmed)
         SELECT ?1, value, value NOT IN (SELECT value FROM json_each(?3)) FROM json_each(?2)
         WHERE true ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(query)
            .bind(library)
            .bind(types::Json(folders))
            .bind(types::Json(known))
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

async fn folders_of_others(db: &mut SqliteConnection, library: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT path FROM library_folders WHERE library_id <> ?")
        .bind(library)
        .fetch_all(db)
        .await
}

/// `own`: the folders of the same library beside this one.
fn refuse_overlap(folder: &str, own: &[String], others: &[String]) -> Result<(), Failure> {
    let overlaps = |other: &String| {
        Path::new(folder).starts_with(other) || Path::new(other).starts_with(folder)
    };
    let message = if own.iter().any(overlaps) {
        "This folder is named twice, or it is inside or around another one here."
    } else if others.iter().any(overlaps) {
        "This folder is inside or around a folder of another library."
    } else {
        return Ok(());
    };
    let failure = Failure::from(ErrorCode::Conflict).message(message);
    Err(failure.names(vec![folder.to_owned()]))
}

fn no_library() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such library.")
}

async fn name_of(db: &mut SqliteConnection, id: &str) -> Result<String, Failure> {
    let name = sqlx::query_scalar("SELECT name FROM libraries WHERE id = ?");
    let name = name.bind(id).fetch_optional(db).await?;
    name.ok_or_else(no_library)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use serde_json::{Value, json};

    use super::*;
    use crate::testing::TestServer;

    async fn details(server: &TestServer, admin: &str) -> Value {
        let answer = server
            .ask(admin, "GET /v1/libraries/details", Value::Null)
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.body
    }

    async fn is_wanted(server: &TestServer) -> bool {
        let query = "SELECT count(*) FROM jobs WHERE name = ? AND is_wanted";
        let count: i64 = sqlx::query_scalar(query)
            .bind(scan::JOB)
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        let done = sqlx::query("DELETE FROM jobs").execute(&server.app.db);
        done.await.unwrap();
        count > 0
    }

    #[tokio::test]
    async fn a_library_takes_only_folders_that_can_be_one() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let media = server.media();
        let path = |name: &str| media.join(name).to_str().unwrap().to_owned();
        for folder in ["taken/films/deep", "new/deep", "newer", "closed"] {
            fs::create_dir_all(media.join(folder)).unwrap();
        }
        fs::write(media.join("file"), "").unwrap();
        symlink(server.config(), media.join("own")).unwrap();
        symlink(media.join("taken/films"), media.join("link")).unwrap();
        let closed = fs::Permissions::from_mode(0o0);
        fs::set_permissions(media.join("closed"), closed).unwrap();
        let new = |folders: &[&str]| json!({"name": "New", "kind": "films", "folders": folders});
        let taken = json!({"name": "Taken", "kind": "films", "folders": [path("taken/films")]});
        let taken = server.ask(&admin, "POST /v1/libraries", taken).await;
        assert_eq!(taken.status, 201, "{}", taken.body);
        assert!(is_wanted(&server).await);
        let config = server.config().to_str().unwrap();
        let logs = server.app.log_folder.to_str().unwrap();
        let many: Vec<String> = (0..21).map(|n| path(&n.to_string())).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        // Root may read everything.
        let is_root = fs::read_dir(media.join("closed")).is_ok();
        for (folders, status, words) in [
            (&[][..], 422, "1 to 20 folders"),
            (&many, 422, "1 to 20 folders"),
            (&["films"], 422, "full path"),
            (&[""], 422, "full path"),
            (&["/"], 422, "the whole server"),
            (&[&path("none")], 422, "no such folder"),
            (&[&path("file/x")], 422, "no such folder"),
            (&["/a\0b"], 422, "no such folder"),
            (&[&path("file")], 422, "This is a file"),
            (
                &[&path("closed")],
                if is_root { 201 } else { 422 },
                "can't read",
            ),
            (&[config], 422, "its own data"),
            (&[logs], 422, "its own data"),
            (&[&path("own")], 422, "its own data"),
            (&[&path("own/logs")], 422, "its own data"),
            (&[&path("taken/films")], 409, "another library"),
            (&[&path("taken/films/deep")], 409, "another library"),
            (&[&path("taken")], 409, "another library"),
            (&[&path("link")], 409, "another library"),
            (&[&path("new"), &path("new/../new")], 409, "named twice"),
            (&[&path("new/deep"), &path("new")], 409, "named twice"),
        ] {
            if status == 201 {
                continue;
            }
            let answer = server.ask(&admin, "POST /v1/libraries", new(folders)).await;
            assert_eq!(answer.status, status, "{folders:?}: {}", answer.body);
            let message = answer.body["message"].as_str().unwrap();
            assert!(message.contains(words), "{folders:?}: {message}");
            // Says which one.
            assert_eq!(answer.body["names"].is_array(), !words.contains("1 to 20"));
        }
        let count = "SELECT count(*) FROM libraries";
        let count: i64 = sqlx::query_scalar(count)
            .fetch_one(&server.app.db)
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert!(!is_wanted(&server).await);

        // A name that only begins the same is another folder.
        let answer = server.ask(
            &admin,
            "POST /v1/libraries",
            new(&[&path("new"), &path("newer")]),
        );
        assert_eq!(answer.await.status, 201);
    }

    #[tokio::test]
    async fn films_go_with_their_folder_and_an_admin_can_say_that_one_is_empty() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Films").await;
        let first = server.folder_of(&library).await;
        let second = server.media().join("z-second");
        fs::create_dir(&second).unwrap();
        server.add_title(&library, "one", None, b"film").await;
        server.add_title(&library, "two", None, b"film").await;
        let set = async |query| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        let films = async || {
            let page = server.ask(&admin, "GET /v1/titles", Value::Null).await.body;
            page["titles"].as_array().unwrap().len()
        };
        let what = format!("/v1/libraries/{library}");
        let put = async |name: &str, folders: &[&PathBuf]| {
            let new = json!({"name": name, "folders": folders});
            let answer = server.ask(&admin, &format!("PATCH {what}"), new).await;
            assert!(answer.status != 200 || is_wanted(&server).await);
            answer
        };
        let changed = put("Movies", &[&first, &second]).await;
        let expected = json!({"id": library, "name": "Movies", "kind": "films"});
        assert_eq!((changed.status, changed.body), (200, expected));
        assert_eq!(films().await, 2);
        // Two admins at once: what one of them leaves out is what the other one made it.
        for (new, name, folders, looks) in [
            (json!({"name": "Films"}), "Films", 2, false),
            (json!({"folders": [&first]}), "Films", 1, true),
            (json!({}), "Films", 1, false),
            (json!({"folders": [&first, &second]}), "Films", 2, true),
            (json!({"name": "Movies"}), "Movies", 2, false),
        ] {
            let changed = server.ask(&admin, &format!("PATCH {what}"), new).await;
            assert_eq!((changed.status, &changed.body["name"]), (200, &json!(name)));
            let now = details(&server, &admin).await;
            let count = now[0]["folders"].as_array().unwrap().len();
            assert_eq!(
                (count, is_wanted(&server).await),
                (folders, looks),
                "{name}"
            );
        }
        for empty in [json!({"name": ""}), json!({"folders": []})] {
            let changed = server.ask(&admin, &format!("PATCH {what}"), empty).await;
            assert_eq!(changed.status, 422);
        }
        // Not one that TMDB wasn't asked about yet.
        assert_eq!(details(&server, &admin).await[0]["unmatched"], 0);
        set(
            "UPDATE titles SET tmdb_at = 1; UPDATE titles SET match = 'matched' WHERE id = 'one';
             UPDATE files SET broken = 'unreadable' WHERE id = 'two'",
        )
        .await;
        let look = scan::Look { found: 3, done: 2 };
        server
            .app
            .looking
            .lock()
            .unwrap()
            .insert(library.clone(), look);
        let folder =
            |path: &PathBuf, state, files| json!({"path": path, "state": state, "files": files});
        assert_eq!(
            details(&server, &admin).await,
            json!([{
                "id": library, "name": "Movies", "kind": "films",
                "folders": [folder(&first, "ready", 2), folder(&second, "ready", 0)],
                "films": 2, "series": 0, "episodes": 0, "unmatched": 1, "broken": 1,
                "looking": {"found": 3, "done": 2}, "looked_at": null
            }])
        );

        // Not while it is there. Then its disk goes away, and nothing is lost before an admin says so.
        let empty = format!("POST {what}/empty-folder");
        let confirm = async |path: &PathBuf| {
            let answer = server.ask(&admin, &empty, json!({"path": path})).await;
            answer.status
        };
        assert_eq!(confirm(&first).await, 409);
        assert_eq!(confirm(&server.media()).await, 404);
        set("UPDATE library_folders SET offline_since = 1 WHERE path NOT LIKE '%z-second'").await;
        fs::rename(&first, server.media().join("away")).unwrap();
        // One that is known and offline can stay.
        assert_eq!(put("Films", &[&first, &second]).await.status, 200);
        let state = details(&server, &admin).await[0]["folders"].clone();
        assert_eq!(state[0], folder(&first, "offline", 2));
        assert_eq!(films().await, 2);
        assert_eq!(confirm(&first).await, 204);
        assert_eq!(films().await, 0);
        let state = details(&server, &admin).await[0]["folders"].clone();
        assert_eq!(state[0], folder(&first, "ready", 0));
        set("UPDATE files SET missing_since = NULL; UPDATE titles SET missing_since = NULL").await;

        // Without that folder its films are hidden, and nothing is forgotten.
        assert_eq!(put("Films", &[&second]).await.status, 200);
        assert_eq!(films().await, 0);
        let kept = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM titles JOIN files ON title_id = titles.id",
        );
        assert_eq!(kept.fetch_one(&server.app.db).await.unwrap(), 2);
        // Out of the library it is like any other, so it has to be there.
        assert_eq!(put("Films", &[&first, &second]).await.status, 422);

        let look = format!("POST {what}/look");
        assert_eq!(server.ask(&admin, &look, Value::Null).await.status, 202);
        assert!(is_wanted(&server).await);
        for (what, body) in [
            (
                "PATCH /v1/libraries/none",
                json!({"name": "x", "folders": [second]}),
            ),
            ("POST /v1/libraries/none/look", Value::Null),
            ("POST /v1/libraries/none/empty-folder", json!({"path": "/"})),
            (
                "POST /v1/libraries/none/confirm-folder",
                json!({"path": "/"}),
            ),
            ("DELETE /v1/libraries/none", Value::Null),
        ] {
            assert_eq!(server.ask(&admin, what, body).await.status, 404, "{what}");
        }
        assert!(!is_wanted(&server).await);
        let remove = format!("DELETE {what}");
        assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 204);
        assert_eq!(kept_files(&server).await, 0);
    }

    /// As it comes with a backup, which can name any folder.
    #[tokio::test]
    async fn only_an_admin_who_says_so_confirms_a_folder() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Films").await;
        let other = server.add_library(&admin, "Other").await;
        let first = server.folder_of(&library).await;
        let set = async |query| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        let second = server.media().join("z-second");
        fs::create_dir(&second).unwrap();
        set("UPDATE library_folders SET confirmed = 0").await;
        let states = async || {
            let all = details(&server, &admin).await;
            let of = |library: &Value| library["folders"].as_array().unwrap().clone();
            let folders = all.as_array().unwrap().iter().flat_map(of);
            folders
                .map(|folder| folder["state"].clone())
                .collect::<Vec<_>>()
        };
        let confirm = async |path: &Path| {
            let what = format!("POST /v1/libraries/{library}/confirm-folder");
            server.ask(&admin, &what, json!({"path": path})).await
        };
        // Any other change leaves it as it is, and a new one is confirmed: an admin named it.
        let put = async |folders: &[&Path]| {
            let new = json!({"name": "Films", "folders": folders});
            let what = format!("PATCH /v1/libraries/{library}");
            assert_eq!(server.ask(&admin, &what, new).await.status, 200);
        };
        put(&[&first, &second]).await;
        assert_eq!(states().await, ["not_confirmed", "ready", "not_confirmed"]);
        put(&[&first]).await;
        assert!(is_wanted(&server).await);

        // The same rules as for a new one.
        let away = server.media().join("away");
        let refused = async |status: u16, words: &str| {
            let answer = confirm(&first).await;
            let message = answer.body["message"].as_str().unwrap();
            assert_eq!(
                (answer.status, message.contains(words)),
                (status, true),
                "{message}"
            );
            assert_eq!(states().await, ["not_confirmed", "not_confirmed"]);
        };
        fs::rename(&first, &away).unwrap();
        refused(422, "no such folder").await;
        symlink(&away, &first).unwrap();
        refused(422, "a link").await;
        fs::remove_file(&first).unwrap();
        fs::rename(&away, &first).unwrap();
        let others = "UPDATE library_folders SET path = ? WHERE library_id = ?";
        let inside = first.join("inside");
        let inside = sqlx::query(others).bind(inside.to_str()).bind(&other);
        inside.execute(&server.app.db).await.unwrap();
        refused(409, "another library").await;
        set("DELETE FROM library_folders WHERE path LIKE '%/inside'").await;
        let around = "INSERT INTO library_folders (library_id, path, confirmed) VALUES (?, '/', 0)";
        let around = sqlx::query(around).bind(&library);
        around.execute(&server.app.db).await.unwrap();
        refused(409, "another one here").await;
        set("DELETE FROM library_folders WHERE path = '/'").await;
        assert_eq!(confirm(&second).await.status, 404);
        assert!(!is_wanted(&server).await);

        assert_eq!(confirm(&first).await.status, 204);
        assert_eq!(states().await, ["ready"]);
        assert!(is_wanted(&server).await);
        assert_eq!(confirm(&first).await.status, 409);

        // Its own folders are none for films, whoever says so.
        let own = "UPDATE library_folders SET path = ?, confirmed = 0";
        let config = server.config().canonicalize().unwrap();
        let own = sqlx::query(own).bind(config.to_str());
        own.execute(&server.app.db).await.unwrap();
        let answer = confirm(&config).await;
        assert_eq!(
            (answer.status, &answer.body["names"][0]),
            (422, &json!(config))
        );

        // Taken out by someone else while this change was looking at its disks: that is no yes.
        let known = HashSet::from(["/known".to_owned()]);
        let folders = ["/known".to_owned(), "/new".to_owned()];
        let mut db = server.app.db.acquire().await.unwrap();
        let done = set_folders(&mut db, &library, &folders, &known).await;
        assert!(done.is_ok());
        assert_eq!(states().await, ["not_confirmed", "ready"]);
    }

    async fn kept_files(server: &TestServer) -> i64 {
        let count = sqlx::query_scalar("SELECT count(*) FROM files");
        count.fetch_one(&server.app.db).await.unwrap()
    }

    #[tokio::test]
    async fn an_admin_finds_folders_on_the_server_and_nothing_else() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let media = server.media();
        for name in ["b", "A", "c/deeper", ".hidden", "usr"] {
            fs::create_dir_all(media.join(name)).unwrap();
        }
        fs::write(media.join("film.mp4"), "").unwrap();
        symlink(media.join("c"), media.join("link")).unwrap();
        symlink(media.join("film.mp4"), media.join("link-to-file")).unwrap();
        let ask = async |path: &str| {
            let what = format!("GET /v1/server-folders?path={path}");
            let answer = server.ask(&admin, &what, Value::Null).await;
            (answer.status, answer.body)
        };
        let (status, body) = ask(media.to_str().unwrap()).await;
        assert_eq!(status, 200);
        let expected = json!({
            "path": media, "parent": media.parent(), "folders": ["A", "b", "c", "link", "usr"], "is_readable": true
        });
        assert_eq!(body, expected);
        let (_, body) = ask(media.join("link").to_str().unwrap()).await;
        assert_eq!(
            (&body["path"], &body["folders"]),
            (&json!(media.join("c")), &json!(["deeper"]))
        );
        let root = server
            .ask(&admin, "GET /v1/server-folders", Value::Null)
            .await
            .body;
        assert_eq!(
            (&root["path"], &root["parent"]),
            (&json!("/"), &Value::Null)
        );
        let at_top = root["folders"].as_array().unwrap();
        assert!(!at_top.contains(&json!("usr")), "{at_top:?}");
        assert_eq!(ask("/usr").await.0, 200);
        assert!(is_of_system("lib.usr-is-merged") && !is_of_system("library"));
        assert_eq!(ask("films").await.0, 422);
        for wrong in ["none", "film.mp4"] {
            assert_eq!(
                ask(media.join(wrong).to_str().unwrap()).await.0,
                404,
                "{wrong}"
            );
        }
        // Beside the newest library, as long as that is there.
        let begins = async || {
            let answer = server.ask(&admin, "GET /v1/server-folders", Value::Null);
            answer.await.body["path"].clone()
        };
        server.add_library(&admin, "Films").await;
        assert_eq!(begins().await, json!(media));
        let new = json!({"name": "Series", "kind": "series", "folders": [media.join("c/deeper")]});
        let added = server.ask(&admin, "POST /v1/libraries", new).await;
        assert_eq!(added.status, 201);
        assert_eq!(begins().await, json!(media.join("c")));
        fs::remove_dir_all(media.join("c")).unwrap();
        assert_eq!(begins().await, "/");
        for n in 0..1001 {
            fs::create_dir(media.join(format!("b/{n:04}"))).unwrap();
        }
        let (_, body) = ask(media.join("b").to_str().unwrap()).await;
        assert_eq!(body["folders"].as_array().unwrap().len(), 1000);
    }
}
