//! Two ways into the same data. A 10.11+ backup archive holds each database table as a JSON file
//! (Database/<Table>.json); a stopped data-folder copy holds the SQLite files. Both are presented
//! as "table rows as JSON objects" plus "files by their archive name", so one reader serves both.

use crate::archive::{Limits, SafeZip};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub trait Source {
    /// Every row of a table; an absent table reads as no rows.
    fn table<T: DeserializeOwned>(&mut self, name: &str) -> Result<Vec<T>>;
    /// A file by its archive-style name (Data/..., Root/..., Config/...).
    fn file(&mut self, name: &str) -> Result<Option<Vec<u8>>>;
    fn files_under(&self, prefix: &str) -> Vec<String>;
    fn has(&self, name: &str) -> bool;
}

pub fn strip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)
}

pub struct ZipSource(pub SafeZip);

impl ZipSource {
    pub fn open(path: &Path, limits: Limits) -> Result<Self> {
        Ok(Self(SafeZip::open(path, limits)?))
    }
}

impl Source for ZipSource {
    fn table<T: DeserializeOwned>(&mut self, name: &str) -> Result<Vec<T>> {
        let entry = format!("Database/{name}.json");
        if !self.0.contains(&entry) {
            return Ok(Vec::new());
        }
        let raw = self.0.read(&entry)?;
        serde_json::from_slice(strip_bom(&raw)).with_context(|| format!("reading {entry}"))
    }
    fn file(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        if !self.0.contains(name) {
            return Ok(None);
        }
        self.0.read(name).map(Some)
    }
    fn files_under(&self, prefix: &str) -> Vec<String> {
        self.0.names_under(prefix).cloned().collect()
    }
    fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// Copies a SQLite database (and its -wal/-shm side files) to a private temporary folder and opens
/// the copy, so Jellyfin's own files are never written to, even by SQLite's recovery on open.
pub fn open_db_copy(db: &Path, tmp: &Path) -> Result<Connection> {
    let name = db.file_name().context("database path has no file name")?;
    for suffix in ["", "-wal", "-shm"] {
        let mut from = db.as_os_str().to_owned();
        from.push(suffix);
        let from = PathBuf::from(from);
        if from.exists() {
            let mut to = tmp.join(name).into_os_string();
            to.push(suffix);
            fs::copy(&from, PathBuf::from(to))
                .with_context(|| format!("copying {}", from.display()))?;
        }
    }
    let conn = Connection::open_with_flags(tmp.join(name), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    Ok(conn)
}

/// Turns .NET's 16-byte GUID layout (first three groups little-endian) into the usual text form.
pub fn dotnet_guid(b: &[u8]) -> Option<String> {
    let b: [u8; 16] = b.try_into().ok()?;
    let h = |r: &[u8]| r.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let rev = |r: &[u8]| h(&r.iter().rev().copied().collect::<Vec<_>>());
    Some(format!(
        "{}-{}-{}-{}-{}",
        rev(&b[0..4]),
        rev(&b[4..6]),
        rev(&b[6..8]),
        h(&b[8..10]),
        h(&b[10..16])
    ))
}

/// Every row of a table as a JSON object. Table names come only from this crate's own constants.
pub fn sqlite_rows(conn: &Connection, table: &str) -> Result<Vec<Value>> {
    if !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("bad table name {table:?}");
    }
    let exists: bool = conn.query_row(
        "select count(*) > 0 from sqlite_master where type = 'table' and name = ?1",
        [table],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!("select * from \"{table}\""))?;
    let cols: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let rows = stmt.query_map([], |r| {
        let mut m = Map::new();
        for (i, c) in cols.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => n.into(),
                ValueRef::Real(f) => f.into(),
                ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
                ValueRef::Blob(b) => dotnet_guid(b).map(Value::from).unwrap_or(Value::Null),
            };
            m.insert(c.clone(), v);
        }
        Ok(Value::Object(m))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A stopped Jellyfin's data folder (the official Docker image's /config, or a package install's
/// data folder with config/ inside).
pub struct FolderSource {
    pub root: PathBuf,
    pub db: Connection,
    pub library_db: Option<Connection>,
    _tmp: tempfile::TempDir,
}

impl FolderSource {
    pub fn open(root: &Path) -> Result<Self> {
        let main = root.join("data/jellyfin.db");
        if !main.is_file() {
            bail!(
                "{} has no data/jellyfin.db; is this a Jellyfin data folder?",
                root.display()
            );
        }
        let tmp = tempfile::tempdir()?;
        let db = open_db_copy(&main, tmp.path())?;
        let lib = root.join("data/library.db");
        let library_db = if lib.is_file() {
            Some(open_db_copy(&lib, tmp.path())?)
        } else {
            None
        };
        Ok(Self {
            root: root.to_path_buf(),
            db,
            library_db,
            _tmp: tmp,
        })
    }

    /// Archive-style name -> path in the folder.
    fn path_of(&self, name: &str) -> Option<PathBuf> {
        let rel = if let Some(r) = name.strip_prefix("Data/metadata/") {
            format!("metadata/{r}")
        } else if let Some(r) = name.strip_prefix("Data/") {
            format!("data/{r}")
        } else if let Some(r) = name.strip_prefix("Root/") {
            format!("root/{r}")
        } else {
            format!("config/{}", name.strip_prefix("Config/")?)
        };
        if rel.split('/').any(|p| p == ".." || p.is_empty()) {
            return None;
        }
        Some(self.root.join(rel))
    }
}

impl Source for FolderSource {
    fn table<T: DeserializeOwned>(&mut self, name: &str) -> Result<Vec<T>> {
        sqlite_rows(&self.db, name)?
            .into_iter()
            .map(|v| serde_json::from_value(v).with_context(|| format!("reading table {name}")))
            .collect()
    }
    fn file(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        match self.path_of(name) {
            Some(p) if p.symlink_metadata().map(|m| m.is_file()).unwrap_or(false) => {
                Ok(Some(fs::read(p)?))
            }
            _ => Ok(None),
        }
    }
    fn files_under(&self, prefix: &str) -> Vec<String> {
        let Some(dir) = self.path_of(prefix.trim_end_matches('/')) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![(dir, prefix.trim_end_matches('/').to_string())];
        while let Some((d, name)) = stack.pop() {
            let Ok(rd) = fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                let child = format!("{name}/{}", e.file_name().to_string_lossy());
                // Symbolic links are skipped, never followed.
                if ft.is_dir() {
                    stack.push((e.path(), child));
                } else if ft.is_file() {
                    out.push(child);
                }
            }
        }
        out.sort();
        out
    }
    fn has(&self, name: &str) -> bool {
        self.path_of(name)
            .is_some_and(|p| p.symlink_metadata().map(|m| m.is_file()).unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotnet_guid_bytes_read_in_the_right_order() {
        // Bytes as Jellyfin 10.10 stored them in library.db for an item the API calls
        // c5143c3d-5abe-c4f4-f221-d702b942a760.
        let blob = [
            0x3d, 0x3c, 0x14, 0xc5, 0xbe, 0x5a, 0xf4, 0xc4, 0xf2, 0x21, 0xd7, 0x02, 0xb9, 0x42,
            0xa7, 0x60,
        ];
        assert_eq!(
            dotnet_guid(&blob).unwrap(),
            "c5143c3d-5abe-c4f4-f221-d702b942a760"
        );
        assert_eq!(dotnet_guid(&blob[..15]), None);
    }
}
