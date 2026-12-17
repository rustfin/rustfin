// Network checks for trial 8: CGNAT verdict, outside-source check, local addresses and router port mapping.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::time::Duration;

/// What the router's outside address says about reaching this server from the internet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The router holds the public address itself: a port mapping can work.
    Direct,
    /// The router's outside address is in 100.64.0.0/10, the range ISPs use to share addresses.
    Cgnat,
    /// The router's outside address is a home-network or link-local address: another router
    /// sits in front of this one (double NAT).
    AnotherRouter,
    /// The router's outside address is public but differs from what the internet sees: some
    /// other shared layer sits in front.
    Mismatch,
    /// The router did not say (UPnP off or not supported), or the echo service did not answer.
    Unknown,
}

impl Verdict {
    pub fn plain(&self) -> &'static str {
        match self {
            Verdict::Direct => {
                "Your router has its own public internet address. Opening a port can work."
            }
            Verdict::Cgnat => {
                "Your internet provider shares one public address between many homes (CGNAT). \
                 Opening a port on your router will not let anyone in from outside. \
                 Use the Tailscale guide instead."
            }
            Verdict::AnotherRouter => {
                "Your router sits behind another router (double NAT). Either open the port on \
                 both, put the first one in bridge mode, or use the Tailscale guide."
            }
            Verdict::Mismatch => {
                "Your router's outside address is not the address the internet sees. Something \
                 else shares the connection, most likely your provider (CGNAT). Opening a port \
                 will probably not work. Use the Tailscale guide instead."
            }
            Verdict::Unknown => {
                "Could not ask your router for its outside address. Turn on UPnP (sometimes \
                 called NAT-PMP or \"automatic port forwarding\") on the router, or forward the \
                 port by hand and run the outside check. On a phone hotspot or mobile \
                 broadband, opening a port will not work: use the Tailscale guide."
            }
        }
    }
}

fn in_cgnat(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xC0) == 64
}

/// Compares the router's outside address (from UPnP) with the public address an outside echo
/// service saw.
pub fn classify(router_wan: Option<IpAddr>, public: Option<IpAddr>) -> Verdict {
    let Some(IpAddr::V4(wan)) = router_wan else {
        return Verdict::Unknown;
    };
    if in_cgnat(wan) {
        return Verdict::Cgnat;
    }
    if wan.is_private() || wan.is_link_local() {
        return Verdict::AnotherRouter;
    }
    match public {
        Some(p) if p == IpAddr::V4(wan) => Verdict::Direct,
        Some(_) => Verdict::Mismatch,
        None => Verdict::Unknown,
    }
}

/// True for addresses that can only come from inside a home or an ISP's shared range.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || in_cgnat(v4)
                || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00 // unique local (fd..)
                || (first & 0xffc0) == 0xfe80 // link-local
        }
    }
}

/// The outside check passes only when the phone's request came from a public address that is not
/// this home's own public address (which would mean it looped back inside the router).
pub fn is_outside(src: IpAddr, own_public: Option<IpAddr>) -> bool {
    let src = match src {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(src),
        v4 => v4,
    };
    !is_private(src) && Some(src) != own_public
}

/// The address this machine would send from to reach `probe`. Connecting a UDP socket sends no
/// packet; it only asks the operating system which route and source address it would use.
pub fn local_addr_toward(probe: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if probe.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let s = UdpSocket::bind(bind).ok()?;
    s.connect(probe).ok()?;
    Some(s.local_addr().ok()?.ip())
}

pub fn lan_ipv4() -> Option<IpAddr> {
    local_addr_toward("192.0.2.1:9".parse().unwrap()).filter(|ip| !ip.is_loopback())
}

/// A global IPv6 address of this machine, if it has one. ULA (fd..) and link-local don't count:
/// routers filter them like private IPv4.
pub fn global_ipv6() -> Option<IpAddr> {
    local_addr_toward("[2001:db8::1]:9".parse().unwrap()).filter(|ip| !is_private(*ip))
}

