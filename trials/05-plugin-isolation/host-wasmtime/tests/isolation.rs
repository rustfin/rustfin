//! Trial 5 checks on plain Wasmtime. Run ./build-plugins.sh first.

use std::time::{Duration, Instant};

use host_wasmtime::{Host, Instance, Limits, plugin_bytes};
use netguard::test_support::{fake_dns, serve};
use netguard::{Grant, Guard};

fn limits() -> Limits {
    Limits {
        memory_mib: 32,
        timeout: Duration::from_millis(200),
    }
}

fn start(host: &Host, guard: Guard) -> Instance {
    host.start(&limits(), guard).unwrap()
}

fn no_net() -> Guard {
    Guard::new(Grant::default())
}

#[test]
fn movie_info_round_trip() {
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, no_net());
    let got = i
        .call(|p, s| p.call_movie_info(s, "Big \"Test\" Pattern"))
        .unwrap();
    assert_eq!(
        got,
        r#"{"title":"Big \"Test\" Pattern","year":1999,"source":"sample-plugin"}"#
    );
}

#[test]
fn memory_cap_stops_plugin_and_host_survives() {
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, no_net());
    assert!(
        i.call(|p, s| p.call_grow(s, 4)).is_ok(),
        "small allocation should fit"
    );
    let err = i.call(|p, s| p.call_grow(s, 64)).unwrap_err();
    println!("wasmtime memory cap error: {err:#}");
    assert!(format!("{err:#}").contains("growing memory"), "{err:#}");
    let mut fresh = start(&host, no_net());
    assert!(fresh.call(|p, s| p.call_movie_info(s, "x")).is_ok());
}

#[test]
fn time_cap_stops_infinite_loop() {
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, no_net());
    let t = Instant::now();
    let err = i.call(|p, s| p.call_spin(s)).unwrap_err();
    let took = t.elapsed();
    println!("wasmtime time cap: stopped after {took:?}: {err:#}");
    assert!(took < Duration::from_secs(2), "took {took:?}");
    assert!(format!("{err:#}").contains("interrupt"), "{err:#}");
}

#[test]
fn time_cap_does_not_cut_a_wasi_sleep_short() {
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, no_net());
    let t = Instant::now();
    let got = i.call(|p, s| p.call_sleep(s, 1000));
    let took = t.elapsed();
    println!("wasmtime sleep 1000 ms under a 200 ms cap: {took:?}: {got:?}");
    // Finding, not a pass: the sync WASI linker carries out the sleep on the
    // host, and epoch interruption only fires once plugin code runs again.
    assert!(took >= Duration::from_millis(1000), "took {took:?}");
}

#[test]
fn no_ambient_files_env_sockets_or_clock() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, no_net());
    let file = i
        .call(|p, s| p.call_probe_file(s, "/etc/hostname"))
        .unwrap();
    let env = i.call(|p, s| p.call_probe_env(s, "PATH")).unwrap();
    let sock = i.call(|p, s| p.call_probe_socket(s, &addr)).unwrap();
    let clock = i.call(|p, s| p.call_probe_clock(s)).unwrap();
    println!("wasmtime probes: file={file} | env={env} | socket={sock} | clock={clock}");
    assert!(file.starts_with("blocked"), "{file}");
    assert!(
        env.starts_with("blocked") && env.ends_with(" 0 vars visible"),
        "{env}"
    );
    assert!(sock.starts_with("blocked"), "{sock}");
    assert_eq!(clock, "open: 0 s since 1970", "the host's frozen clock");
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
    let host = Host::new(&plugin_bytes()).unwrap();
    let mut i = start(&host, Guard::with_resolver(grant, fake_dns));
    let ok = i.call(|p, s| p.call_fetch(s, &format!("http://allowed.test:{port}/ok")));
    assert_eq!(ok.unwrap(), Ok("hello".into()));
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
        let got = i.call(|p, s| p.call_fetch(s, &url)).unwrap();
        assert!(
            matches!(&got, Err(e) if e.starts_with("denied:")),
            "{url} gave {got:?}"
        );
    }
    let mut none = start(&host, no_net());
    let got = none
        .call(|p, s| p.call_fetch(s, &format!("http://allowed.test:{port}/ok")))
        .unwrap();
    assert!(
        matches!(&got, Err(e) if e.starts_with("denied:")),
        "{got:?}"
    );
}
