//! Trial 5 checks on Extism. Run ./build-plugins.sh first.

use std::time::{Duration, Instant};

use extism::{Manifest, PluginBuilder, Wasm};
use host_extism::{Limits, load, plugin_bytes};
use netguard::test_support::{fake_dns, serve};
use netguard::{Grant, Guard};

fn limits() -> Limits {
    Limits {
        memory_mib: 32,
        timeout: Duration::from_millis(200),
    }
}

fn no_net() -> Guard {
    Guard::new(Grant::default())
}

fn call(p: &mut extism::Plugin, f: &str, arg: &str) -> Result<String, extism::Error> {
    p.call::<&str, String>(f, arg)
}

#[test]
fn movie_info_round_trip() {
    let mut p = load(&plugin_bytes(), &limits(), no_net()).unwrap();
    assert_eq!(
        call(&mut p, "movie_info", "Big \"Test\" Pattern").unwrap(),
        r#"{"title":"Big \"Test\" Pattern","year":1999,"source":"sample-plugin"}"#
    );
}

#[test]
fn memory_cap_stops_plugin_and_host_survives() {
    let wasm = plugin_bytes();
    let mut p = load(&wasm, &limits(), no_net()).unwrap();
    assert!(
        call(&mut p, "grow", "4").is_ok(),
        "small allocation should fit"
    );
    let err = call(&mut p, "grow", "64").unwrap_err();
    println!("extism memory cap error: {err:#}");
    assert!(format!("{err:#}").contains("oom"), "{err:#}");
    // Host is still fine: a fresh instance works.
    let mut fresh = load(&wasm, &limits(), no_net()).unwrap();
    assert!(call(&mut fresh, "movie_info", "x").is_ok());
}

#[test]
fn time_cap_stops_infinite_loop() {
    let mut p = load(&plugin_bytes(), &limits(), no_net()).unwrap();
    let t = Instant::now();
    let err = call(&mut p, "spin", "").unwrap_err();
    let took = t.elapsed();
    println!("extism time cap: stopped after {took:?}: {err:#}");
    assert!(took < Duration::from_secs(2), "took {took:?}");
    assert!(format!("{err:#}").contains("timeout"), "{err:#}");
}

#[test]
fn time_cap_does_not_cut_a_wasi_sleep_short() {
    let mut p = load(&plugin_bytes(), &limits(), no_net()).unwrap();
    let t = Instant::now();
    let got = call(&mut p, "sleep", "1000");
    let took = t.elapsed();
    println!("extism sleep 1000 ms under a 200 ms cap: {took:?}: {got:?}");
    // Finding, not a pass: the host carries out the sleep, and the time cap
    // only stops plugin code, so the call holds a host thread for the full
    // second.
    assert!(took >= Duration::from_millis(1000), "took {took:?}");
}

#[test]
fn no_ambient_files_env_or_sockets() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut p = load(&plugin_bytes(), &limits(), no_net()).unwrap();
    let file = call(&mut p, "probe_file", "/etc/hostname").unwrap();
    let env = call(&mut p, "probe_env", "PATH").unwrap();
    let sock = call(&mut p, "probe_socket", &addr).unwrap();
    let clock = call(&mut p, "probe_clock", "").unwrap();
    println!("extism probes: file={file} | env={env} | socket={sock} | clock={clock}");
    assert!(file.starts_with("blocked"), "{file}");
    assert!(
        env.starts_with("blocked") && env.ends_with(" 0 vars visible"),
        "{env}"
    );
    assert!(sock.starts_with("blocked"), "{sock}");
    // Finding, not a pass: with WASI on, Extism gives the real wall clock and
    // the host cannot swap in a coarser one.
    assert!(clock.starts_with("open"), "{clock}");
}

#[test]
fn without_wasi_the_plugin_has_no_clock_at_all() {
    // A plugin built for wasm32-unknown-unknown imports nothing but Extism's
    // own functions, so WASI can stay off.
    let path = host_extism::PLUGIN_PATH.replace("wasm32-wasip1", "wasm32-unknown-unknown");
    let bare = std::fs::read(path).unwrap();
    let manifest = Manifest::new([Wasm::data(bare)]);
    let guard = extism::UserData::new(no_net());
    let mut p = PluginBuilder::new(manifest)
        .with_wasi(false)
        .with_function(
            "http_get",
            [extism::PTR],
            [extism::PTR],
            guard,
            host_extism::http_get,
        )
        .build()
        .unwrap();
    assert!(call(&mut p, "movie_info", "x").is_ok());
    // std has no clock on this target: the call fails instead of answering.
    let clock = call(&mut p, "probe_clock", "");
    println!("extism no-WASI clock: {clock:?}");
    assert!(!matches!(&clock, Ok(s) if s.starts_with("open")));

    // And a WASI-built plugin is refused when WASI is off.
    let manifest = Manifest::new([Wasm::data(plugin_bytes())]);
    assert!(
        PluginBuilder::new(manifest)
            .with_wasi(false)
            .build()
            .is_err()
    );
}

#[test]
fn http_get_only_reaches_granted_sites() {
    let port = serve();
    let grant = Grant {
        sites: [
            "allowed.test",
            "lan.test",
            "meta.test",
            "v6.test",
            "127.0.0.1",
        ]
        .map(String::from)
        .to_vec(),
        home_network: vec!["allowed.test".into()],
    };
    let mut p = load(
        &plugin_bytes(),
        &limits(),
        Guard::with_resolver(grant, fake_dns),
    )
    .unwrap();
    let ok = call(&mut p, "fetch", &format!("http://allowed.test:{port}/ok")).unwrap();
    assert_eq!(ok, "ok:hello");
    for url in [
        format!("http://other.test:{port}/ok"),
        format!("http://127.0.0.1:{port}/ok"),
        format!("http://10.0.0.8:{port}/ok"),
        format!("http://192.168.1.5:{port}/ok"),
        "http://169.254.169.254/latest".to_string(),
        format!("http://[::1]:{port}/ok"),
        format!("http://lan.test:{port}/ok"),
        format!("http://meta.test:{port}/ok"),
        format!("http://v6.test:{port}/ok"),
        format!("http://allowed.test:{port}/to-other"),
        format!("http://allowed.test:{port}/to-loopback-ip"),
        format!("http://allowed.test:{port}/to-lan"),
    ] {
        let got = call(&mut p, "fetch", &url).unwrap();
        assert!(got.starts_with("denied:"), "{url} gave {got}");
    }
    // A plugin granted nothing gets nothing.
    let mut none = load(&plugin_bytes(), &limits(), no_net()).unwrap();
    let got = call(
        &mut none,
        "fetch",
        &format!("http://allowed.test:{port}/ok"),
    )
    .unwrap();
    assert!(got.starts_with("denied:"), "{got}");
}