/// Cloudflare's trace page, reached by IPv4 address so the answer is the IPv4 public address.
/// Cloudflare is already the DNS host, so the check adds no new outside party (trial 8, T8-g).
pub const ECHO_URL: &str = "https://1.1.1.1/cdn-cgi/trace";

/// The public address as seen by an outside echo service: either a bare address or Cloudflare's
/// `key=value` trace format with an `ip=` line.
pub fn parse_echo(body: &str) -> Option<IpAddr> {
    body.lines()
        .find_map(|l| l.strip_prefix("ip="))
        .unwrap_or(body)
        .trim()
        .parse()
        .ok()
}

pub async fn public_ipv4(echo_url: &str) -> anyhow::Result<IpAddr> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let body = client
        .get(echo_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    parse_echo(&body).ok_or_else(|| anyhow::anyhow!("echo service gave no address"))
}

/// The default IPv4 gateway from the Linux routing table. NAT-PMP and PCP need it; UPnP finds
/// the router by itself.
pub fn default_gateway() -> Option<Ipv4Addr> {
    let table = std::fs::read_to_string("/proc/net/route").ok()?;
    table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        (f.get(1) == Some(&"00000000"))
            .then(|| u32::from_str_radix(f.get(2)?, 16).ok())
            .flatten()
            .map(|g| Ipv4Addr::from(g.to_le_bytes()))
    })
}

pub struct UpnpRouter {
    pub gateway: igd_next::aio::Gateway<igd_next::aio::tokio::Tokio>,
    pub wan: Option<IpAddr>,
}

pub async fn upnp_router() -> Result<UpnpRouter, String> {
    let mut opts = igd_next::SearchOptions::default();
    opts.timeout = Some(Duration::from_secs(5));
    let gateway = igd_next::aio::tokio::search_gateway(opts)
        .await
        .map_err(|e| e.to_string())?;
    let wan = gateway.get_external_ip().await.ok();
    Ok(UpnpRouter { gateway, wan })
}

/// How a port mapping attempt went, for the terminal and the write-up.
pub struct Mapping {
    pub method: &'static str,
    pub external_port: u16,
    pub detail: String,
    /// Kept so the mapping can be removed on exit. None for UPnP, which is removed by port.
    pub pcp: Option<crab_nat::PortMapping>,
}

