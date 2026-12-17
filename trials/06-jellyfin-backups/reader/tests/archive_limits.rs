//! Hostile archives must be refused before anything is unpacked: paths that climb out, absolute
//! paths, too many or too large entries, and entries that inflate past the size they declare.

use jf_backup_reader::archive::{Limits, SafeZip};
use std::io::Write;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn open(bytes: &[u8], limits: Limits) -> anyhow::Result<SafeZip> {
    let dir = tempfile::tempdir()?;
    let p = dir.path().join("a.zip");
    std::fs::write(&p, bytes)?;
    SafeZip::open(&p, limits)
}

fn err(r: anyhow::Result<SafeZip>) -> String {
    match r {
        Ok(_) => panic!("archive was accepted"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_normal_archive_opens_and_reads() {
    let mut z = open(
        &zip_with(&[("manifest.json", b"{}"), ("Data/x/y.txt", b"hello")]),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(z.read("Data/x/y.txt").unwrap(), b"hello");
}

#[test]
fn paths_that_leave_the_archive_are_refused() {
    for bad in [
        "../evil.txt",
        "Data/../../evil.txt",
        "/etc/evil.txt",
        "Data\\..\\evil.txt",
        "C:/evil.txt",
    ] {
        let msg = err(open(&zip_with(&[(bad, b"x")]), Limits::default()));
        assert!(msg.contains("unsafe path"), "{bad}: {msg}");
    }
}

#[test]
fn too_many_or_too_large_entries_are_refused() {
    let small = Limits {
        max_entries: 2,
        max_entry_bytes: 100,
        max_total_bytes: 150,
    };
    assert!(
        err(open(
            &zip_with(&[("a", b""), ("b", b""), ("c", b"")]),
            small.clone()
        ))
        .contains("entries")
    );
    assert!(err(open(&zip_with(&[("a", &[0u8; 101])]), small.clone())).contains("limit is 100"));
    assert!(
        err(open(
            &zip_with(&[("a", &[0u8; 80]), ("b", &[0u8; 80])]),
            small
        ))
        .contains("unpacks to more")
    );
}

#[test]
fn an_entry_that_inflates_past_its_declared_size_is_refused() {
    let mut bytes = zip_with(&[("big.json", &[b'A'; 100_000])]);
    // Rewrite the declared uncompressed size to 10 bytes in the local header and the central
    // directory, the way a zip bomb hides its real size.
    let patch = |bytes: &mut Vec<u8>, sig: &[u8], off: usize| {
        let at = bytes.windows(4).position(|w| w == sig).unwrap();
        bytes[at + off..at + off + 4].copy_from_slice(&10u32.to_le_bytes());
    };
    patch(&mut bytes, b"PK\x03\x04", 22);
    patch(&mut bytes, b"PK\x01\x02", 24);
    let mut z = open(&bytes, Limits::default()).expect("declared sizes look fine");
    // zip 9 stops at the declared size itself ("larger than its declared uncompressed size");
    // SafeZip::read has its own check behind that in case a future version doesn't.
    let msg = format!("{:#}", z.read("big.json").unwrap_err());
    assert!(msg.contains("declare"), "{msg}");
}
