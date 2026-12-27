//! Pictures of films: keeping them, and taking one from the film itself.

use std::{
    fs::{self, DirBuilder},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use tokio::{sync::Mutex, task::spawn_blocking};

use crate::{
    api::App,
    backup::new_file,
    titles::{Picture, picture_file, picture_folder, picture_type},
};

/// The job, for `jobs::want`.
pub const JOB: &str = "take pictures from films";
const LARGEST: usize = 10 * 1024 * 1024;

/// Two at once could each remove what the other has just kept.
// ponytail: one lock for all titles. One for each if keeping ever takes longer than getting them.
static KEEPING: Mutex<()> = Mutex::const_new(());

/// Takes a picture from each film that has none. The job.
// The part that takes them takes the place of what is in here.
pub async fn take_from_films(_app: App) -> Result<()> {
    Ok(())
}

/// Keeps a picture of a title, in each of its widths, in the place of the one before. The one way to do that.
/// Returns its version, which comes from what is in it: the same picture has the same address.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the parts that get and take pictures")
)]
pub async fn keep(
    app: &App,
    title: &str,
    picture: Picture,
    sizes: Vec<(u32, Vec<u8>)>,
) -> Result<String> {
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
    let now: Vec<_> = files.iter().map(|(file, _)| file.clone()).collect();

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
    let query = match picture {
        Picture::Poster => "UPDATE titles SET poster = ? WHERE id = ?",
        Picture::Backdrop => "UPDATE titles SET backdrop = ? WHERE id = ?",
    };
    let set = sqlx::query(query).bind(&version).bind(title);
    let set = set.execute(&app.db).await?;
    ensure!(set.rows_affected() > 0, "the title is gone");
    app.live.titles_changed();
    // Last, because until now the ones before were the title's. Whatever stays only takes up room.
    let removed = spawn_blocking(move || remove_others(&folder, picture, &now)).await?;
    if let Err(error) = removed {
        tracing::warn!(%error, title, "can't remove an old picture");
    }
    Ok(version)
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

    use super::*;
    use crate::testing::TestServer;

    const JPEG: &[u8] = b"\xff\xd8\xff a picture";
    const WEBP: &[u8] = b"RIFF0000WEBP another";

    #[tokio::test]
    async fn a_new_picture_takes_the_place_of_the_one_before_and_of_no_other() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_title(&films, "film", None, b"film").await;
        let cache = &server.app.restores.settings.folders.cache;
        let folder = picture_folder(cache, "film").unwrap();
        let poster = |small: &[u8]| vec![(342, small.to_vec()), (780, WEBP.to_vec())];
        let keep = async |picture, sizes| keep(&server.app, "film", picture, sizes).await;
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
        for title in ["none", "../film"] {
            let kept = super::keep(&server.app, title, Picture::Poster, poster(JPEG));
            assert!(kept.await.is_err(), "{title}");
        }
        assert!(!cache.join("film").exists());
    }

    /// Whichever comes last, its files have to be there.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_at_once_leave_the_picture_that_the_title_names() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        server.add_title(&films, "film", None, b"film").await;
        let mut keeping = tokio::task::JoinSet::new();
        for n in 0..20 {
            let app = server.app.clone();
            keeping.spawn(async move {
                let picture = vec![(1280, [JPEG, &[n]].concat())];
                keep(&app, "film", Picture::Backdrop, picture)
                    .await
                    .unwrap()
            });
        }
        keeping.join_all().await;
        let title = server.ask(&admin, "GET /v1/titles/film", Value::Null).await;
        let address = title.body["backdrop"].as_str().unwrap();
        let what = format!("GET {address}?width=1280");
        assert_eq!(server.ask(&admin, &what, Value::Null).await.status, 200);
    }
}
