//! Who is asking: the visitor's address, whether the visit came over HTTPS, and if it came from home.

use std::{
    collections::HashMap,
    fs,
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{
        HeaderMap, HeaderName,
        header::{FORWARDED, HOST},
        request::Parts,
        uri::Authority,
    },
};
use ipnet::{IpNet, Ipv6Net};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{api::App, settings::Http};

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");
const X_FORWARDED_PROTO: HeaderName = HeaderName::from_static("x-forwarded-proto");
/// What only a proxy adds, also one that says nothing about who it is asking for.
const FORWARDING: [HeaderName; 6] = [
    X_FORWARDED_FOR,
    X_FORWARDED_PROTO,
    HeaderName::from_static("x-forwarded-host"),
    FORWARDED,
    HeaderName::from_static("x-real-ip"),
    HeaderName::from_static("cf-connecting-ip"),
];
/// Private addresses by their form, but anyone the owner shares a machine with can have one.
const TAILSCALE: Ipv6Net =
    Ipv6Net::new_assert(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0), 48);
const WARN_EVERY: Duration = Duration::from_secs(60 * 60);
/// Someone with a whole IPv6 network has endless addresses to be warned about.
const WARN_ABOUT_AT_MOST: usize = 100;

pub struct Visitor {
    /// Only as good as `place`: when that is not sure, this can be a proxy.
    pub address: IpAddr,
    pub https: bool,
    pub place: Place,
}

/// Where a visit comes from. Whatever only home may do is refused for `not_sure` too,
/// except setup for a while after `rustfin setup-code`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Place {
    Home,
    Outside,
    NotSure,
}

/// On every request that came through the server's own HTTPS port.
#[derive(Clone)]
pub struct OverHttps;

/// The settings the rules need, and which unlisted proxies the log has already named.
pub struct Visitors {
    trusted_proxies: Vec<IpNet>,
    home_networks: Vec<IpNet>,
    /// The host, and the port if there is one, of the `https://` address people use from outside.
    public_host: Option<String>,
    /// The server's own names: `https.name`, and the second one of outside access.
    own_names: Vec<String>,
    warned: Mutex<HashMap<IpAddr, Instant>>,
}

/// This machine's place in its network, as Linux describes it.
#[derive(Default)]
pub struct Machine {
    /// Where its default routes lead.
    pub gateways: Vec<Gateway>,
    /// Its public IPv6 addresses.
    pub addresses: Vec<OwnAddress>,
}

pub struct Gateway {
    pub address: IpAddr,
    pub interface: String,
    /// The route with the lowest one is used.
    pub metric: u32,
}

pub struct OwnAddress {
    pub address: Ipv6Addr,
    pub interface: String,
    pub interface_number: u32,
    /// The kernel's `IFA_F_...`.
    pub flags: u32,
}

impl FromRequestParts<App> for Visitor {
    type Rejection = <ConnectInfo<SocketAddr> as FromRequestParts<App>>::Rejection;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, Self::Rejection> {
        let ConnectInfo(peer) = ConnectInfo::<SocketAddr>::from_request_parts(parts, app).await?;
        let visitors = &app.visitors;
        let peer = peer.ip().to_canonical();
        if visitors.is_unlisted_proxy(peer, &parts.headers)
            && visitors.should_warn(peer, Instant::now())
        {
            tracing::warn!(
                "{peer} sends a proxy's headers but isn't in http.trusted_proxies, so nobody who comes through it counts as home"
            );
        }
        // Read every time: at a start with the computer, the network may not be up yet, and a home's
        // IPv6 network changes. The files are in memory, so this doesn't wait for a disk.
        let machine = Machine::read();
        if let Err(error) = &machine {
            tracing::warn!(%error, "can't read this machine's networks, so no visit counts as home");
        }
        let mut visitor = visitors.judge(machine.ok().as_ref(), peer, &parts.headers);
        // Unless a trusted proxy knows of a stretch without it.
        let has_word = visitors.trusts(peer) && parts.headers.contains_key(X_FORWARDED_PROTO);
        visitor.https |= !has_word && parts.extensions.get::<OverHttps>().is_some();
        // Not when it isn't sure: in Docker that is often someone at home.
        if visitor.place == Place::Outside && !visitor.https {
            app.self_check
                .outside_without_https(&app.db, app.clock.now());
        }
        Ok(visitor)
    }
}

