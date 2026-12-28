//! Pictures of films, series and episodes: keeping them, and taking one from the film or the episode itself.

use std::{
    collections::{BTreeSet, HashSet},
    ffi::OsString,
    fs::{self, DirBuilder, File},
    io::{self, ErrorKind, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use tokio::{
    sync::Mutex,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use crate::{
    api::App,
    backup::{new_file, remove_folder},
    convert::size,
    ffmpeg::{Ffmpeg, Program, normal_colors},
    probe::Video,
    scan::{LONGEST_READ, ask_disk},
    titles::{
        Kind, Picture, choose, files_of, open_again, picture_file, picture_folder, picture_type,
    },
};

/// The job, for `jobs::want`.
pub const JOB: &str = "take pictures from films";
pub const CLEAN_UP: &str = "remove pictures of films that are gone";
/// For each try. A slow disk has to wake up first.
const LONGEST: Duration = Duration::from_secs(60);
/// Enough for a 4K film with a few of its pictures side by side.
const MEMORY: u64 = 1024 * 1024 * 1024;
pub const LARGEST: usize = 10 * 1024 * 1024;

/// Two at once could each remove what the other has just kept. Whoever takes pictures away holds it too.
// ponytail: one lock for all titles. One for each if keeping ever takes longer than getting them.
pub static KEEPING: Mutex<()> = Mutex::const_new(());

/// Files that gave no picture, by what is in them: trying again would end the same.
static WITHOUT: Mutex<BTreeSet<String>> = Mutex::const_new(BTreeSet::new());

/// Films and series without a picture that get none from TMDb. `?1`: it can't be asked, or a better one comes in a minute.
const FILMS_AND_SERIES: &str = "SELECT id, kind FROM titles
     WHERE kind IN ('film', 'series') AND poster IS NULL AND missing_since IS NULL AND (tmdb_at IS NOT NULL OR ?1)
     ORDER BY kind = 'series', added_at DESC, sort_name";
/// The next such episode after the one that was added at `?2` and has the ID `?3`. TMDb was asked about its season, or
/// never will be: its series isn't sure, or it has no number.
const NEXT_EPISODE: &str = "SELECT e.id, e.added_at FROM titles e JOIN titles s ON s.id = e.series_id
     WHERE e.kind = 'episode' AND e.still IS NULL AND e.missing_since IS NULL AND (e.added_at, e.id) < (?2, ?3)
         AND (?1 OR s.tmdb_at IS NOT NULL AND (s.match <> 'matched' OR e.season IS NULL OR EXISTS (
             SELECT 1 FROM titles WHERE series_id = s.id AND kind = 'season' AND season = e.season
                 AND tmdb_at IS NOT NULL)))
     ORDER BY e.added_at DESC, e.id DESC LIMIT 1";

/// Takes a picture from each film, series and episode that has none, and gets none from TMDb. The job.
///
/// Episodes come last, and thousands of them take hours. So after each one it looks for films and series again: those
/// that came meanwhile don't wait for the rest.
pub async fn take_from_films(app: App) -> Result<()> {
    if !app.ffmpeg.is_found() {
        return Ok(());
    }
    let mut tried = HashSet::new();
    let mut last = (i64::MAX, String::new());
    loop {
        // Finding films goes first: both need the disk.
        while !app
            .looking
            .lock()
            .expect("no panic while locked")
            .is_empty()
        {
            sleep(Duration::from_secs(1)).await;
        }
        // Otherwise a better one comes in a minute.
        let cant_ask = !app.tmdb.has_key() || app.tmdb.problem().is_some();
        let mut titles: Vec<(String, Kind)> = sqlx::query_as(FILMS_AND_SERIES)
            .bind(cant_ask)
            .fetch_all(&app.db)
            .await?;
        titles.retain(|(title, _)| tried.insert(title.clone()));
        for (title, kind) in titles {
            let taken = match kind {
                Kind::Series => take_from_episodes(&app, &title).await,
                _ => take(&app, &title, &title, false).await.map(drop),
            };
            report(&title, taken);
        }
        let next: Option<(String, i64)> = sqlx::query_as(NEXT_EPISODE)
            .bind(cant_ask)
            .bind(last.0)
            .bind(&last.1)
            .fetch_optional(&app.db)
            .await?;
        let Some((episode, added_at)) = next else {
            return Ok(());
        };
        report(
            &episode,
            take(&app, &episode, &episode, true).await.map(drop),
        );
        last = (added_at, episode);
    }
}

/// By its ID: names of films don't go in the log.
fn report(title: &str, taken: Result<()>) {
    if let Err(error) = taken {
        tracing::warn!(
            title,
            error = format!("{error:#}"),
            "can't take a picture from a film"
        );
    }
}

/// The pictures of a series come from its first episode that can be read now.
async fn take_from_episodes(app: &App, series: &str) -> Result<()> {
    let episodes: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM titles WHERE series_id = ? AND kind = 'episode' AND missing_since IS NULL
         ORDER BY season IS NULL, season = 0, season, episode, last_episode, sort_name, id",
    )
    .bind(series)
    .fetch_all(&app.db)
    .await?;
    for episode in episodes {
        // One that FFmpeg gets nothing out of ends it too. The next run leaves that one out.
        if take(app, series, &episode, false).await? {
            break;
        }
    }
    Ok(())
}

/// Takes the pictures of a title from the file of `of`: the title itself, or an episode of it. An episode only gets its
/// still. Returns whether that is done: false if this file can't be read now, or never gave any.
async fn take(app: &App, title: &str, of: &str, is_still: bool) -> Result<bool> {
    let files = files_of(&mut *app.db.acquire().await?, &[of]).await?;
    // One that can't be reached now can be later.
    let Ok(file) = choose(files, true) else {
        return Ok(false);
    };
    let Some(video) = file.tracks().video else {
        return Ok(false);
    };
    // One without a fingerprint can't be read.
    let more = "SELECT folder, fingerprint FROM files WHERE id = ? AND fingerprint IS NOT NULL";
    let more: Option<(String, String)> = sqlx::query_as(more)
        .bind(&file.id)
        .fetch_optional(&app.db)
        .await?;
    // Its library can have gone since.
    let Some((folder, fingerprint)) = more else {
        return Ok(false);
    };
    if WITHOUT.lock().await.contains(&fingerprint) {
        return Ok(false);
    }
    let open = {
        let (app, file) = (app.clone(), file.clone());
        || async move { open_again(&app, &file).await }
    };
    let Some(film) = ask_disk(&folder, LONGEST_READ, open).await else {
        return Ok(false);
    };
    let Ok(film) = film? else {
        return Ok(false);
    };
    let work = app.restores.settings.folders.cache.join("new-pictures");
    let length = file.duration_ms.unwrap_or(0) as f64 / 1000.0;
    let names = if is_still { &STILL[..] } else { &NAMES[..] };
    let taken = take_one(&app.ffmpeg, &film, &video, length, &work, names).await;
    let removed = work.clone();
    spawn_blocking(move || remove_folder(&removed)).await??;
    let Some(taken) = taken? else {
        WITHOUT.lock().await.insert(fingerprint);
        anyhow::bail!("FFmpeg gets none out of it");
    };
    let from = Source::File(&file.id, &fingerprint);
    let mut taken = taken.into_iter();
    let mut next = |picture: Picture| {
        let widths = picture.widths().iter().copied();
        (picture, widths.zip(taken.by_ref()).collect::<Vec<_>>())
    };
    let pictures = if is_still {
        vec![next(Picture::Still)]
    } else {
        vec![next(Picture::Poster), next(Picture::Backdrop)]
    };
    for (picture, sizes) in pictures {
        if keep(app, title, picture, sizes, from).await?.is_none() {
            break;
        }
    }
    Ok(true)
}

/// The pictures with these names, `NAMES` or `STILL`. None: there is no picture in the film that FFmpeg can read.
async fn take_one(
    ffmpeg: &Ffmpeg,
    film: &File,
    video: &Video,
    length: f64,
    work: &Path,
    names: &'static [&str],
) -> Result<Option<Vec<Vec<u8>>>> {
    // The pictures that others start from are a second or more apart, so a few of them show different scenes.
    // Of those the filter `thumbnail` takes the one that is most like the rest.
    const BRIGHT: &str = "blackframe=amount=0,metadata=mode=select:key=lavfi.blackframe.pblack:value=90:function=less,";
    for (place, only_first, bright) in [
        (0.2, true, BRIGHT),
        (0.5, true, BRIGHT),
        (0.2, false, ""),
        (0.0, false, ""),
    ] {
        let to = work.to_owned();
        spawn_blocking(move || {
            remove_folder(&to)?;
            DirBuilder::new().recursive(true).mode(0o700).create(&to)
        })
        .await?
        .context("can't write in folders.cache")?;
        let from = format!("{:.3}", length * place);
        let mut before = vec!["-threads", "2", "-ss", &from, "-t", "120"];
        if only_first {
            before.extend(["-skip_frame", "nokey"]);
        }
        let mut command = ffmpeg
            .command(Program::Ffmpeg, film.try_clone()?, MEMORY, &before)
            .map_err(|problem| anyhow::anyhow!(problem.message()))?;
        command.args(["-filter_complex_threads", "1", "-filter_complex"]);
        command.arg(filters(video, bright, names));
        for name in names {
            command.args([
                "-map",
                &format!("[{name}]"),
                "-frames:v",
                "1",
                "-threads",
                "1",
            ]);
            command.args(["-c:v", "mjpeg", "-q:v", "4", "-f", "mjpeg"]);
            command.arg(work.join(name));
        }
        // Dropping it ends it.
        let is_done =
            matches!(timeout(LONGEST, command.status()).await, Ok(Ok(status)) if status.success());
        let from = work.to_owned();
        let read = spawn_blocking(move || {
            let names = names.iter();
            names
                .map(|name| fs::read(from.join(name)).unwrap_or_default())
                .collect::<Vec<_>>()
        });
        let pictures = read.await?;
        if is_done
            && pictures
                .iter()
                .all(|picture| picture_type(picture).is_some())
        {
            return Ok(Some(pictures));
        }
    }
    Ok(None)
}

/// A poster in both of its widths, the smaller one first, and a backdrop.
const NAMES: [&str; 3] = ["small", "large", "wide"];
/// The picture of an episode.
const STILL: [&str; 1] = ["still"];

/// Upright, with square pixels and normal colors, and then the middle of it in each size.
fn filters(video: &Video, choose: &str, names: &[&str]) -> String {
    let (width, height) = size(video);
    let (width, height) = (width as f64, height as f64);
    let even = |size: f64| ((size / 2.0).round() * 2.0).max(2.0);
    let colors = normal_colors(video);
    let poster = format!(
        "crop={}:{}",
        even(width.min(height * 2.0 / 3.0)),
        even(height.min(width * 1.5))
    );
    let whole_height = height.min(width);
    let whole = |across: f64| {
        let down = even(across * whole_height / width);
        format!("crop={width}:{whole_height},scale={across}:{down}")
    };
    let sizes = names.iter().map(|name| match *name {
        "small" => format!("{poster},scale=342:513"),
        "large" => format!("{poster},scale=780:1170"),
        "wide" => whole(1280.0),
        _ => whole(300.0),
    });
    let start = format!(
        "[0:{}]scale={width}:{height},setsar=1,{colors}format=yuv420p,{choose}thumbnail=12,split={}",
        video.index,
        names.len()
    );
    let (mut split, mut ends) = (String::new(), String::new());
    for (name, size) in names.iter().zip(sizes) {
        split += &format!("[to_{name}]");
        ends += &format!(";[to_{name}]{size},format=yuvj420p[{name}]");
    }
    start + &split + &ends
}

/// Removes the pictures of titles that are gone. The job.
pub async fn clean_up(app: App) -> Result<()> {
    let folder = app.restores.settings.folders.cache.join("pictures");
    let there = folder.clone();
    let all = spawn_blocking(move || {
        let mut all = Vec::new();
        match fs::read_dir(there) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            entries => {
                for entry in entries? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        all.push(entry.file_name());
                    }
                }
            }
        }
        io::Result::Ok(all)
    })
    .await??;
    // Of every kind. After the list: a title that is new by now isn't on it.
    let titles: Vec<String> = sqlx::query_scalar("SELECT id FROM titles")
        .fetch_all(&app.db)
        .await?;
    let titles: HashSet<OsString> = titles.into_iter().map(OsString::from).collect();
    spawn_blocking(move || {
        for name in all.iter().filter(|name| !titles.contains(*name)) {
            remove_folder(&folder.join(name))?;
        }
        Ok(())
    })
    .await?
}

