// Command line for the trial 2/4/8 prototype: cert, dns, serve and net. See the folder's README.
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use trial_home_access::{cert, dns, media, netcheck, pass, server};

#[derive(Parser)]
#[command(about = "Stage 0 trials 2, 4 and 8: HTTPS at home, casting passes, outside access")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Get a wildcard certificate for the trial domain (Let's Encrypt staging unless --production).
    Cert {
        /// The trial domain, the zone on Cloudflare.
        #[arg(long, required_unless_present = "account_only")]
        zone: Option<String>,
        /// Folder for fullchain.pem and privkey.pem.
        #[arg(long, default_value = "certs")]
        out: PathBuf,
        #[arg(long)]
        production: bool,
        /// Only make a throwaway ACME account, to prove the client reaches the CA. Needs no domain.
        #[arg(long)]
        account_only: bool,
    },
    /// Make or remove the trial hostnames (DNS only, never proxied).
    Dns {
        #[command(subcommand)]
        op: DnsOp,
    },
    /// Serve the test page and stream over HTTPS.
    Serve {
        #[arg(long, default_value = "certs")]
        cert_dir: PathBuf,
        #[arg(long, default_value = "[::]:8443")]
        addr: SocketAddr,
        /// Also serve plain HTTP here, for the "does the Chromecast play plain http" check (T2-d).
        #[arg(long)]
        http_addr: Option<SocketAddr>,
    },
    /// Check the home network for outside access: CGNAT verdict, port mapping, DDNS, outside check.
    Net {
        /// Trial domain for DDNS and the outside link. Without it, only the checks run.
        #[arg(long)]
        zone: Option<String>,
        /// Label for the outside hostname. Random when not given.
        #[arg(long)]
        label: Option<String>,
        /// Port the server listens on here.
        #[arg(long, default_value_t = 8443)]
        port: u16,
        /// Port to open on the router. Defaults to --port.
        #[arg(long)]
        external_port: Option<u16>,
        /// Seconds the router keeps the mapping. Short, so a forgotten mapping closes itself.
        #[arg(long, default_value_t = 7200)]
        lease: u32,
        /// Skip asking the router to open a port.
        #[arg(long)]
        no_map: bool,
        #[arg(long, default_value = netcheck::ECHO_URL)]
        echo_url: String,
        /// With a certificate, also serve and run the outside check and hairpin test.
        #[arg(long)]
        cert_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum DnsOp {
    /// Make hostname A (public A record to the LAN IPv4) and B (AAAA to the global IPv6), and pick
    /// a label for C (the router's own local DNS record, added by hand).
    Add {
        #[arg(long)]
        zone: String,
        #[arg(long)]
        lan_ip: Option<IpAddr>,
        #[arg(long)]
        ipv6: Option<IpAddr>,
    },
    /// List the records this tool made.
    List {
        #[arg(long)]
        zone: String,
    },
    /// Delete every record this tool made.
    Delete {
        #[arg(long)]
        zone: String,
    },
}

fn env_secs(key: &str, default: u64) -> Duration {
    Duration::from_secs(
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default),
    )
}

async fn cloudflare(zone: &str) -> anyhow::Result<dns::Cloudflare> {
    let token = std::env::var("CF_API_TOKEN").context("set CF_API_TOKEN (never printed)")?;
    dns::Cloudflare::connect(dns::Cloudflare::API, token, zone).await
}

fn build_state(outside: Option<server::OutsideCheck>) -> anyhow::Result<Arc<server::AppState>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let media_dir = std::env::var("TRIAL_MEDIA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("media"));
    // A 10 minute loop by default: long enough to pause, resume and seek during the sitting.
    let secs = env_secs("TRIAL_VIDEO_SECS", 600).as_secs() as u32;
    eprintln!("making the test video (first run only)");
    let video = media::ensure_video(&media_dir, secs)?;
    let idle = env_secs("PASS_IDLE_SECS", 1800);
    let cap = env_secs("PASS_CAP_SECS", 4 * 3600);
    eprintln!(
        "passes: idle timeout {}s, hard cap {}s",
        idle.as_secs(),
        cap.as_secs()
    );
    Ok(server::AppState::new(server::Config {
        duration: media::probe_duration(&video)?,
        video,
        work_dir: media_dir.join("work"),
        idle,
        cap,
        receiver_id: std::env::var("CAST_RECEIVER_APP_ID")
            .ok()
            .filter(|s| !s.is_empty()),
        outside,
    })?)
}

