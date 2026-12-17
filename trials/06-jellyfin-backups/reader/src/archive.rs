//! Opens a zip archive with limits: entry count, per-entry size, total size and safe paths.
//! Sizes are checked twice: the sizes the archive declares, and the bytes really read, because a
//! hostile archive can declare small sizes and inflate to far more.

use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use zip::ZipArchive;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_entries: usize,
    /// Largest single entry, after decompression.
    pub max_entry_bytes: u64,
    /// Sum of every entry, after decompression.
    pub max_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        // ponytail: fixed defaults sized for a home server's backup. A library with tens of
        // thousands of extracted subtitles could pass 200k entries; stage 5 should make these
        // settings and show them in the refusal message.
        Self {
            max_entries: 200_000,
            max_entry_bytes: 2 << 30,
            max_total_bytes: 64 << 30,
        }
    }
}

pub struct SafeZip {
    zip: ZipArchive<File>,
    names: BTreeSet<String>,
    limits: Limits,
}

impl SafeZip {
    /// Opens the archive and checks every entry's name and declared size before anything is read.
    pub fn open(path: &Path, limits: Limits) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut zip = ZipArchive::new(file).context("not a readable zip archive")?;
        if zip.len() > limits.max_entries {
            bail!(
                "archive has {} entries, the limit is {}",
                zip.len(),
                limits.max_entries
            );
        }
        let mut names = BTreeSet::new();
        let mut total: u64 = 0;
        for i in 0..zip.len() {
            let entry = zip.by_index(i)?;
            let name = entry.name()?.to_string();
            if entry.is_symlink() {
                bail!("archive entry {name:?} is a symbolic link");
            }
            // Checked on the raw name as well as enclosed_name(): the zip library quietly treats a
            // leading "/" as relative. A colon is only refused as a drive letter ("C:"), since
            // playlist and collection folder names may hold one.
            let raw_bad = name.starts_with('/')
                || name.contains(['\\', '\0'])
                || name.as_bytes().get(1) == Some(&b':')
                || name.split('/').any(|p| p == "..");
            if raw_bad || entry.enclosed_name().is_none() {
                bail!("archive entry {name:?} has an unsafe path");
            }
            if entry.size() > limits.max_entry_bytes {
                bail!(
                    "archive entry {name:?} is {} bytes, the limit is {}",
                    entry.size(),
                    limits.max_entry_bytes
                );
            }
            total = total.saturating_add(entry.size());
            if total > limits.max_total_bytes {
                bail!(
                    "archive unpacks to more than {} bytes",
                    limits.max_total_bytes
                );
            }
            if !entry.is_dir() && !names.insert(name.clone()) {
                bail!("archive has two entries named {name:?}");
            }
        }
        Ok(Self { zip, names, limits })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    pub fn names_under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.names.iter().filter(move |n| n.starts_with(prefix))
    }

    /// Reads one entry into memory, refusing it if the real bytes pass its declared size or the limit.
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        let mut entry = self
            .zip
            .by_name(name)
            .with_context(|| format!("archive has no {name}"))?;
        let declared = entry.size();
        let cap = declared.min(self.limits.max_entry_bytes);
        let mut buf = Vec::with_capacity(cap.min(64 << 20) as usize);
        (&mut entry).take(cap + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > cap {
            bail!("archive entry {name:?} holds more bytes than it declares");
        }
        Ok(buf)
    }
}