/// Whether the request asked for this name, on any port.
pub fn asks_for(headers: &HeaderMap, name: &str) -> bool {
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    let host = host.and_then(|host| host.parse::<Authority>().ok());
    host.is_some_and(|host| host.host().eq_ignore_ascii_case(name))
}

impl Visitors {
    pub fn new(settings: &Http, own_names: Vec<String>) -> Self {
        let public_host = settings.public_address.as_deref();
        Self {
            trusted_proxies: settings.trusted_proxies.clone(),
            home_networks: settings.home_networks.clone(),
            public_host: public_host
                .and_then(|address| address.strip_prefix("https://"))
                .map(str::to_owned),
            own_names,
            warned: Mutex::default(),
        }
    }

    /// The rules of decision 0009, in their order. Without a `machine` its gateway isn't known, so
    /// nothing is sure.
    fn judge(&self, machine: Option<&Machine>, peer: IpAddr, headers: &HeaderMap) -> Visitor {
        let peer = peer.to_canonical();
        let trusted = self.trusts(peer);
        let (address, known) = if trusted {
            self.behind_proxies(peer, headers)
        } else {
            (peer, !self.is_unlisted_proxy(peer, headers))
        };
        let place = match machine {
            // Docker can show an outside visitor as the default gateway.
            Some(machine) if known && !machine.is_gateway(address) => {
                if self.is_home(machine, address) {
                    Place::Home
                } else {
                    Place::Outside
                }
            }
            _ => Place::NotSure,
        };
        Visitor {
            address,
            https: self.is_https(trusted, headers),
            place,
        }
    }

    /// The word of a trusted proxy. Without one, a visitor who asked for our public address: that
    /// is always `https://`.
    fn is_https(&self, trusted: bool, headers: &HeaderMap) -> bool {
        if trusted && headers.contains_key(X_FORWARDED_PROTO) {
            return says_https(headers);
        }
        let asked_for = headers.get(HOST).and_then(|host| host.to_str().ok());
        asked_for.is_some() && asked_for == self.public_host.as_deref()
    }

    /// Whether the page was opened at an IP address, `localhost`, the public address or one of the
    /// server's own names. Any other name can belong to a website that made it lead here.
    pub fn is_our_address(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(HOST).and_then(|host| host.to_str().ok()) else {
            return false;
        };
        if self.public_host.as_deref() == Some(host) {
            return true;
        }
        host.parse::<Authority>().is_ok_and(|authority| {
            let name = authority.host().trim_matches(['[', ']']);
            name.parse::<IpAddr>().is_ok() || name.eq_ignore_ascii_case("localhost")
        }) || self.own_names.iter().any(|own| asks_for(headers, own))
    }

    fn trusts(&self, address: IpAddr) -> bool {
        self.trusted_proxies
            .iter()
            .any(|net| net.contains(&address))
    }

    fn is_unlisted_proxy(&self, peer: IpAddr, headers: &HeaderMap) -> bool {
        !self.trusts(peer) && FORWARDING.iter().any(|name| headers.contains_key(name))
    }

    /// The right-most address that isn't a trusted proxy, and whether there is one. Each proxy adds
    /// the address it saw on the right, so what is further left is only the visitor's own claim.
    fn behind_proxies(&self, proxy: IpAddr, headers: &HeaderMap) -> (IpAddr, bool) {
        let mut last = proxy;
        for line in headers.get_all(X_FORWARDED_FOR).iter().rev() {
            for entry in line.as_bytes().rsplit(|&byte| byte == b',') {
                let entry = str::from_utf8(entry).unwrap_or_default().trim();
                let Ok(address) = entry.parse::<IpAddr>() else {
                    return (last, false);
                };
                last = address.to_canonical();
                if !self.trusts(last) {
                    return (last, true);
                }
            }
        }
        (last, false)
    }

