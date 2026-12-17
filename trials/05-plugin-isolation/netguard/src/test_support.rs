//! Made-up DNS and a tiny local web server for the trial's tests.
//! Names end in `.test`, a suffix reserved for testing, so nothing real is hit.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, TcpListener};

/// Map test names to chosen addresses. Only `allowed.test` and `other.test`
/// point at the local test server; the rest point at private ranges.
pub fn fake_dns(host: &str) -> std::io::Result<Vec<IpAddr>> {
    let ips: &[&str] = match host {
        "allowed.test" | "other.test" => &["127.0.0.1"],
        "lan.test" => &["192.168.1.5"],
        "ten.test" => &["10.0.0.8"],
        "meta.test" => &["169.254.169.254"],
        "v6.test" => &["::1"],
        "mapped.test" => &["::ffff:127.0.0.1"],
        "mixed.test" => &["203.0.113.7", "10.0.0.1"],
        _ => return Err(std::io::ErrorKind::NotFound.into()),
    };
    Ok(ips.iter().map(|s| s.parse().unwrap()).collect())
}

/// Start a local server on a free port and return the port.
pub fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            // Drain headers so the client sees a clean reply.
            let mut h = String::new();
            while reader.read_line(&mut h).is_ok_and(|n| n > 2) {
                h.clear();
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/");
            let location = match path {
                "/to-self" => Some("/ok".to_string()),
                "/to-other" => Some(format!("http://other.test:{port}/ok")),
                "/to-loopback-ip" => Some(format!("http://127.0.0.1:{port}/ok")),
                "/to-lan" => Some(format!("http://lan.test:{port}/ok")),
                "/to-meta" => Some(format!("http://meta.test:{port}/ok")),
                _ => None,
            };
            let reply = match location {
                Some(l) => {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: {l}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                }
                None => "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
                    .to_string(),
            };
            let _ = (&stream).write_all(reply.as_bytes());
        }
    });
    port
}
