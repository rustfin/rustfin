//! Trial 5 numbers for Wasmtime: compile time, start time, per-call cost of the
//! movie-info hook and of a refused host call, and memory per instance.
//! Run: cargo run --release -p host-wasmtime --example bench_wasmtime

use std::time::{Duration, Instant};

use host_wasmtime::{Host, Limits, plugin_bytes};
use netguard::{Grant, Guard};

fn rss_kib() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    pages * 4
}

fn main() {
    let wasm = plugin_bytes();
    let limits = Limits {
        memory_mib: 32,
        timeout: Duration::from_secs(1),
    };
    let guard = || Guard::new(Grant::default());

    let t = Instant::now();
    let host = Host::new(&wasm).unwrap();
    println!("compile: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);

    let t = Instant::now();
    let mut i = host.start(&limits, guard()).unwrap();
    i.call(|p, s| p.call_movie_info(s, "warm up")).unwrap();
    println!(
        "first start + first call: {:.0} us",
        t.elapsed().as_secs_f64() * 1e6
    );

    const N: u32 = 20_000;
    let t = Instant::now();
    for _ in 0..N {
        i.call(|p, s| p.call_movie_info(s, "Test Pattern")).unwrap();
    }
    println!(
        "movie_info call: {:.2} us",
        t.elapsed().as_secs_f64() * 1e6 / N as f64
    );
    let t = Instant::now();
    for _ in 0..N {
        let _ = i
            .call(|p, s| p.call_fetch(s, "http://not-granted.test/"))
            .unwrap();
    }
    println!(
        "refused http_get round trip: {:.2} us",
        t.elapsed().as_secs_f64() * 1e6 / N as f64
    );

    const M: usize = 200;
    let before = rss_kib();
    let t = Instant::now();
    let mut keep = Vec::with_capacity(M);
    for _ in 0..M {
        let mut i = host.start(&limits, guard()).unwrap();
        i.call(|p, s| p.call_movie_info(s, "x")).unwrap();
        keep.push(i);
    }
    let took = t.elapsed();
    println!(
        "start + first call, average of {M}: {:.0} us",
        took.as_secs_f64() * 1e6 / M as f64
    );
    println!(
        "memory per live instance: {} KiB",
        (rss_kib() - before) / M as u64
    );
}