    fn is_home(&self, machine: &Machine, address: IpAddr) -> bool {
        self.home_networks.iter().any(|net| net.contains(&address))
            || match address {
                IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
                IpAddr::V6(ip) => {
                    ip.is_loopback()
                        || ip.is_unicast_link_local()
                        || (ip.is_unique_local() && !TAILSCALE.contains(&ip))
                        || machine
                            .addresses
                            .iter()
                            .any(|own| network(own.address) == network(ip))
                }
            }
    }

    /// Once per address and hour.
    fn should_warn(&self, address: IpAddr, now: Instant) -> bool {
        let mut warned = self.warned.lock().expect("no panic while locked");
        warned.retain(|_, time| now.duration_since(*time) < WARN_EVERY);
        if warned.len() >= WARN_ABOUT_AT_MOST || warned.contains_key(&address) {
            return false;
        }
        warned.insert(address, now);
        true
    }
}

/// With several proxies each can add its own word: one stretch without HTTPS makes it a no.
fn says_https(headers: &HeaderMap) -> bool {
    let lines = headers.get_all(X_FORWARDED_PROTO);
    let mut words = lines
        .iter()
        .flat_map(|line| line.as_bytes().split(|&byte| byte == b','))
        .map(<[u8]>::trim_ascii)
        .peekable();
    words.peek().is_some() && words.all(|word| word.eq_ignore_ascii_case(b"https"))
}

fn network(address: Ipv6Addr) -> u64 {
    (address.to_bits() >> 64) as u64
}

impl Machine {
    pub fn read() -> io::Result<Self> {
        // Without IPv6 the kernel has no such files.
        let ipv6_file = |path| match fs::read_to_string(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            result => result,
        };
        Ok(Self::parse(
            &fs::read_to_string("/proc/net/route")?,
            &ipv6_file("/proc/net/ipv6_route")?,
            &ipv6_file("/proc/net/if_inet6")?,
        ))
    }

    fn is_gateway(&self, address: IpAddr) -> bool {
        self.gateways
            .iter()
            .any(|gateway| gateway.address == address)
    }

    pub fn parse(route: &str, ipv6_route: &str, if_inet6: &str) -> Self {
        // Interface, destination, gateway, flags, 2 counters, metric, mask. The kernel prints an address as
        // one number, so its bytes are in this machine's order.
        let ipv4 = route.lines().filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [
                interface,
                "00000000",
                gateway,
                _,
                _,
                _,
                metric,
                "00000000",
                ..,
            ] = fields[..]
            else {
                return None;
            };
            let gateway = u32::from_str_radix(gateway, 16).ok()?;
            Some(Gateway {
                address: Ipv4Addr::from(gateway.to_ne_bytes()).into(),
                interface: interface.to_owned(),
                metric: metric.parse().unwrap_or(u32::MAX),
            })
        });
        // Destination and its length, source and its length, next hop, metric, 2 counters, flags, interface.
        let ipv6 = ipv6_route.lines().filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [destination, "00", _, _, gateway, metric, .., interface] = fields[..] else {
                return None;
            };
            if !ipv6_address(destination)?.is_unspecified() {
                return None;
            }
            Some(Gateway {
                address: ipv6_address(gateway)?.into(),
                interface: interface.to_owned(),
                metric: u32::from_str_radix(metric, 16).unwrap_or(u32::MAX),
            })
        });
        // Address, interface number, length, scope, flags, interface.
        let own = if_inet6.lines().filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [address, number, _, _, flags, interface] = fields[..] else {
                return None;
            };
            Some(OwnAddress {
                address: ipv6_address(address)?,
                interface: interface.to_owned(),
                interface_number: u32::from_str_radix(number, 16).ok()?,
                flags: u32::from_str_radix(flags, 16).ok()?,
            })
        });
        Self {
            gateways: ipv4
                .chain(ipv6)
                // A default route without a gateway.
                .filter(|gateway| !gateway.address.is_unspecified())
                .collect(),
            addresses: own
                // Tailscale's must not make its whole network home.
                .filter(|own| is_public_ipv6(own.address))
                .collect(),
        }
    }
}

