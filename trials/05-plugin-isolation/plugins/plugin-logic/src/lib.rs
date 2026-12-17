//! The sample plugin's behaviour, shared by the Extism and Wasmtime wrappers so
//! both engines run the same code. Several functions misbehave on purpose.

use std::io::Read;

/// The movie-info hook: answer with a small JSON object for a title.
pub fn movie_info(title: &str) -> String {
    let escaped: String = title
        .chars()
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            c if (c as u32) < 0x20 => format!("\\u{:04x}", c as u32).chars().collect(),
            c => vec![c],
        })
        .collect();
    format!(r#"{{"title":"{escaped}","year":1999,"source":"sample-plugin"}}"#)
}

/// Allocate and touch `mb` mebibytes. Used to hit the memory cap.
pub fn grow(mb: u32) -> u64 {
    let mut v: Vec<u8> = Vec::new();
    for _ in 0..mb {
        v.extend(std::iter::repeat_n(1u8, 1 << 20));
    }
    v.iter().map(|b| *b as u64).sum()
}

/// Loop forever. Used to hit the time cap.
pub fn spin() -> u64 {
    let mut n: u64 = 0;
    loop {
        n = std::hint::black_box(n.wrapping_add(1));
    }
}

/// Try to read a file without being given one.
pub fn probe_file(path: &str) -> String {
    match std::fs::File::open(path) {
        Ok(mut f) => {
            let mut s = String::new();
            match f.read_to_string(&mut s) {
                Ok(n) => format!("open: read {n} bytes"),
                Err(e) => format!("blocked: {e}"),
            }
        }
        Err(e) => format!("blocked: {e}"),
    }
}

/// Try to read an environment variable, and count all visible ones.
pub fn probe_env(name: &str) -> String {
    let count = std::env::vars().count();
    match std::env::var(name) {
        Ok(v) => format!("open: {name} has {} bytes, {count} vars visible", v.len()),
        Err(e) => format!("blocked: {e}, {count} vars visible"),
    }
}

/// Read the wall clock, which a plugin could use to time things. On a target
/// with no clock this traps, which the host sees as a failed call.
pub fn probe_clock() -> String {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => format!("open: {} s since 1970", d.as_secs()),
        Err(_) => "open: before 1970".into(),
    }
}

/// Try to open a TCP connection on its own.
pub fn probe_socket(addr: &str) -> String {
    match std::net::TcpStream::connect(addr) {
        Ok(_) => "open: connected".into(),
        Err(e) => format!("blocked: {e}"),
    }
}