/// Asks the router to forward `external` to this machine's `internal` port: UPnP first, then
/// PCP and NAT-PMP. The lease is short on purpose, so a forgotten mapping closes by itself.
pub async fn map_port(
    upnp: Option<&UpnpRouter>,
    lan: Ipv4Addr,
    internal: u16,
    external: u16,
    lease_secs: u32,
) -> Result<Mapping, String> {
    let mut errors = Vec::new();
    if let Some(r) = upnp {
        let local = SocketAddr::from((lan, internal));
        match r
            .gateway
            .add_port(
                igd_next::PortMappingProtocol::TCP,
                external,
                local,
                lease_secs,
                "rustfin trial",
            )
            .await
        {
            Ok(()) => {
                return Ok(Mapping {
                    method: "UPnP",
                    external_port: external,
                    detail: format!(
                        "router {} forwards TCP {external} to {local} for {lease_secs}s",
                        r.gateway.addr
                    ),
                    pcp: None,
                });
            }
            Err(e) => errors.push(format!("UPnP: {e}")),
        }
    } else {
        errors.push("UPnP: no router answered".into());
    }
    let Some(gw) = default_gateway() else {
        errors.push("PCP/NAT-PMP: no default gateway found".into());
        return Err(errors.join("; "));
    };
    let opts = crab_nat::PortMappingOptions {
        external_port: NonZeroU16::new(external),
        lifetime_seconds: Some(lease_secs),
        ..Default::default()
    };
    match crab_nat::PortMapping::new(
        gw.into(),
        lan.into(),
        crab_nat::InternetProtocol::Tcp,
        NonZeroU16::new(internal).ok_or("internal port 0")?,
        opts,
    )
    .await
    {
        Ok(m) => Ok(Mapping {
            method: match m.mapping_type() {
                crab_nat::PortMappingType::NatPmp => "NAT-PMP",
                _ => "PCP",
            },
            external_port: m.external_port().get(),
            detail: format!(
                "router {gw} gave external port {} for {}s (asked for {external})",
                m.external_port(),
                m.lifetime()
            ),
            pcp: Some(m),
        }),
        Err(e) => {
            errors.push(format!("PCP/NAT-PMP: {e:?}"));
            Err(errors.join("; "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn cgnat_range_is_cgnat() {
        for wan in ["100.64.0.1", "100.100.1.1", "100.127.255.254"] {
            assert_eq!(
                classify(Some(ip(wan)), Some(ip("203.0.113.9"))),
                Verdict::Cgnat
            );
        }
        // Just outside 100.64.0.0/10 on both sides.
        for wan in ["100.63.255.255", "100.128.0.1"] {
            assert_ne!(
                classify(Some(ip(wan)), Some(ip(wan))),
                Verdict::Cgnat,
                "{wan}"
            );
            assert_eq!(
                classify(Some(ip(wan)), Some(ip(wan))),
                Verdict::Direct,
                "{wan}"
            );
        }
    }

    #[test]
    fn private_and_link_local_wan_mean_another_router() {
        for wan in [
            "10.0.0.2",
            "172.16.5.1",
            "172.31.0.1",
            "192.168.1.254",
            "169.254.3.3",
        ] {
            assert_eq!(
                classify(Some(ip(wan)), Some(ip("203.0.113.9"))),
                Verdict::AnotherRouter,
                "{wan}"
            );
        }
        // 172.32/16 is public.
        assert_eq!(
            classify(Some(ip("172.32.0.1")), Some(ip("172.32.0.1"))),
            Verdict::Direct
        );
    }

    #[test]
    fn equal_is_direct_and_different_is_mismatch() {
        assert_eq!(
            classify(Some(ip("203.0.113.9")), Some(ip("203.0.113.9"))),
            Verdict::Direct
        );
        assert_eq!(
            classify(Some(ip("203.0.113.9")), Some(ip("198.51.100.7"))),
            Verdict::Mismatch
        );
    }

    #[test]
    fn missing_answers_are_unknown() {
        assert_eq!(classify(None, Some(ip("203.0.113.9"))), Verdict::Unknown);
        assert_eq!(classify(Some(ip("203.0.113.9")), None), Verdict::Unknown);
        // A CGNAT router address is enough on its own.
        assert_eq!(classify(Some(ip("100.64.0.1")), None), Verdict::Cgnat);
    }

    #[test]
    fn echo_answers_parse_in_both_formats() {
        assert_eq!(parse_echo("203.0.113.9\n"), Some(ip("203.0.113.9")));
        assert_eq!(
            parse_echo("fl=1\nh=1.1.1.1\nip=198.51.100.7\nts=1\n"),
            Some(ip("198.51.100.7"))
        );
        assert_eq!(parse_echo("<html>"), None);
    }

    #[test]
    fn every_verdict_has_plain_words() {
        for v in [
            Verdict::Direct,
            Verdict::Cgnat,
            Verdict::AnotherRouter,
            Verdict::Mismatch,
            Verdict::Unknown,
        ] {
            assert!(v.plain().len() > 40);
        }
    }

    #[test]
    fn outside_check_needs_a_public_source_that_is_not_home() {
        let home = Some(ip("203.0.113.9"));
        assert!(is_outside(ip("198.51.100.7"), home));
        assert!(is_outside(ip("2001:db8:1::5"), home));
        assert!(is_outside(ip("::ffff:198.51.100.7"), home));
        for src in [
            "203.0.113.9", // home's own address: looped back inside the router
            "::ffff:203.0.113.9",
            "192.168.1.20",
            "10.1.2.3",
            "100.70.0.1",
            "127.0.0.1",
            "169.254.0.9",
            "fd12::1",
            "fe80::1",
            "::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(!is_outside(ip(src), home), "{src}");
        }
    }
}