/// Public addresses are 2000::/3.
pub fn is_public_ipv6(address: Ipv6Addr) -> bool {
    address.octets()[0] >> 5 == 1
}

fn ipv6_address(hex: &str) -> Option<Ipv6Addr> {
    u128::from_str_radix(hex, 16).ok().map(Ipv6Addr::from)
}

#[cfg(test)]
mod tests {
    use axum::http::Request;
    use proptest::prelude::*;

    use super::*;
    use crate::{
        settings::{Https, OutsideAccess},
        testing::TestServer,
    };

    // What Linux prints for a default gateway of 172.18.0.1 and fe80::1, and own addresses
    // 2001:db8:1:2::10, fe80::10 and Tailscale's fd7a:115c:a1e0::10.
    const ROUTE: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t010012AC\t0003\t0\t0\t0\t00000000\t0\t0\t0
eth0\t000012AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
eth0\t0000000A\t020012AC\t0003\t0\t0\t0\t000000FF\t0\t0\t0
";
    const IPV6_ROUTE: &str = "\
20010db8000100020000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001     eth0
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003     eth0
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200       lo
";
    const IF_INET6: &str = "\
00000000000000000000000000000001 01 80 10 80       lo
20010db8000100020000000000000010 02 40 00 80     eth0
fe800000000000000000000000000010 02 40 20 80     eth0
fd7a115ca1e000000000000000000010 03 80 00 80 tailscale0
";

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn visitors() -> Visitors {
        let nets = |list: &[&str]| list.iter().map(|net| net.parse().unwrap()).collect();
        Visitors::new(
            &Http {
                trusted_proxies: nets(&["172.18.0.2/32", "192.0.2.0/24", "2001:db8:9::/48"]),
                home_networks: nets(&["100.64.7.0/24"]),
                public_address: Some("https://tv.example.com".into()),
                ..Http::default()
            },
            Vec::new(),
        )
    }

