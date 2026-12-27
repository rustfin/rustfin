//! The subtitles of a film: which ones there are, and sending them.

use axum::{extract::State, response::Response};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqliteConnection};
use utoipa::ToSchema;

use crate::{
    api::{App, ErrorCode, Failure, Id},
    languages, playback,
    probe::Tracks,
};

/// What ffprobe calls the ones that are text, so the server can send them.
const TEXT: [&str; 6] = ["ass", "mov_text", "ssa", "subrip", "text", "webvtt"];
/// And the ones that are pictures, as on discs.
const PICTURES: [&str; 4] = ["dvb_subtitle", "dvd_subtitle", "hdmv_pgs_subtitle", "xsub"];

/// Subtitles that can be shown.
#[derive(Clone, Debug, FromRow, Serialize, ToSchema)]
pub struct Subtitle {
    /// For their address, which the description of `startPlayback` explains.
    pub id: String,
    /// As `Intl.DisplayNames` takes it, such as `en` or `pt-BR`. None: unknown.
    pub language: Option<String>,
    /// What the file calls them.
    pub title: Option<String>,
    /// Only for what someone who understands the sound can't: signs, or a few words in another language.
    pub is_forced: bool,
    /// They also say what else is to be heard, for the hard of hearing.
    pub is_for_deaf: bool,
}

/// All subtitles of a file.
pub struct Offer {
    pub subtitles: Vec<Subtitle>,
    /// It has some that are pictures, which the server can't send.
    pub has_pictures: bool,
}

/// Those in the file first, and then those beside it. The ID of one in the file is the number of its stream.
pub async fn of(
    db: &mut SqliteConnection,
    file: Option<&str>,
    tracks: &Tracks,
) -> sqlx::Result<Offer> {
    let is_text = |codec: &str| TEXT.contains(&codec);
    let inside = tracks.subtitles.iter().filter(|is| is_text(&is.codec));
    let mut subtitles: Vec<Subtitle> = inside
        .map(|is| Subtitle {
            id: is.index.to_string(),
            language: is.language.as_deref().and_then(languages::read),
            title: is.title.clone(),
            is_forced: is.is_forced,
            is_for_deaf: is.is_for_deaf(),
        })
        .collect();
    let beside: Vec<Subtitle> = sqlx::query_as(
        "SELECT id, language, title, is_forced, is_for_deaf FROM subtitle_files WHERE file_id = ? ORDER BY path",
    )
    .bind(file)
    .fetch_all(db)
    .await?;
    subtitles.extend(beside);
    let mut codecs = tracks.subtitles.iter().map(|is| &*is.codec);
    Ok(Offer {
        subtitles,
        has_pictures: codecs.any(|codec| PICTURES.contains(&codec)),
    })
}

/// Sends the subtitles with the ID in `name`, such as `3.vtt`, to whoever has the pass.
// ponytail: it only looks whether they are there. Sending them is the next step of this piece.
pub async fn send(
    State(app): State<App>,
    Id((pass, name)): Id<(String, String)>,
) -> Result<Response, Failure> {
    let not_there = || Failure::from(ErrorCode::NotFound);
    let id = name.strip_suffix(".vtt").ok_or_else(not_there)?;
    let file = playback::file_of_pass(&app, &Sha256::digest(pass).into()).await?;
    let offer = of(
        &mut *app.db.acquire().await?,
        Some(&file.id),
        &file.tracks(),
    )
    .await?;
    let mut all = offer.subtitles.iter();
    let _wanted = all.find(|is| is.id == id).ok_or_else(not_there)?;
    Err(not_there())
}
