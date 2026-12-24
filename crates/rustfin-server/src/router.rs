//! The router at home: whether the internet can reach this home, and asking the router to let one port in.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the part of outside access that uses this comes next"
    )
)]

use std::{
    fmt::{self, Display, Formatter},
    io::{self, ErrorKind},
    net::{self, IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    num::NonZeroU16,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use crab_nat::{
    GATEWAY_PORT, GatewayAddress, InternetProtocol, PortMapping, PortMappingOptions, TimeoutConfig,
    natpmp, pcp,
};
use igd_next::{
    AddPortError, PinholeError, PortMappingProtocol, RemovePortError, SearchOptions,
    aio::{
        Gateway, Ipv6FirewallGateway,
        tokio::{Tokio, search_gateway, search_ipv6_firewall_gateway},
    },
};
use reqwest::{Client, StatusCode, redirect::Policy};
use serde::{Deserialize, Serialize};
use socket2::SockRef;
use tokio::{
    join,
    net::{TcpSocket, UdpSocket},
    select,
    time::timeout,
};
use url::{Host, Url};

use crate::{
    clock::SECOND,
    visitor::{Machine, is_public_ipv6},
};

/// Answers with the address a request came from. Fixed, and not a setting: whoever can change settings could
/// make the server call any address.
const SEEN_FROM: &str = "https://1.1.1.1/cdn-cgi/trace";
const LARGEST_ANSWER: usize = 4 * 1024;

/// How long an opening lasts when nobody renews it, in seconds.
const LASTS: u32 = 60 * 60;
/// What the router's own pages call an opening.
const NAME: &str = "Rustfin";
const UPNP_PORT: u16 = 1900;
const UPNP_EVERYONE: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);

// All set here, because the libraries wait up to 10 seconds for each question. `look` and `open` together have
// to be done in about 15 seconds in a home where nothing answers.
const SEEN_WAIT: Duration = Duration::from_secs(10);
/// A device may wait 3 seconds before it answers.
const SEARCH_WAIT: Duration = Duration::from_secs(4);
const UPNP_WAIT: Duration = Duration::from_secs(5);
const PCP_WAIT: Duration = Duration::from_secs(2);
const PASSING_WAIT: Duration = Duration::from_secs(3);
/// Asks again after 0.25, 0.75 and 1.75 seconds. The end is `PCP_WAIT`.
const PCP_TRIES: TimeoutConfig = TimeoutConfig {
    initial_timeout: Duration::from_millis(250),
    max_retries: 3,
    max_retry_timeout: None,
};

/// This machine and its router, for each kind of address. None: this machine can't be reached that way.
pub struct Home {
    pub ipv4: Option<Line>,
    pub ipv6: Option<Line>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Line {
    /// This machine's.
    pub address: IpAddr,
    pub router: IpAddr,
    /// The number of the network card that leads to an IPv6 router, whose address usually means nothing
    /// without it. 0 for IPv4.
    interface: u32,
}

impl Home {
    pub fn read() -> io::Result<Self> {
        let machine = Machine::read()?;
        Ok(Self {
            ipv4: ipv4_line(&machine)?,
            ipv6: ipv6_line(&machine),
        })
    }
}

fn ipv4_line(machine: &Machine) -> io::Result<Option<Line>> {
    let gateways = machine.gateways.iter();
    let Some(gateway) = gateways
        .filter(|gateway| gateway.address.is_ipv4())
        .min_by_key(|gateway| gateway.metric)
    else {
        return Ok(None);
    };
    // Connecting a UDP socket sends nothing. It only picks the address this machine would use.
    let socket = net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((gateway.address, GATEWAY_PORT))?;
    Ok(Some(Line {
        address: socket.local_addr()?.ip(),
        router: gateway.address,
        interface: 0,
    }))
}

fn ipv6_line(machine: &Machine) -> Option<Line> {
    // Temporary, one that failed because another device has it, on its way out, not checked yet.
    const DOES_NOT_STAY: u32 = 0x01 | 0x08 | 0x20 | 0x40;
    let gateways = machine.gateways.iter();
    let gateway = gateways
        .filter(|gateway| gateway.address.is_ipv6())
        .min_by_key(|gateway| gateway.metric)?;
    let own = machine
        .addresses
        .iter()
        .filter(|own| own.interface == gateway.interface && own.flags & DOES_NOT_STAY == 0)
        // Any, but always the same one.
        .min_by_key(|own| own.address)?;
    Some(Line {
        address: own.address.into(),
        router: gateway.address,
        interface: own.interface_number,
    })
}

/// What the internet sees of this home over IPv4.
#[derive(Debug, PartialEq, Serialize)]
pub struct Outside {
    pub address: Option<Ipv4Addr>,
    pub sharing: Sharing,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sharing {
    /// The router has the address itself, so a port opened there leads here.
    Own,
    /// The provider or a second router has it, so a port opened on this router leads nowhere.
    Shared,
    NotKnown,
}

/// `port` is the one that gets opened.
pub async fn look(line: &Line, port: NonZeroU16) -> Outside {
    let (named, seen) = join!(named_by_router(line), seen_from_outside());
    if let Err(error) = &seen {
        tracing::debug!(%error, "can't tell which address the internet sees");
    }
    let seen = seen.ok();
    let address = seen.or(named.filter(is_public));
    let sharing = match (judge(named, seen), address) {
        (Some(sharing), _) => sharing,
        (None, Some(address)) => who_has(address, port).await.unwrap_or(Sharing::NotKnown),
        (None, None) => Sharing::NotKnown,
    };
    Outside { address, sharing }
}

/// None: the two addresses alone don't tell. Never trusts the router alone when it names a public address.
fn judge(named: Option<Ipv4Addr>, seen: Option<Ipv4Addr>) -> Option<Sharing> {
    let named = named?;
    if !is_public(&named) {
        return Some(Sharing::Shared);
    }
    Some(if named == seen? {
        Sharing::Own
    } else {
        Sharing::Shared
    })
}

fn is_public(address: &Ipv4Addr) -> bool {
    let [first, second, ..] = address.octets();
    let is_shared_by_provider = first == 100 && second & 0xc0 == 64;
    !(is_shared_by_provider
        || address.is_private()
        || address.is_link_local()
        || address.is_loopback()
        || first == 0
        // For groups, and not in use.
        || first >= 224)
}

/// The outside address as the router says it. Many name none when they know that it isn't public.
async fn named_by_router(line: &Line) -> Option<Ipv4Addr> {
    let upnp = async {
        let router = upnp_router(line).await.ok()?;
        match answer(Asked::Upnp, UPNP_WAIT, router.get_external_ip()).await {
            Ok(IpAddr::V4(address)) => Some(address),
            _ => None,
        }
    };
    let nat_pmp = natpmp::external_address(line.pcp_router(), Some(PCP_TRIES));
    let (upnp, nat_pmp) = join!(upnp, answer(Asked::NatPmp, PCP_WAIT, nat_pmp));
    let named = |address: &Ipv4Addr| !address.is_unspecified();
    upnp.filter(named).or(nat_pmp.ok().filter(named))
}

async fn seen_from_outside() -> Result<Ipv4Addr> {
    // Made each time, as in `updates.rs`. A proxy would show its own address.
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(SEEN_WAIT)
        .build()?;
    let request = client.get(SEEN_FROM);
    let mut answer = request.send().await.map_err(reqwest::Error::without_url)?;
    let status = answer.status();
    ensure!(status == StatusCode::OK, "the answer was {status}");
    let mut text = Vec::new();
    while let Some(piece) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(
            text.len() + piece.len() <= LARGEST_ANSWER,
            "the answer is too long"
        );
        text.extend_from_slice(&piece);
    }
    address_in(&text).context("the answer has no public address")
}

fn address_in(trace: &[u8]) -> Option<Ipv4Addr> {
    let mut lines = str::from_utf8(trace).ok()?.lines();
    let address = lines.find_map(|line| line.strip_prefix("ip="))?;
    address.parse().ok().filter(is_public)
}

/// Tries to connect to our outside address, but lets no router pass it on. The router that has the address
/// answers. Any other says that it would have to pass it on, which Linux reports as "no route to host".
async fn who_has(address: Ipv4Addr, opened: NonZeroU16) -> io::Result<Sharing> {
    // Never the port we open: the router passes that one on to this machine, and it would look shared.
    let port = loop {
        let port = 49152 + (getrandom::u32()? % 16384) as u16;
        if port != opened.get() {
            break port;
        }
    };
    let socket = TcpSocket::new_v4()?;
    SockRef::from(&socket).set_ttl_v4(1)?;
    let connected = timeout(PASSING_WAIT, socket.connect((address, port).into())).await;
    Ok(match connected {
        Ok(Ok(_)) => Sharing::Own,
        Ok(Err(error)) if error.kind() == ErrorKind::ConnectionRefused => Sharing::Own,
        Ok(Err(error)) if error.kind() == ErrorKind::HostUnreachable => Sharing::Shared,
        _ => Sharing::NotKnown,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    Upnp,
    Pcp,
    NatPmp,
}

/// A no, or silence.
#[derive(Debug, PartialEq, Serialize)]
pub struct Refusal {
    pub asked: Asked,
    /// What came back, for the person who reads it. None: nothing did.
    pub said: Option<String>,
}

impl Refusal {
    fn new(asked: Asked, said: impl Display) -> Self {
        // It can hold a whole page of the router's.
        let said = said.to_string();
        let said = said
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(200);
        Self {
            asked,
            said: Some(said.collect()),
        }
    }
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let asked = match self.asked {
            Asked::Upnp => "UPnP",
            Asked::Pcp => "PCP",
            Asked::NatPmp => "NAT-PMP",
        };
        write!(
            f,
            "{asked}: {}",
            self.said.as_deref().unwrap_or("no answer")
        )
    }
}

async fn answer<T, E: Display>(
    asked: Asked,
    wait: Duration,
    question: impl Future<Output = Result<T, E>>,
) -> Result<T, Refusal> {
    match timeout(wait, question).await {
        Ok(answer) => answer.map_err(|error| Refusal::new(asked, error)),
        Err(_) => Err(Refusal { asked, said: None }),
    }
}

/// One TCP port that the router lets in to this machine. Saved, it can be renewed and closed by another run.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Opening {
    pub line: Line,
    /// The same outside and on this machine.
    pub port: NonZeroU16,
    way: Way,
    /// Milliseconds since 1970. None: the router only knows openings without an end, so it stays open until
    /// someone closes it, also after a crash.
    pub ends_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Way {
    Upnp,
    /// Over IPv6. The router's number for it, once it has one.
    UpnpPinhole(Option<u16>),
    /// Our number for it. Only who sends the same one can renew or close it.
    Pcp([u32; 3]),
    NatPmp,
}

/// Asks in each way the router may know, until one works. `now` in milliseconds since 1970.
pub async fn open(line: &Line, port: NonZeroU16, now: i64) -> Result<Opening, Vec<Refusal>> {
    let random = || getrandom::u32().expect("the system has random numbers");
    let pcp = Way::Pcp([random(), random(), random()]);
    let ways = if line.address.is_ipv4() {
        vec![Way::Upnp, pcp, Way::NatPmp]
    } else {
        vec![pcp, Way::UpnpPinhole(None)]
    };
    let mut refusals = Vec::new();
    for way in ways {
        let mut opening = Opening {
            line: line.clone(),
            port,
            way,
            ends_at: None,
        };
        match opening.renew(now).await {
            Ok(()) => return Ok(opening),
            Err(refusal) => refusals.push(refusal),
        }
    }
    Err(refusals)
}

impl Opening {
    /// The same request as the first time, so it also opens the port again after the router forgot it.
    pub async fn renew(&mut self, now: i64) -> Result<(), Refusal> {
        let ends_after = |seconds: u32| Some(now + i64::from(seconds) * SECOND);
        let port = self.port.get();
        self.ends_at = match &mut self.way {
            Way::Upnp => {
                let router = upnp_router(&self.line).await?;
                let here = SocketAddr::new(self.line.address, port);
                add_port(&router, here).await?.and_then(ends_after)
            }
            Way::UpnpPinhole(number) => {
                let IpAddr::V6(address) = self.line.address else {
                    unreachable!("only IPv6 has pinholes")
                };
                let router = upnp_ipv6_router(&self.line).await?;
                let here = SocketAddrV6::new(address, port, 0, 0);
                let added = router.add_pinhole(PortMappingProtocol::TCP, here, LASTS);
                *number = Some(answer(Asked::Upnp, UPNP_WAIT, added).await?);
                ends_after(LASTS)
            }
            Way::Pcp(number) => {
                let question = self.line.pcp(self.port, *number, LASTS);
                let mapping = answer(Asked::Pcp, PCP_WAIT, question).await?;
                ends_after(on_our_port(Asked::Pcp, mapping).await?)
            }
            Way::NatPmp => {
                let question = natpmp::port_mapping(
                    self.line.pcp_router(),
                    InternetProtocol::Tcp,
                    self.port,
                    pcp_options(self.port, LASTS),
                );
                let mapping = answer(Asked::NatPmp, PCP_WAIT, question).await?;
                ends_after(on_our_port(Asked::NatPmp, mapping).await?)
            }
        };
        Ok(())
    }

    /// Ok only when the port is closed as far as the router says, or the opening is over. After a refusal
    /// `ends_at` says how long it still lasts.
    pub async fn close(&mut self, now: i64) -> Result<(), Refusal> {
        // By now the router can have given the port to another device, and many let anyone close anything.
        let is_over = self.ends_at.is_some_and(|end| end <= now);
        match self.way {
            Way::Upnp | Way::UpnpPinhole(_) if is_over => Ok(()),
            Way::Upnp => {
                let router = upnp_router(&self.line).await?;
                remove_port(&router, self.port.get()).await
            }
            Way::UpnpPinhole(number) => {
                let router = upnp_ipv6_router(&self.line).await?;
                let removed = async {
                    match router.remove_pinhole(number.unwrap_or_default()).await {
                        Err(PinholeError::NoSuchEntry) => Ok(()),
                        answer => answer,
                    }
                };
                answer(Asked::Upnp, UPNP_WAIT, removed).await
            }
            Way::Pcp(number) => {
                let closed = pcp::try_drop_mapping(
                    self.line.pcp_router(),
                    self.line.address,
                    number,
                    pcp::DropMappingRange::Single {
                        protocol: InternetProtocol::Tcp,
                        internal_port: self.port,
                    },
                    Some(PCP_TRIES),
                );
                let closed = answer(Asked::Pcp, PCP_WAIT, closed).await;
                // miniupnpd 2.3.4, which many routers run, refuses this over IPv6 once an opening was renewed.
                // It does take a shorter time, and then ends it after 2 minutes.
                if closed.as_ref().is_err_and(|refusal| refusal.said.is_some()) {
                    let shorter = self.line.pcp(self.port, number, 1);
                    if let Ok(mapping) = answer(Asked::Pcp, PCP_WAIT, shorter).await {
                        self.ends_at = Some(now + i64::from(mapping.lifetime()) * SECOND);
                    }
                }
                closed
            }
            Way::NatPmp => {
                let closed = natpmp::try_drop_mapping(
                    self.line.pcp_router(),
                    InternetProtocol::Tcp,
                    Some(self.port),
                    Some(PCP_TRIES),
                );
                answer(Asked::NatPmp, PCP_WAIT, closed).await
            }
        }
    }
}

impl Line {
    fn pcp_router(&self) -> GatewayAddress {
        match self.router {
            IpAddr::V4(address) => GatewayAddress::IpV4(address),
            IpAddr::V6(address) => GatewayAddress::IpV6(address, Some(self.interface)),
        }
    }

    fn pcp(
        &self,
        port: NonZeroU16,
        number: [u32; 3],
        seconds: u32,
    ) -> impl Future<Output = Result<PortMapping, pcp::Failure>> {
        let request =
            pcp::BaseMapRequest::new(self.pcp_router(), self.address, InternetProtocol::Tcp, port);
        pcp::port_mapping(request, Some(number), None, pcp_options(port, seconds))
    }
}

fn pcp_options(port: NonZeroU16, seconds: u32) -> PortMappingOptions {
    PortMappingOptions {
        external_port: Some(port),
        lifetime_seconds: Some(seconds),
        timeout_config: Some(PCP_TRIES),
    }
}

/// PCP and NAT-PMP open another port when the one we ask for is taken. Nobody would find that, so it goes back.
/// Otherwise how many seconds it lasts.
async fn on_our_port(asked: Asked, mapping: PortMapping) -> Result<u32, Refusal> {
    let (opened, wanted) = (mapping.external_port(), mapping.internal_port());
    if opened == wanted {
        return Ok(mapping.lifetime());
    }
    let closed = timeout(PCP_WAIT, mapping.try_drop()).await;
    let end = match closed {
        Ok(Ok(())) => "so we closed that again",
        _ => "and didn't close that again, so it ends by itself",
    };
    Err(Refusal::new(
        asked,
        format!("the router opened port {opened} in place of {wanted}, {end}"),
    ))
}

/// The router's UPnP service. Any device at home can say that it is a router, so only an answer from the default
/// gateway counts. The library stops at the first answer, so we also ask the router alone.
async fn upnp_router(line: &Line) -> Result<Gateway<Tokio>, Refusal> {
    let find = async |to: IpAddr| {
        let mut options = SearchOptions::default();
        options.bind_addr = (line.address, 0).into();
        options.broadcast_address = (to, UPNP_PORT).into();
        let found = search_gateway(options).await.ok()?;
        (found.addr.ip() == line.router).then_some(found)
    };
    let found = async {
        select! {
            Some(router) = find(UPNP_EVERYONE.into()) => Some(router),
            Some(router) = find(line.router) => Some(router),
            else => None,
        }
    };
    let found = timeout(SEARCH_WAIT, found).await.ok().flatten();
    found.ok_or(Refusal {
        asked: Asked::Upnp,
        said: None,
    })
}

/// The router's UPnP service for IPv6. miniupnpd answers from its `fe80::` address but gives a public one to talk
/// to. The library takes that for an answer from someone else, unless it is told to trust the address.
async fn upnp_ipv6_router(line: &Line) -> Result<Ipv6FirewallGateway<Tokio>, Refusal> {
    let IpAddr::V6(router) = line.router else {
        unreachable!("only IPv6 has pinholes")
    };
    let found = async {
        let to = SocketAddrV6::new(router, UPNP_PORT, 0, line.interface);
        let mut options = SearchOptions::ipv6(line.interface);
        options.broadcast_address = to.into();
        options.allowed_gateway_ips = vec![upnp_ipv6_address(to).await?.into()];
        anyhow::Ok(search_ipv6_firewall_gateway(options).await?)
    };
    answer(Asked::Upnp, SEARCH_WAIT, found).await
}

/// The address that the router wants to be asked at.
async fn upnp_ipv6_address(router: SocketAddrV6) -> Result<Ipv6Addr> {
    let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await?;
    // From now on it only takes what comes from the router.
    socket.connect(router).await?;
    let search = format!(
        "M-SEARCH * HTTP/1.1\r\nHost:[{}]:{UPNP_PORT}\r\n\
         ST:urn:schemas-upnp-org:service:WANIPv6FirewallControl:1\r\nMan:\"ssdp:discover\"\r\nMX:3\r\n\r\n",
        router.ip()
    );
    socket.send(search.as_bytes()).await?;
    let mut answer = [0; 1500];
    let length = socket.recv(&mut answer).await?;
    location_in(&answer[..length], *router.ip())
        .context("the answer names no address of the router")
}

/// Only a public address or the router's own, so that no answer makes us talk to ourselves.
fn location_in(answer: &[u8], router: Ipv6Addr) -> Option<Ipv6Addr> {
    let location = str::from_utf8(answer).ok()?.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("location")
            .then_some(value.trim())
    })?;
    match Url::parse(location).ok()?.host()? {
        Host::Ipv6(address) if address == router || is_public_ipv6(address) => Some(address),
        _ => None,
    }
}

/// How many seconds it lasts. None: without an end.
async fn add_port(router: &Gateway<Tokio>, here: SocketAddr) -> Result<Option<u32>, Refusal> {
    let add = |seconds| router.add_port(PortMappingProtocol::TCP, here.port(), here, seconds, NAME);
    let added = answer(Asked::Upnp, UPNP_WAIT, async {
        match add(LASTS).await {
            Err(AddPortError::OnlyPermanentLeasesSupported) => Ok(false),
            added => added.map(|()| true),
        }
    });
    if added.await? {
        return Ok(Some(LASTS));
    }
    let added = answer(Asked::Upnp, UPNP_WAIT, add(0)).await;
    // It may be open all the same, for ever, and nobody would know.
    if added.as_ref().is_err_and(|refusal| refusal.said.is_none()) {
        let _ = remove_port(router, here.port()).await;
    }
    added.map(|()| None)
}

async fn remove_port(router: &Gateway<Tokio>, port: u16) -> Result<(), Refusal> {
    let removed = async {
        match router.remove_port(PortMappingProtocol::TCP, port).await {
            Err(RemovePortError::NoSuchPortMapping) => Ok(()),
            answer => answer,
        }
    };
    answer(Asked::Upnp, UPNP_WAIT, removed).await
}

#[cfg(test)]
mod tests {
    use std::{env, fs, path::Path, time::Instant};

    use axum::Router;
    use serde_json::json;

    use super::*;
    use crate::clock;

    const PORT: NonZeroU16 = NonZeroU16::new(8421).unwrap();

    #[test]
    fn the_ipv6_address_is_one_that_stays() {
        let routes = "\
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000002 00000800 00000001 00000000 00000003     wlan0
00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000001 00000000 00000003     eth0
";
        let line = |addresses: &str| {
            let line = ipv6_line(&Machine::parse("", routes, addresses))?;
            Some((line.address.to_string(), line.router, line.interface))
        };
        let router: IpAddr = "fe80::1".parse().unwrap();
        let own = "20010db8000000000000000000000005 1f 40 00 00     eth0\n";
        assert_eq!(line(own), Some(("2001:db8::5".into(), router, 31)));
        // Temporary, failed, on its way out, not checked yet, on another card, not public.
        for other in [
            "20010db8000000000000000000000001 1f 40 00 01     eth0",
            "20010db8000000000000000000000001 1f 40 00 88     eth0",
            "20010db8000000000000000000000001 1f 40 00 20     eth0",
            "20010db8000000000000000000000001 1f 40 00 40     eth0",
            "20010db8000000000000000000000001 03 40 00 80    wlan0",
            "fd000000000000000000000000000001 1f 40 00 80     eth0",
        ] {
            assert_eq!(line(other), None, "{other}");
            let both = format!("{other}\n{own}");
            assert_eq!(line(&both).unwrap().0, "2001:db8::5", "{other}");
        }
    }

    #[test]
    fn two_addresses_tell_whether_the_home_shares_one() {
        let judge = |named: &str, seen: &str| judge(named.parse().ok(), seen.parse().ok());
        let seen = "203.0.113.5";
        assert_eq!(judge(seen, seen), Some(Sharing::Own));
        assert_eq!(judge("203.0.113.6", seen), Some(Sharing::Shared));
        for private in [
            "100.64.0.1",
            "100.127.255.254",
            "10.0.0.2",
            "172.16.0.2",
            "192.168.0.2",
            "169.254.0.2",
        ] {
            assert_eq!(judge(private, seen), Some(Sharing::Shared), "{private}");
            assert_eq!(judge(private, ""), Some(Sharing::Shared), "{private}");
        }
        // The router's word alone, or none.
        assert_eq!(judge(seen, ""), None);
        assert_eq!(judge("", seen), None);
        for public in ["100.63.0.1", "100.128.0.1"] {
            assert_eq!(judge(public, public), Some(Sharing::Own), "{public}");
        }
    }

    #[test]
    fn only_a_public_address_counts_as_seen() {
        let address = |trace: &str| address_in(trace.as_bytes()).map(|ip| ip.to_string());
        assert_eq!(
            address("fl=1\nip=203.0.113.5\nts=1\n").as_deref(),
            Some("203.0.113.5")
        );
        for bad in [
            "",
            "ip=",
            "ip=192.168.1.5",
            "ip=2001:db8::5",
            "xip=203.0.113.5",
        ] {
            assert_eq!(address(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_router_cannot_send_us_to_ourselves() {
        let location = |url: &str| {
            let answer = format!("HTTP/1.1 200 OK\r\nLOCATION: {url}\r\n\r\n");
            location_in(answer.as_bytes(), "fe80::1".parse().unwrap()).map(|ip| ip.to_string())
        };
        let public = location("http://[2001:db8::1]:5000/root.xml");
        assert_eq!(public.as_deref(), Some("2001:db8::1"));
        assert_eq!(location("http://[fe80::1]/").as_deref(), Some("fe80::1"));
        for bad in [
            "http://[::1]/",
            "http://[fe80::2]/",
            "http://127.0.0.1/",
            "",
        ] {
            assert_eq!(location(bad), None, "{bad}");
        }
    }

    /// A router's UPnP service that gives each question to `answer`: Ok, or the number of an error.
    async fn upnp_that(answer: fn(&str) -> Result<(), u16>) -> Gateway<Tokio> {
        let service = Router::new().fallback(async move |question: String| {
            match answer(&question) {
                Ok(()) => "<e><Body><AddPortMappingResponse/><DeletePortMappingResponse/></Body></e>".to_owned(),
                Err(number) => format!(
                    "<e><Body><Fault><detail><UPnPError><errorCode>{number}</errorCode>\
                     <errorDescription>No\nway</errorDescription></UPnPError></detail></Fault></Body></e>"
                ),
            }
        });
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
        let listener = listener.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, service).into_future());
        let takes = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Gateway {
            addr,
            root_url: "/".into(),
            control_url: "/".into(),
            control_schema_url: "/".into(),
            control_schema: [
                ("AddPortMapping".into(), takes(&["NewLeaseDuration"])),
                ("DeletePortMapping".into(), takes(&["NewExternalPort"])),
            ]
            .into(),
            service_type: "urn:schemas-upnp-org:service:WANIPConnection:1".into(),
            ipv6_firewall_control_url: None,
            provider: Tokio,
        }
    }

    #[tokio::test]
    async fn a_router_that_knows_no_end_is_marked() {
        let here = "192.168.1.5:8421".parse().unwrap();
        let router = upnp_that(|_| Ok(())).await;
        assert_eq!(add_port(&router, here).await, Ok(Some(LASTS)));
        let without_end = |question: &str| {
            let is_forever = question.contains(">0</NewLeaseDuration>");
            if is_forever { Ok(()) } else { Err(725) }
        };
        let router = upnp_that(without_end).await;
        assert_eq!(add_port(&router, here).await, Ok(None));
        let router = upnp_that(|_| Err(718)).await;
        assert!(add_port(&router, here).await.is_err());
    }

    #[tokio::test]
    async fn a_refusal_to_close_is_not_closed() {
        let router = upnp_that(|_| Ok(())).await;
        assert_eq!(remove_port(&router, 8421).await, Ok(()));
        // It wasn't open.
        let router = upnp_that(|_| Err(714)).await;
        assert_eq!(remove_port(&router, 8421).await, Ok(()));
        let router = upnp_that(|_| Err(501)).await;
        let refusal = remove_port(&router, 8421).await.unwrap_err().to_string();
        assert!(refusal.starts_with("UPnP: "), "{refusal}");
        assert!(refusal.ends_with("501: No way"), "{refusal}");
    }

    #[tokio::test]
    async fn an_opening_that_is_over_is_not_closed_again() {
        // Nothing at this address answers, so asking would fail.
        let nobody = Line {
            address: Ipv4Addr::LOCALHOST.into(),
            router: Ipv4Addr::new(127, 77, 0, 1).into(),
            interface: 0,
        };
        let mut opening = Opening {
            line: nobody,
            port: PORT,
            way: Way::Upnp,
            ends_at: Some(1000),
        };
        assert_eq!(opening.close(1000).await, Ok(()));
    }

    /// One step inside the made-up home. The script says which, looks at the answer, and visits the port.
    #[tokio::test]
    #[ignore = "asks a router: only for scripts/made-up-home.sh, which makes one up"]
    async fn made_up_home() {
        let folder = env::var("MADE_UP_HOME").expect("run scripts/made-up-home.sh");
        let step = env::var("STEP").unwrap();
        let home = Home::read().unwrap();
        let ipv4 = home.ipv4.unwrap();
        // Never the router of a real home.
        assert_eq!(ipv4.router, Ipv4Addr::new(10, 77, 0, 1));
        let saved = Path::new(&folder).join("opening");
        let started = Instant::now();
        let answer = match step.as_str() {
            "look" => json!(look(&ipv4, PORT).await),
            "home" => json!({ "ipv4": ipv4, "ipv6": home.ipv6 }),
            "renew" | "close" => {
                let text = fs::read(&saved).unwrap();
                let mut opening: Opening = serde_json::from_slice(&text).unwrap();
                let done = if step == "renew" {
                    opening.renew(clock::now()).await
                } else {
                    opening.close(clock::now()).await
                };
                fs::write(&saved, json!(opening).to_string()).unwrap();
                let lasts = opening.ends_at.map(|end| (end - clock::now()) / SECOND);
                json!({ "refusal": done.err(), "way": opening.way, "lasts": lasts })
            }
            _ => {
                let line = if step == "open ipv6" {
                    home.ipv6.unwrap()
                } else {
                    ipv4
                };
                let opened = if step == "open nat_pmp" {
                    // `open` only comes to it on a router without PCP, and miniupnpd always has both.
                    let (way, ends_at) = (Way::NatPmp, None);
                    let mut opening = Opening {
                        line,
                        port: PORT,
                        way,
                        ends_at,
                    };
                    let opened = opening.renew(clock::now()).await;
                    opened.map(|()| opening).map_err(|refusal| vec![refusal])
                } else {
                    open(&line, PORT, clock::now()).await
                };
                if let Ok(opening) = &opened {
                    fs::write(&saved, json!(opening).to_string()).unwrap();
                }
                json!({ "opened": opened.as_ref().ok(), "refusals": opened.as_ref().err() })
            }
        };
        fs::write(Path::new(&folder).join("answer"), answer.to_string()).unwrap();
        // Half of what the libraries would wait for a router that is silent.
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited too long"
        );
    }
}