/// Where a picture comes from, which says when it is still wanted once it is here.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    /// TMDb, for the film with this ID: as long as the title is that film. A look can have given it another name.
    Tmdb(i64),
    /// A file with this ID and fingerprint: as long as that is still so and the file is of this title, or of an episode
    /// of this series, and there is no other picture. TMDb's are better, and can come at the same time. A look can have
    /// given it another title.
    File(&'a str, &'a str),
}

/// Keeps a picture of a title, in each of its widths, in the place of the one before. The one way to do that.
/// Returns its version, which comes from what is in it: the same picture has the same address. None: it isn't
/// wanted any more.
pub async fn keep(
    app: &App,
    title: &str,
    picture: Picture,
    sizes: Vec<(u32, Vec<u8>)>,
    from: Source<'_>,
) -> Result<Option<String>> {
    let widths = sizes.iter().map(|(width, _)| width);
    ensure!(
        widths.eq(picture.widths()),
        "the picture isn't there in the right widths"
    );
    let mut hash = Sha256::new();
    for (_, bytes) in &sizes {
        ensure!(bytes.len() <= LARGEST, "the picture is too large");
        ensure!(
            picture_type(bytes).is_some(),
            "it is not a picture that every browser shows"
        );
        hash.update(Sha256::digest(bytes));
    }
    let version = HEXLOWER.encode(&hash.finalize()[..16]);
    let cache = app.restores.settings.folders.cache.clone();
    let folder = picture_folder(&cache, title).context("that can't be the ID of a title")?;
    let mut files = Vec::new();
    for (width, bytes) in sizes {
        let file = picture_file(&cache, title, picture, &version, width);
        files.push((file.context("that can't be a version")?, bytes));
    }

    let _keeping = KEEPING.lock().await;
    let to = folder.clone();
    spawn_blocking(move || {
        DirBuilder::new().recursive(true).mode(0o700).create(&to)?;
        for (file, bytes) in files {
            // Whoever asks for it right now must not get half of it.
            let new = file.with_extension("new");
            let mut to = new_file(&new)?;
            to.write_all(&bytes)?;
            to.sync_all()?;
            fs::rename(new, file)?;
        }
        anyhow::Ok(())
    })
    .await?
    .context("can't keep a picture in folders.cache")?;
    let (film, file) = match from {
        Source::Tmdb(film) => (Some(film), None),
        Source::File(file, fingerprint) => (None, Some((file, fingerprint))),
    };
    let (file, fingerprint) = file.unzip();
    let query = match picture {
        Picture::Poster => {
            "UPDATE titles SET poster = ?1, poster_from = ?4 WHERE id = ?2
                 AND iif(?3 IS NULL, poster IS NULL, \"match\" = 'matched' AND tmdb_id = ?3)
                 AND (?4 IS NULL OR id IN (SELECT iif(titles.kind = 'series', t.series_id, t.id)
                     FROM files f JOIN titles t ON t.id = f.title_id WHERE f.id = ?4 AND f.fingerprint = ?5))"
        }
        Picture::Backdrop => {
            "UPDATE titles SET backdrop = ?1, backdrop_from = ?4 WHERE id = ?2
                 AND iif(?3 IS NULL, backdrop IS NULL, \"match\" = 'matched' AND tmdb_id = ?3)
                 AND (?4 IS NULL OR id IN (SELECT iif(titles.kind = 'series', t.series_id, t.id)
                     FROM files f JOIN titles t ON t.id = f.title_id WHERE f.id = ?4 AND f.fingerprint = ?5))"
        }
        Picture::Still => {
            "UPDATE titles SET still = ?1, still_from = ?4 WHERE id = ?2
                 AND iif(?3 IS NULL, still IS NULL, \"match\" = 'matched' AND tmdb_id = ?3)
                 AND (?4 IS NULL OR id IN (SELECT iif(titles.kind = 'series', t.series_id, t.id)
                     FROM files f JOIN titles t ON t.id = f.title_id WHERE f.id = ?4 AND f.fingerprint = ?5))"
        }
    };
    let set = sqlx::query(query).bind(&version).bind(title).bind(film);
    let set = set.bind(file).bind(fingerprint);
    let is_kept = set.execute(&app.db).await?.rows_affected() > 0;
    let now = match picture {
        Picture::Poster => "SELECT poster FROM titles WHERE id = ?",
        Picture::Backdrop => "SELECT backdrop FROM titles WHERE id = ?",
        Picture::Still => "SELECT still FROM titles WHERE id = ?",
    };
    let now: Option<Option<String>> = sqlx::query_scalar(now)
        .bind(title)
        .fetch_optional(&app.db)
        .await?;
    let now = now.context("the title is gone")?.unwrap_or_default();
    let widths = picture.widths().iter();
    let now: Vec<_> = widths
        .filter_map(|width| picture_file(&cache, title, picture, &now, *width))
        .collect();
    if is_kept {
        app.live.titles_changed();
    }
    // Last, because until now the ones before were the title's. Whatever stays only takes up room.
    let removed = spawn_blocking(move || remove_others(&folder, picture, &now)).await?;
    if let Err(error) = removed {
        tracing::warn!(%error, title, "can't remove an old picture");
    }
    Ok(is_kept.then_some(version))
}

fn remove_others(folder: &Path, picture: Picture, now: &[PathBuf]) -> io::Result<()> {
    let start = format!("{}-", picture.name());
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with(&start) && !now.contains(&path) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use tokio::sync::oneshot;

    use super::*;
    use crate::{
        testing::{TestServer, run_ffmpeg},
        tmdb::save_key,
    };

    const JPEG: &[u8] = b"\xff\xd8\xff a picture";
    const WEBP: &[u8] = b"RIFF0000WEBP another";

    #[tokio::test]
    async fn a_new_picture_takes_the_place_of_the_one_before_and_of_no_other() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_title(&films, "film", None, b"film").await;
        let set = async |query: &'static str| {
            sqlx::query(query).execute(&server.app.db).await.unwrap();
        };
        set("UPDATE titles SET match = 'matched', tmdb_id = 1").await;
        let cache = &server.app.restores.settings.folders.cache;
        let folder = picture_folder(cache, "film").unwrap();
        let poster = |small: &[u8]| vec![(342, small.to_vec()), (780, WEBP.to_vec())];
        let keep_from =
            async |from, picture, sizes| keep(&server.app, "film", picture, sizes, from).await;
        let keep = async |picture, sizes| {
            let kept = keep_from(Source::Tmdb(1), picture, sizes).await;
            kept.map(Option::unwrap)
        };
        let shown = async || {
            let what = "GET /v1/titles/film";
            let title = server.ask(&admin, what, Value::Null).await.body;
            let mut found = Vec::new();
            for (name, width) in [("poster", 342), ("poster", 780), ("backdrop", 1280)] {
                let address = title[name].as_str().unwrap();
                let what = format!("GET {address}?width={width}");
                let answer = server.ask(&admin, &what, Value::Null).await;
                assert_eq!(answer.status, 200, "{what}");
                found.push(answer.headers["content-type"].to_str().unwrap().to_owned());
            }
            (title["poster"].clone(), found)
        };

        let first = keep(Picture::Poster, poster(JPEG)).await.unwrap();
        keep(Picture::Backdrop, vec![(1280, JPEG.to_vec())])
            .await
            .unwrap();
        let (address, kinds) = shown().await;
        assert_eq!(address, format!("/v1/titles/film/poster/{first}"));
        assert_eq!(kinds, ["image/jpeg", "image/webp", "image/jpeg"]);

        // Left behind by a crash.
        fs::write(folder.join("poster-old-342.new"), b"half").unwrap();
        let second = keep(Picture::Poster, poster(WEBP)).await.unwrap();
        assert_ne!(first, second);
        assert_eq!(shown().await.1, ["image/webp", "image/webp", "image/jpeg"]);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
        // The same again has the same address, and is still there.
        assert_eq!(keep(Picture::Poster, poster(WEBP)).await.unwrap(), second);
        shown().await;

        for wrong in [
            poster(b"<svg>"),
            poster(b""),
            poster(&[JPEG, &vec![0; LARGEST]].concat()),
            vec![(342, JPEG.to_vec())],
            Vec::new(),
        ] {
            assert!(keep(Picture::Poster, wrong).await.is_err());
        }
        assert_eq!(shown().await.0, format!("/v1/titles/film/poster/{second}"));
        // One that comes too late: TMDb's is there already, or the title is another film by now.
        for from in [Source::File("film", "film"), Source::Tmdb(2)] {
            let kept = keep_from(from, Picture::Poster, poster(JPEG)).await;
            assert_eq!(kept.unwrap(), None);
            assert_eq!(shown().await.0, format!("/v1/titles/film/poster/{second}"));
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
        }
        set("UPDATE titles SET match = 'none', poster = NULL, tmdb_id = 1").await;
        let kept = keep_from(Source::Tmdb(1), Picture::Poster, poster(JPEG)).await;
        assert_eq!(kept.unwrap(), None);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        for title in ["none", "../film"] {
            let kept = super::keep(
                &server.app,
                title,
                Picture::Poster,
                poster(JPEG),
                Source::File(title, title),
            );
            assert!(kept.await.is_err(), "{title}");
        }
        assert!(!cache.join("film").exists());
    }

    /// FFmpeg takes a while. Meanwhile the file gets the name of another film, and a copy keeps the first title.
    #[tokio::test]
    async fn a_picture_from_a_file_is_only_for_the_title_that_the_file_has_then() {
        let mut server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let folder = server.folder_of(&films).await;
        for (color, name) in [("red", "Orbit (2001).mp4"), ("blue", "Orbit.2001.mp4")] {
            #[rustfmt::skip]
            run_ffmpeg(&[
                "-f", "lavfi", "-i", &format!("color={color}:s=320x240:d=2"), folder.join(name).to_str().unwrap(),
            ]);
        }
        let look = async |server: &TestServer| {
            crate::scan::look_through_all(server.app.clone())
                .await
                .unwrap();
        };
        look(&server).await;
        let programs = tempfile::tempdir().unwrap();
        let script = ": >\"$home/began\"; while [ ! -e \"$home/go\" ]; do sleep 0.01; done; exec \"$real\" \"$@\"";
        server.use_script(programs.path(), "ffmpeg", script).await;
        let taking = tokio::spawn(take_from_films(server.app.clone()));
        // A test that hangs here has failed.
        while !programs.path().join("began").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        fs::rename(
            folder.join("Orbit (2001).mp4"),
            folder.join("Comet (1999).mp4"),
        )
        .unwrap();
        look(&server).await;
        fs::write(programs.path().join("go"), "").unwrap();
        taking.await.unwrap().unwrap();
        let posters = "SELECT name || ' ' || ifnull(poster, 'none') FROM titles ORDER BY 1";
        let posters: Vec<String> = sqlx::query_scalar(posters)
            .fetch_all(&server.app.db)
            .await
            .unwrap();
        assert_eq!(posters, ["Comet none", "Orbit none"]);

        // The same for each picture, and when there is another file in its place.
        server.add_title(&films, "film", None, b"film").await;
        let from = Source::File("film", "film");
        for change in [
            "UPDATE files SET fingerprint = 'other' WHERE id = 'film'",
            "UPDATE files SET fingerprint = 'film', title_id = (SELECT id FROM titles WHERE name = 'Comet')
             WHERE id = 'film'",
            "DELETE FROM files WHERE id = 'film'",
        ] {
            sqlx::query(change).execute(&server.app.db).await.unwrap();
            for (picture, sizes) in [
                (Picture::Poster, &[342, 780][..]),
                (Picture::Backdrop, &[1280]),
            ] {
                let sizes = sizes.iter().map(|width| (*width, JPEG.to_vec())).collect();
                let kept = keep(&server.app, "film", picture, sizes, from).await;
                assert_eq!(kept.unwrap(), None, "{change}");
            }
        }
    }

    /// The color in the middle of a picture, and its size.
    fn look_at(
        server: &TestServer,
        title: &str,
        picture: Picture,
        version: &str,
        width: u32,
    ) -> ([u8; 3], (u32, u32)) {
        let cache = &server.app.restores.settings.folders.cache;
        let file = picture_file(cache, title, picture, version, width).unwrap();
        let raw = server.media().join("raw");
        #[rustfmt::skip]
        run_ffmpeg(&["-f", "mjpeg", "-i", file.to_str().unwrap(), "-f", "rawvideo", "-pix_fmt", "rgb24", raw.to_str().unwrap()]);
        let raw = fs::read(raw).unwrap();
        let height = raw.len() as u32 / 3 / width;
        let middle = ((height / 2 * width + width / 2) * 3) as usize;
        (raw[middle..middle + 3].try_into().unwrap(), (width, height))
    }

    fn is_close(color: [u8; 3], to: [u8; 3]) -> bool {
        color.iter().zip(to).all(|(is, to)| is.abs_diff(to) < 30)
    }

    #[tokio::test]
    async fn a_film_without_a_poster_gets_the_middle_of_one_of_its_pictures() {
        let server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let folder = server.folder_of(&films).await;
        let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        // Green in the middle, with red at both sides.
        let picture = "drawbox=x=iw/3:w=iw/3:h=ih:c=0x00c000:t=fill";
        for (name, source, more) in [
            // Most of it is black, and so is what is at a fifth.
            (
                "Dark (2001).mp4",
                format!(
                    "color=red:s=640x360:d=20,{picture},drawbox=c=black:t=fill:w=iw:h=ih:enable='lt(t,14)'"
                ),
                &["-g", "25"][..],
            ),
            // Only one picture to start from, and every pixel twice as wide as high.
            (
                "Odd shape (2002).mkv",
                format!("color=red:s=320x360:d=3,{picture},setsar=2"),
                &["-g", "1000"],
            ),
            (
                "All black (2003).mkv",
                "color=black:s=640x360:d=3".to_owned(),
                &[],
            ),
            (
                "HDR (2004).mkv",
                format!(
                    "color=red:s=640x360:d=3,{picture},format=yuv420p10le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc"
                ),
                &["-x265-params", "log-level=none", "-c:v", "libx265"],
            ),
            // Many files say only that much about their colors.
            (
                "HDR untold (2008).mkv",
                format!(
                    "color=red:s=640x360:d=3,{picture},format=yuv420p10le,setparams=color_trc=smpte2084"
                ),
                &["-x265-params", "log-level=none", "-c:v", "libx265"],
            ),
        ] {
            let all = [
                "-f",
                "lavfi",
                "-i",
                &source,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                if name.starts_with("HDR") {
                    "yuv420p10le"
                } else {
                    "yuv420p"
                },
            ];
            let all: Vec<&str> = all.into_iter().chain(more.iter().copied()).collect();
            run_ffmpeg(&[&all[..], &[&path(name)]].concat());
        }
        // Held upright, which only the file says.
        run_ffmpeg(&[
            "-display_rotation",
            "90",
            "-i",
            &path("Dark (2001).mp4"),
            "-c",
            "copy",
            &path("Phone (2005).mp4"),
        ]);
        run_ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "sine=d=2",
            &path("Only sound (2006).mp4"),
        ]);
        fs::write(folder.join("Broken (2007).mp4"), "no film").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(60 * 60);
        fs::File::options()
            .write(true)
            .open(folder.join("Broken (2007).mp4"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        crate::scan::look_through_all(server.app.clone())
            .await
            .unwrap();

        // TMDb is asked first.
        save_key(&server.app.tmdb, &"0123456789abcdef0123456789abcdef".into()).unwrap();
        let posters = async || {
            let all: Vec<(String, String, Option<String>, Option<String>)> =
                sqlx::query_as("SELECT name, id, poster, backdrop FROM titles ORDER BY year")
                    .fetch_all(&server.app.db)
                    .await
                    .unwrap();
            all
        };
        take_from_films(server.app.clone()).await.unwrap();
        assert!(
            posters()
                .await
                .iter()
                .all(|(_, _, poster, _)| poster.is_none())
        );
        let asked = "UPDATE titles SET tmdb_at = 1";
        sqlx::query(asked).execute(&server.app.db).await.unwrap();
        take_from_films(server.app.clone()).await.unwrap();

        let all = posters().await;
        assert_eq!(all.len(), 8);
        for (name, id, poster, backdrop) in &all {
            let has_picture = !["Only sound", "Broken"].contains(&&**name);
            assert_eq!(
                (poster.is_some(), backdrop.is_some()),
                (has_picture, has_picture),
                "{name}"
            );
            let (Some(poster), Some(backdrop)) = (poster, backdrop) else {
                continue;
            };
            for (width, height) in [(342, 513), (780, 1170)] {
                let (color, size) = look_at(&server, id, Picture::Poster, poster, width);
                assert_eq!(size, (width, height), "{name}");
                let expected = if name == "All black" {
                    [0; 3]
                } else {
                    [0, 192, 0]
                };
                // How bright HDR becomes is a matter of taste.
                let is_right = is_close(color, expected)
                    || (name.starts_with("HDR") && color[1] > 100 && color[0] < 90);
                assert!(is_right, "{name}: {color:?}");
            }
            let height = if name == "Phone" { 1280 } else { 720 };
            assert_eq!(
                look_at(&server, id, Picture::Backdrop, backdrop, 1280).1,
                (1280, height),
                "{name}"
            );
        }
        let cache = &server.app.restores.settings.folders.cache;
        assert!(!cache.join("new-pictures").exists());
    }

    #[tokio::test]
    async fn series_and_episodes_without_a_picture_get_one_from_their_files() {
        let server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Series").await;
        let set = async |query: &'static str| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        let folder = server.folder_of(&library).await;
        for name in ["Comet", "Moth"] {
            server.add_series(&library, name, None).await;
        }
        for (series, id, place, color) in [
            ("Comet", "special", Some((0, 1, 1)), "white"),
            ("Comet", "c1x1", Some((1, 1, 1)), ""),
            ("Comet", "c1x2", Some((1, 2, 2)), "red"),
            ("Comet", "c2x1", Some((2, 1, 1)), "blue"),
            ("Comet", "interview", None, "yellow"),
            ("Moth", "m1x1", Some((1, 1, 1)), "blue"),
            ("Moth", "m2x1", Some((2, 1, 1)), "red"),
        ] {
            server.add_episode(series, id, place).await;
            let path = folder.join(format!("{id}.mp4"));
            // The first one is no video.
            if !color.is_empty() {
                #[rustfmt::skip]
                run_ffmpeg(&[
                    "-f", "lavfi", "-i", &format!("color={color}:s=640x360:d=2"), path.to_str().unwrap(),
                ]);
            }
            let size = fs::metadata(&path).unwrap().len() as i64;
            // Another one than in every other test, because the ones that gave nothing are kept for all of them.
            let film = "UPDATE files SET size = ?1, duration_ms = 2000, fingerprint = ?2 || 'still' WHERE id = ?2";
            let film = sqlx::query(film).bind(size).bind(id);
            film.execute(&server.app.db).await.unwrap();
        }
        // So that what `ffprobe` would say is true.
        set("UPDATE files SET tracks = json_set(tracks, '$.video.width', 640, '$.video.height', 360)")
            .await;
        let pictures = async || {
            let all: Vec<String> = sqlx::query_scalar(
                "SELECT id || ' ' || concat_ws('+', iif(poster IS NULL, NULL, 'poster ' || ifnull(poster_from, 'TMDb')),
                     iif(backdrop IS NULL, NULL, 'backdrop'), iif(still IS NULL, NULL, 'still')) FROM titles
                 WHERE coalesce(poster, still, backdrop) IS NOT NULL ORDER BY kind, id",
            )
            .fetch_all(&server.app.db)
            .await
            .unwrap();
            all
        };
        let take = async || take_from_films(server.app.clone()).await.unwrap();

        // TMDb is still going to say something about all of them.
        save_key(&server.app.tmdb, &"0123456789abcdef0123456789abcdef".into()).unwrap();
        take().await;
        assert_eq!(pictures().await, [""; 0]);
        // Then it doesn't know the one, and of the other only a season is still to come.
        set(
            "UPDATE titles SET match = 'unsure', tmdb_at = 1 WHERE id = 'Comet';
             UPDATE titles SET match = 'matched', tmdb_id = 1, tmdb_at = 1 WHERE id = 'Moth';
             UPDATE titles SET match = 'matched', tmdb_id = 1, tmdb_at = 1 WHERE id = 'Moth-1'",
        )
        .await;
        take().await;
        let stills = [
            "c1x2 still",
            "c2x1 still",
            "interview still",
            "m1x1 still",
            "special still",
        ];
        // The first episode gave none, and this run leaves it at that.
        assert_eq!(
            pictures().await,
            [&stills[..], &["Moth poster m1x1+backdrop"]].concat()
        );
        take().await;
        let all = [
            &stills[..],
            &["Comet poster c1x2+backdrop", "Moth poster m1x1+backdrop"],
        ]
        .concat();
        assert_eq!(pictures().await, all);

        let version = async |query: &'static str| {
            let version = sqlx::query_scalar(query).fetch_one(&server.app.db).await;
            let version: String = version.unwrap();
            version
        };
        let still = version("SELECT still FROM titles WHERE id = 'c2x1'").await;
        let (color, size) = look_at(&server, "c2x1", Picture::Still, &still, 300);
        assert!(is_close(color, [0, 0, 255]), "{color:?}");
        assert_eq!(size, (300, 168));
        let poster = version("SELECT poster FROM titles WHERE id = 'Comet'").await;
        let (color, size) = look_at(&server, "Comet", Picture::Poster, &poster, 780);
        assert!(is_close(color, [255, 0, 0]), "{color:?}");
        assert_eq!(size, (780, 1170));

        // One from an episode of another series comes too late, and one from another episode.
        set("UPDATE titles SET poster = NULL, still = NULL").await;
        for (title, picture, file, is_kept) in [
            ("Comet", Picture::Poster, "m1x1", false),
            ("Comet", Picture::Poster, "c2x1", true),
            ("c1x2", Picture::Still, "c2x1", false),
            ("Comet-1", Picture::Poster, "c1x2", false),
            ("c1x2", Picture::Still, "c1x2", true),
        ] {
            let sizes = picture.widths().iter().map(|width| (*width, JPEG.to_vec()));
            let fingerprint = format!("{file}still");
            let from = Source::File(file, &fingerprint);
            let kept = keep(&server.app, title, picture, sizes.collect(), from).await;
            assert_eq!(kept.unwrap().is_some(), is_kept, "{title} {file}");
        }
    }

    /// Thousands of episodes take hours.
    #[tokio::test]
    async fn a_film_that_comes_in_goes_before_the_episodes_that_are_left() {
        let mut server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let library = server.add_library(&admin, "Films").await;
        let programs = tempfile::tempdir().unwrap();
        // Says which file it is, and gives nothing.
        let script = "echo \"${film##*/}\" >>\"$home/tried\"; while [ ! -e \"$home/go\" ]; do sleep 0.01; done; exit 1";
        server.use_script(programs.path(), "ffmpeg", script).await;
        server.add_series(&library, "Comet", None).await;
        for episode in 1..=3 {
            let id = format!("late{episode}");
            server
                .add_episode("Comet", &id, Some((1, episode, episode)))
                .await;
        }
        let set = async |query: &'static str| {
            sqlx::raw_sql(query).execute(&server.app.db).await.unwrap();
        };
        // The series has its picture.
        set("UPDATE titles SET poster = 'v1' WHERE kind = 'series'; UPDATE files SET fingerprint = 'come in ' || id").await;
        let taking = tokio::spawn(take_from_films(server.app.clone()));
        let tried = || fs::read_to_string(programs.path().join("tried")).unwrap_or_default();
        crate::testing::until(async || !tried().is_empty()).await;
        server.add_title(&library, "Orbit", None, b"film").await;
        set("UPDATE files SET fingerprint = 'come in ' || id").await;
        fs::write(programs.path().join("go"), "").unwrap();
        taking.await.unwrap().unwrap();
        let tried = tried();
        let mut order: Vec<&str> = tried.lines().collect();
        // It tries four places in each.
        order.dedup();
        assert_eq!(order, ["late3.mp4", "Orbit.mp4", "late2.mp4", "late1.mp4"]);
    }

    /// Both the look and FFmpeg need the disk, and one that hangs must not hold up more than one question.
    #[tokio::test]
    async fn films_give_way_to_a_look_and_to_a_disk_that_hangs() {
        let server = TestServer::with_ffmpeg().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let folder = server.folder_of(&films).await;
        #[rustfmt::skip]
        run_ffmpeg(&[
            "-f", "lavfi", "-i", "color=red:s=320x240:d=2", folder.join("Red (2001).mp4").to_str().unwrap(),
        ]);
        crate::scan::look_through_all(server.app.clone())
            .await
            .unwrap();
        let has_poster = async || {
            let poster = sqlx::query_scalar("SELECT poster IS NOT NULL FROM titles");
            let poster: bool = poster.fetch_one(&server.app.db).await.unwrap();
            poster
        };
        let (answer, wait) = oneshot::channel::<()>();
        let folder = folder.to_str().unwrap();
        let asked = ask_disk(folder, Duration::from_millis(1), || wait).await;
        assert!(asked.is_none());
        take_from_films(server.app.clone()).await.unwrap();
        assert!(!has_poster().await);
        answer.send(()).unwrap();
        // A test that hangs here has failed.
        while ask_disk(folder, LONGEST_READ, || async {}).await.is_none() {
            sleep(Duration::from_millis(5)).await;
        }

        // It takes far less than these questions to look for films without a poster.
        let looking = &server.app.looking;
        looking
            .lock()
            .unwrap()
            .insert(films.clone(), Default::default());
        let taking = tokio::spawn(take_from_films(server.app.clone()));
        for _ in 0..1000 {
            assert!(!has_poster().await && !taking.is_finished());
        }
        looking.lock().unwrap().clear();
        taking.await.unwrap().unwrap();
        assert!(has_poster().await);
    }

    #[tokio::test]
    async fn pictures_go_with_their_title() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        clean_up(server.app.clone()).await.unwrap();
        let films = server.add_library(&admin, "Films").await;
        for title in ["stays", "goes"] {
            server.add_title(&films, title, None, b"film").await;
            let picture = vec![(1280, JPEG.to_vec())];
            let from = Source::File(title, title);
            keep(&server.app, title, Picture::Backdrop, picture, from)
                .await
                .unwrap();
        }
        let gone = "DELETE FROM titles WHERE id = 'goes'";
        sqlx::query(gone).execute(&server.app.db).await.unwrap();
        clean_up(server.app.clone()).await.unwrap();
        let cache = &server.app.restores.settings.folders.cache;
        let is_there = |title| picture_folder(cache, title).unwrap().exists();
        assert_eq!((is_there("stays"), is_there("goes")), (true, false));
    }

    /// Whichever comes last, its files have to be there.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_at_once_leave_the_picture_that_the_title_names() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_title(&films, "film", None, b"film").await;
        let matched = "UPDATE titles SET match = 'matched', tmdb_id = 1";
        sqlx::query(matched).execute(&server.app.db).await.unwrap();
        let mut keeping = tokio::task::JoinSet::new();
        for n in 0..20 {
            let app = server.app.clone();
            keeping.spawn(async move {
                let picture = vec![(1280, [JPEG, &[n]].concat())];
                let from = Source::Tmdb(1);
                let kept = keep(&app, "film", Picture::Backdrop, picture, from).await;
                kept.unwrap().unwrap()
            });
        }
        keeping.join_all().await;
        let title = server.ask(&admin, "GET /v1/titles/film", Value::Null).await;
        let address = title.body["backdrop"].as_str().unwrap();
        let what = format!("GET {address}?width=1280");
        assert_eq!(server.ask(&admin, &what, Value::Null).await.status, 200);
    }
}