    fn judge(peer: &str, headers: &[(&'static str, &str)]) -> (String, Place, bool) {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.append(*name, value.parse().unwrap());
        }
        let machine = Machine::parse(ROUTE, IPV6_ROUTE, IF_INET6);
        let visitor = visitors().judge(Some(&machine), ip(peer), &map);
        (visitor.address.to_string(), visitor.place, visitor.https)
    }

    #[test]
    fn a_direct_visitor_is_placed_by_address() {
        for (peer, place) in [
            ("127.0.0.1", Place::Home),
            ("::1", Place::Home),
            ("10.1.2.3", Place::Home),
            ("172.31.0.1", Place::Home),
            ("192.168.1.5", Place::Home),
            ("::ffff:192.168.1.5", Place::Home),
            ("169.254.1.1", Place::Home),
            ("fe80::5", Place::Home),
            ("fd00::5", Place::Home),
            ("2001:db8:1:2:ffff::5", Place::Home),
            ("100.64.7.9", Place::Home),
            ("2001:db8:1:3::5", Place::Outside),
            ("203.0.113.5", Place::Outside),
            ("::ffff:203.0.113.5", Place::Outside),
            ("172.32.0.1", Place::Outside),
            ("100.64.8.9", Place::Outside),
            ("fd7a:115c:a1e0::5", Place::Outside),
            // Docker's gateway can be anyone.
            ("172.18.0.1", Place::NotSure),
            ("::ffff:172.18.0.1", Place::NotSure),
            ("fe80::1", Place::NotSure),
        ] {
            let address = ip(peer).to_canonical().to_string();
            assert_eq!(judge(peer, &[]), (address, place, false), "{peer}");
        }
    }

    #[test]
    fn a_visitor_behind_a_trusted_proxy_is_the_right_most_address_that_is_not_one() {
        let xff = "x-forwarded-for";
        for (headers, address, place) in [
            (&[(xff, "192.168.1.5")][..], "192.168.1.5", Place::Home),
            (&[(xff, "203.0.113.5")], "203.0.113.5", Place::Outside),
            // Two proxies, on one line and on two. The left part is the visitor's own claim.
            (
                &[(xff, "192.168.1.5, 203.0.113.5,192.0.2.7")],
                "203.0.113.5",
                Place::Outside,
            ),
            (
                &[(xff, "192.168.1.5, 203.0.113.5"), (xff, "192.0.2.7")],
                "203.0.113.5",
                Place::Outside,
            ),
            (
                &[(xff, "2001:db8:1:2::5, 2001:db8:9::1")],
                "2001:db8:1:2::5",
                Place::Home,
            ),
            (&[(xff, "::ffff:192.168.1.5")], "192.168.1.5", Place::Home),
            (&[(xff, "172.18.0.1")], "172.18.0.1", Place::NotSure),
            // Missing or broken.
            (&[], "172.18.0.2", Place::NotSure),
            (&[(xff, "")], "172.18.0.2", Place::NotSure),
            (&[(xff, "192.0.2.7")], "192.0.2.7", Place::NotSure),
            (
                &[(xff, "192.168.1.5, unknown, 192.0.2.7")],
                "192.0.2.7",
                Place::NotSure,
            ),
            (
                &[("forwarded", "for=192.168.1.5")],
                "172.18.0.2",
                Place::NotSure,
            ),
        ] {
            let expected = (address.to_owned(), place, false);
            assert_eq!(judge("172.18.0.2", headers), expected, "{headers:?}");
            assert_eq!(judge("::ffff:172.18.0.2", headers), expected, "{headers:?}");
        }
    }

    #[test]
    fn only_a_trusted_proxy_can_say_https() {
        let proto = "x-forwarded-proto";
        let https = |peer, headers: &[_]| judge(peer, headers).2;
        assert!(https("172.18.0.2", &[(proto, "https")]));
        assert!(https("172.18.0.2", &[(proto, "HTTPS, https")]));
        assert!(!https("172.18.0.2", &[(proto, "https, http")]));
        assert!(!https("172.18.0.2", &[(proto, "https"), (proto, "http")]));
        assert!(!https("172.18.0.2", &[]));
        assert!(!https("192.168.1.5", &[(proto, "https")]));
    }

    #[test]
    fn the_public_address_is_https_unless_a_trusted_proxy_says_no() {
        let https = |peer, headers: &[_]| judge(peer, headers).2;
        let public = ("host", "tv.example.com");
        assert!(https("192.168.1.5", &[public]));
        assert!(https("172.18.0.2", &[public]));
        assert!(!https(
            "172.18.0.2",
            &[public, ("x-forwarded-proto", "http")]
        ));
        assert!(!https("192.168.1.5", &[("host", "tv.example.com:8420")]));
        assert!(!https("192.168.1.5", &[("host", "192.168.1.2")]));
    }

    #[tokio::test]
    async fn the_https_port_is_https_unless_a_trusted_proxy_says_no() {
        let server = TestServer::with(&Http {
            trusted_proxies: vec!["172.18.0.2/32".parse().unwrap()],
            ..Http::default()
        })
        .await;
        for (peer, proto, over, expected) in [
            ("192.168.1.5", None, true, true),
            ("192.168.1.5", None, false, false),
            // Only its own claim, either way.
            ("192.168.1.5", Some("http"), true, true),
            ("192.168.1.5", Some("https"), false, false),
            ("172.18.0.2", None, true, true),
            ("172.18.0.2", Some("http"), true, false),
            ("172.18.0.2", Some("https"), false, true),
        ] {
            let peer = SocketAddr::new(ip(peer), 40000);
            let mut request = Request::get("/").extension(ConnectInfo(peer));
            if let Some(proto) = proto {
                request = request.header("x-forwarded-proto", proto);
            }
            if over {
                request = request.extension(OverHttps);
            }
            let mut parts = request.body(()).unwrap().into_parts().0;
            let visitor = Visitor::from_request_parts(&mut parts, &server.app).await;
            assert_eq!(visitor.unwrap().https, expected, "{peer} {proto:?} {over}");
        }
    }

    #[test]
    fn the_servers_own_names_are_our_address_on_any_port() {
        let own = ["tv.example.com", "tv-home.example.com"];
        let visitors = Visitors::new(&Http::default(), own.map(str::to_owned).into());
        for (host, expected) in [
            ("tv.example.com", true),
            ("TV.example.com:8421", true),
            ("tv.example.com:8420", true),
            ("tv-home.example.com:8421", true),
            ("nas.example.com", false),
            ("a.tv.example.com", false),
            ("example.com", false),
        ] {
            let headers = HeaderMap::from_iter([(HOST, host.parse().unwrap())]);
            assert_eq!(visitors.is_our_address(&headers), expected, "{host}");
        }
    }

    #[tokio::test]
    async fn our_name_from_outside_on_the_plain_port_is_not_https() {
        let server = TestServer::with_https(&Https {
            name: Some("tv.example.com".into()),
            // Without a port in the address, as a browser asks at port 80.
            port: 443,
            outside_access: OutsideAccess::On,
            ..Https::default()
        })
        .await;
        for (over, expected) in [(false, false), (true, true)] {
            let peer = SocketAddr::new(ip("203.0.113.5"), 40000);
            let mut request = Request::get("/")
                .header("host", "tv.example.com")
                .extension(ConnectInfo(peer));
            if over {
                request = request.extension(OverHttps);
            }
            let mut parts = request.body(()).unwrap().into_parts().0;
            let visitor = Visitor::from_request_parts(&mut parts, &server.app).await;
            assert_eq!(visitor.unwrap().https, expected);
        }
    }

    #[test]
    fn nothing_is_sure_when_the_gateway_is_unknown() {
        let visitor = visitors().judge(None, ip("192.168.1.5"), &HeaderMap::new());
        assert_eq!(visitor.place, Place::NotSure);
        // The real files of the machine this runs on.
        Machine::read().unwrap();
    }

    #[test]
    fn warns_once_per_address_and_hour() {
        let (visitors, start) = (visitors(), Instant::now());
        let hour = Duration::from_secs(3600);
        assert!(visitors.should_warn(ip("10.0.0.1"), start));
        assert!(!visitors.should_warn(ip("10.0.0.1"), start + hour / 2));
        assert!(visitors.should_warn(ip("10.0.0.2"), start + hour / 2));
        assert!(visitors.should_warn(ip("10.0.0.1"), start + hour));
        let warned =
            (0..1000_u32).filter(|n| visitors.should_warn(Ipv4Addr::from(*n).into(), start + hour));
        assert!(warned.count() < WARN_ABOUT_AT_MOST);
    }

    /// Bytes a header can hold, often close to a real list of addresses.
    fn header_value() -> impl Strategy<Value = Vec<u8>> {
        let address = prop_oneof![
            any::<Ipv4Addr>().prop_map(|ip| ip.to_string()),
            any::<Ipv6Addr>().prop_map(|ip| ip.to_string()),
            Just("192.168.1.5".to_owned()),
            Just("172.18.0.2".to_owned()),
            "[ -~]{0,12}",
        ];
        prop_oneof![
            prop::collection::vec(address, 0..5).prop_map(|list| list.join(", ").into_bytes()),
            prop::collection::vec(prop_oneof![Just(b','), 32..=126_u8, 128..=255_u8], 0..40),
        ]
    }

    proptest! {
        #[test]
        fn a_header_never_makes_an_unlisted_peer_home(
            peer in prop_oneof![
                any::<IpAddr>(),
                Just(IpAddr::from(Ipv4Addr::LOCALHOST)),
                Just(ip("192.168.1.5")),
            ],
            name in prop::sample::select(FORWARDING.to_vec()),
            values in prop::collection::vec(header_value(), 1..4),
        ) {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(&name, value.try_into().unwrap());
            }
            let machine = Machine::parse(ROUTE, IPV6_ROUTE, IF_INET6);
            let visitors = visitors();
            // Also run for a trusted peer: whatever the header holds, reading it must not panic.
            visitors.judge(Some(&machine), ip("172.18.0.2"), &headers);
            prop_assume!(!visitors.trusts(peer.to_canonical()));
            let visitor = visitors.judge(Some(&machine), peer, &headers);
            prop_assert_eq!(visitor.place, Place::NotSure);
            prop_assert_eq!(visitor.address, peer.to_canonical());
        }
    }
}