async fn serve_tls(
    state: Arc<server::AppState>,
    cert_dir: &Path,
    addr: SocketAddr,
    http_addr: Option<SocketAddr>,
) -> anyhow::Result<()> {
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(
        cert_dir.join("fullchain.pem"),
        cert_dir.join("privkey.pem"),
    )
    .await
    .context("reading the certificate; run `cert` first")?;
    let app = server::app(state);
    if let Some(h) = http_addr {
        let plain = app.clone();
        eprintln!("plain HTTP on http://{h}");
        tokio::spawn(async move {
            axum_server::bind(h)
                .serve(plain.into_make_service_with_connect_info::<SocketAddr>())
                .await
        });
    }
    eprintln!("HTTPS on port {}; request log follows", addr.port());
    axum_server::bind_rustls(addr, tls)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

fn print_qr(url: &str) {
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => println!(
            "{}",
            code.render::<qrcode::render::unicode::Dense1x2>()
                .quiet_zone(true)
                .build()
        ),
        Err(e) => eprintln!("no QR code: {e}"),
    }
}

#[allow(clippy::too_many_arguments)]
async fn net(
    zone: Option<String>,
    label: Option<String>,
    port: u16,
    external_port: Option<u16>,
    lease: u32,
    no_map: bool,
    echo_url: String,
    cert_dir: Option<PathBuf>,
) -> anyhow::Result<()> {
    let lan = netcheck::lan_ipv4();
    let v6 = netcheck::global_ipv6();
    println!("this machine: LAN IPv4 {lan:?}, global IPv6 {v6:?}");
    let upnp = match netcheck::upnp_router().await {
        Ok(r) => {
            println!(
                "UPnP router found at {}, outside address {:?}",
                r.gateway.addr, r.wan
            );
            Some(r)
        }
        Err(e) => {
            println!("no UPnP answer from the router ({e})");
            None
        }
    };
    let public = match netcheck::public_ipv4(&echo_url).await {
        Ok(ip) => Some(ip),
        Err(e) => {
            println!("could not reach the echo service: {e}");
            None
        }
    };
    println!("public address seen from outside: {public:?}");
    let verdict = netcheck::classify(upnp.as_ref().and_then(|r| r.wan), public);
    println!("\nVERDICT ({verdict:?}): {}\n", verdict.plain());

    let ext = external_port.unwrap_or(port);
    let mut mapping = None;
    if !no_map {
        match lan {
            Some(IpAddr::V4(lan4)) => {
                match netcheck::map_port(upnp.as_ref(), lan4, port, ext, lease).await {
                    Ok(m) => {
                        println!("port mapping by {}: {}", m.method, m.detail);
                        mapping = Some(m);
                    }
                    Err(e) => {
                        println!(
                            "The router would not open a port ({e}).\n\
                             Fix: turn on UPnP or NAT-PMP in the router's settings, or forward \
                             TCP port {ext} to {lan4} port {port} by hand, then run this again."
                        );
                    }
                }
            }
            _ => println!("no LAN IPv4 address, so no port mapping"),
        }
    }
    let ext = mapping.as_ref().map_or(ext, |m| m.external_port);

    let (Some(zone), Some(public)) = (zone, public) else {
        return Ok(());
    };
    let cf = cloudflare(&zone).await?;
    let host = format!("{}.{zone}", label.unwrap_or_else(dns::random_label));
    let changed = cf.upsert_a(&host, &public.to_string()).await?;
    println!(
        "DDNS: outside name points at the public address ({})",
        if changed { "updated" } else { "already right" }
    );

    let Some(cert_dir) = cert_dir else {
        return Ok(());
    };
    let token = pass::new_token();
    let nonce = pass::new_token();
    let state = build_state(Some(server::OutsideCheck {
        token: token.clone(),
        own_public: Some(public),
        hairpin_nonce: nonce.clone(),
    }))?;
    let addr: SocketAddr = format!("[::]:{port}").parse()?;
    let server = tokio::spawn({
        let cert_dir = cert_dir.clone();
        async move { serve_tls(state, &cert_dir, addr, None).await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;

    let url = format!("https://{host}:{ext}/check?token={token}");
    println!(
        "\nOutside check: turn OFF Wi-Fi on the phone, then open this link or scan the code:\n{url}\n"
    );
    print_qr(&url);

    // Hairpin: call our own outside name from inside. It only answers with the nonce if the router
    // loops the request back to this server.
    let hairpin = reqwest::Client::builder()
        .resolve(&host, SocketAddr::new(public, ext))
        .timeout(Duration::from_secs(8))
        .build()?
        .get(format!("https://{host}:{ext}/hairpin?nonce={nonce}"))
        .send()
        .await;
    let looped = match hairpin {
        Ok(r) => r.text().await.is_ok_and(|t| t == nonce),
        Err(_) => false,
    };
    println!(
        "hairpin: {}",
        if looped {
            "the router loops the outside name back inside. Home devices can use the same name."
        } else {
            "the router does NOT loop back. Home devices need the local name (or a router DNS record)."
        }
    );

    // DDNS loop: notices a changed public address (or a record changed by hand) within a minute.
    let ddns = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            match netcheck::public_ipv4(&echo_url).await {
                Ok(ip) => match cf.upsert_a(&host, &ip.to_string()).await {
                    Ok(true) => println!("DDNS: record corrected to the current public address"),
                    Ok(false) => {}
                    Err(e) => eprintln!("DDNS: {e}"),
                },
                Err(e) => eprintln!("DDNS: echo failed: {e}"),
            }
        }
    });

    tokio::select! {
        r = server => { r??; }
        _ = tokio::signal::ctrl_c() => {}
    }
    ddns.abort();
    if let Some(m) = mapping {
        match (m.pcp, upnp) {
            (Some(p), _) => {
                let _ = p.try_drop().await;
            }
            (None, Some(r)) => {
                let _ = r
                    .gateway
                    .remove_port(igd_next::PortMappingProtocol::TCP, m.external_port)
                    .await;
            }
            _ => {}
        }
        println!("port mapping removed");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Cert {
            zone,
            out,
            production,
            account_only,
        } => {
            if account_only {
                let id = cert::account_only(production).await?;
                println!("ACME account made at {}: {id}", cert::directory(production));
                return Ok(());
            }
            let zone = zone.expect("clap requires --zone");
            let cf = cloudflare(&zone).await?;
            cert::wildcard(&cf, &zone, production, &out).await?;
            println!(
                "certificate for *.<zone> and <zone> saved in {} ({})",
                out.display(),
                if production {
                    "production"
                } else {
                    "STAGING: browsers will warn"
                }
            );
        }
        Cmd::Dns { op } => match op {
            DnsOp::Add { zone, lan_ip, ipv6 } => {
                let cf = cloudflare(&zone).await?;
                let lan = lan_ip
                    .or_else(netcheck::lan_ipv4)
                    .context("no LAN IPv4; pass --lan-ip")?;
                let a = format!("{}.{zone}", dns::random_label());
                cf.create("A", &a, &lan.to_string()).await?;
                println!("A  (public record to the LAN address):  {a} -> {lan}");
                match ipv6.or_else(netcheck::global_ipv6) {
                    Some(v6) => {
                        let b = format!("{}.{zone}", dns::random_label());
                        cf.create("AAAA", &b, &v6.to_string()).await?;
                        println!("B  (global IPv6):                       {b} -> {v6}");
                    }
                    None => {
                        println!("B  (global IPv6): not testable, this machine has no global IPv6")
                    }
                }
                let c = format!("{}.{zone}", dns::random_label());
                println!(
                    "C  (router's own DNS):                  {c}\n   No public record. Add a local DNS record on the router: {c} -> {lan}"
                );
            }
            DnsOp::List { zone } => {
                for r in cloudflare(&zone).await?.tagged().await? {
                    println!("{} {} -> {}", r.kind, r.name, r.content);
                }
            }
            DnsOp::Delete { zone } => {
                let cf = cloudflare(&zone).await?;
                let recs = cf.tagged().await?;
                for r in &recs {
                    cf.delete(&r.id).await?;
                }
                println!("deleted {} record(s)", recs.len());
            }
        },
        Cmd::Serve {
            cert_dir,
            addr,
            http_addr,
        } => {
            serve_tls(build_state(None)?, &cert_dir, addr, http_addr).await?;
        }
        Cmd::Net {
            zone,
            label,
            port,
            external_port,
            lease,
            no_map,
            echo_url,
            cert_dir,
        } => {
            net(
                zone,
                label,
                port,
                external_port,
                lease,
                no_map,
                echo_url,
                cert_dir,
            )
            .await?;
        }
    }
    Ok(())
}
