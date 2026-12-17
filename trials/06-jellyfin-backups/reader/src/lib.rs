//! Trial 6 prototype: reads a Jellyfin backup (10.11+ archive) or a stopped data-folder copy
//! (10.10 or later) and returns everything Rustfin's move-over tool (stage 5) needs. Clean-room:
//! built only from Jellyfin's public docs and API reference, a running Jellyfin used through its
//! API, and the data files it writes.

pub mod archive;
pub mod model;
pub mod read;
pub mod source;

use anyhow::{Context, Result, bail};
use model::Export;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    server_version: String,
    backup_engine_version: Option<String>,
    options: BTreeMap<String, bool>,
}

/// Opens a backup archive (.zip) or a data folder and reads it.
pub fn open(path: &Path, limits: archive::Limits) -> Result<Export> {
    let mut ex = Export::default();
    if path.is_dir() {
        let mut src = source::FolderSource::open(path)?;
        if src.library_db.is_some() {
            ex.source = "data-folder copy, 10.10 layout (library.db + jellyfin.db)".into();
            read::read_10_10(&mut src, &mut ex)?;
        } else {
            ex.source = "data-folder copy, 10.11+ layout (jellyfin.db)".into();
            read::read_current(&mut src, &mut ex)?;
        }
        return Ok(ex);
    }
    let mut src = source::ZipSource::open(path, limits)?;
    let raw = source::Source::file(&mut src, "manifest.json")?
        .context("archive has no manifest.json; not a Jellyfin backup")?;
    let m: Manifest =
        serde_json::from_slice(source::strip_bom(&raw)).context("reading manifest.json")?;
    // Only the backup engine this trial saw is accepted; a new one must be checked before use.
    if m.backup_engine_version.as_deref() != Some("0.2.0") {
        bail!(
            "backup engine {:?} has not been tested",
            m.backup_engine_version
        );
    }
    ex.source = format!(
        "backup archive, engine {}",
        m.backup_engine_version.unwrap_or_default()
    );
    ex.server_version = Some(m.server_version);
    ex.options = Some(m.options);
    read::read_current(&mut src, &mut ex)?;
    Ok(ex)
}
