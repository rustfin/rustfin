//! The router at home: whether the internet can reach this home, and asking the router to let one port in.

use std::{
    fmt::{self, Display, Formatter},
    io::{self, ErrorKind},
    net::{self, IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    num::NonZeroU16,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use crab_nat::{
    GATEWAY_PORT, GatewayAddress, InternetProtocol, PortMapping, PortMappingOptions, TimeoutConfig,
    natpmp, pcp,
};
use igd_next::{
    AddPortError, GetGenericPortMappingEntryError, PinholeError, PortMappingProtocol,
    RemovePortError, RequestError, SearchOptions,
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
use utoipa::ToSchema;

use crate::{
    clock::{MINUTE, SECOND},
    visitor::{Machine, is_public_ipv6},
};

/// Answers with the address a request came from. Fixed, and not a setting: whoever can change settings could
/// make the server call any address.
const SEEN_FROM: &str = "https://1.1.1.1/cdn-cgi/trace";
const SEEN_BY: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
const LARGEST_ANSWER: usize = 4 * 1024;

/// How long an opening lasts when nobody renews it, in seconds.
const LASTS: u32 = 60 * 60;
/// One that ends sooner would be closed for a while before each look renews it, in seconds. Twice the 5 minutes
/// between two looks.
const LEAST: u32 = 10 * 60;
/// Longer than any router runs, for an opening that has no end, in seconds.
const NO_END: u32 = u32::MAX;
/// What a router that keeps to PCP's advice makes of any shorter time, in seconds.
const SHORTEST: u32 = 2 * 60;
/// A router that is slow with UPnP can still open the port so long after it was asked, in milliseconds. Judgement:
/// far more than any answer takes, and less than the time between two looks.
const CAN_BE_LATE: i64 = MINUTE;
/// What the router's own pages call an opening.
const NAME: &str = "Rustfin";
const UPNP_PORT: u16 = 1900;
const UPNP_EVERYONE: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);

// All set here, because the libraries wait up to 10 seconds for each question. Where the router is silent, `look`
// takes 7 seconds (10 without internet), and asking in all `ways` 8 over IPv4 and 6 over IPv6.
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
    /// without it. 0 for IPv4. It can be another one after a restart of the machine.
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
    Ok(Some(Line {
        address: sends_from(gateway.address)?,
        router: gateway.address,
        interface: 0,
    }))
}

/// The address this machine uses to talk to an IPv4 address.
pub fn sends_from(to: IpAddr) -> io::Result<IpAddr> {
    // Connecting a UDP socket sends nothing. It only picks the address.
    let socket = net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((to, GATEWAY_PORT))?;
    Ok(socket.local_addr()?.ip())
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
#[derive(Debug, PartialEq)]
#[cfg_attr(test, derive(Serialize))]
pub struct Outside {
    pub address: Option<Ipv4Addr>,
    pub sharing: Sharing,
}

/// Whether others use this home's public IPv4 address too.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = OutsideAccessSharing)]
pub enum Sharing {
    /// The router has the address itself, so a port opened there leads here.
    Own,
    /// The provider or a second router has it, so a port opened on this router leads nowhere. It also looks like
    /// this when the router names no address and passes every port on to one device (DMZ, exposed host).
    Shared,
    NotKnown,
}

/// `port` is the one that gets opened. Without `asks_router` nothing is sent that asks the router itself.
pub async fn look(line: &Line, port: NonZeroU16, asks_router: bool) -> Outside {
    let named = async {
        if asks_router {
            named_by_router(line).await
        } else {
            None
        }
    };
    let (named, seen) = join!(named, seen(line));
    if let Err(error) = &seen {
        tracing::debug!(%error, "can't tell which address the internet sees");
    }
    let seen = seen.ok();
    let address = seen.or(named.filter(is_public));
    let sharing = match (judge(named, seen), address) {
        (Some(sharing), _) => sharing,
        (None, Some(address)) => who_has(line, address, port)
            .await
            .unwrap_or(Sharing::NotKnown),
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
    // What a router has itself when the provider carries IPv4 over IPv6 (DS-Lite).
    let is_inside_a_tunnel = address.octets().starts_with(&[192, 0, 0]);
    !(is_shared_by_provider
        || is_inside_a_tunnel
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
    first_named(upnp, nat_pmp.ok())
}

/// Some routers say 0.0.0.0 when they have none.
fn first_named(upnp: Option<Ipv4Addr>, nat_pmp: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    let named = |address: &Ipv4Addr| !address.is_unspecified();
    upnp.filter(named).or(nat_pmp.filter(named))
}

/// The home's public IPv4 address, as the internet sees it.
pub async fn seen(line: &Line) -> Result<Ipv4Addr> {
    line.leads_to(SEEN_BY)?;
    seen_from(SEEN_FROM).await
}

async fn seen_from(url: &str) -> Result<Ipv4Addr> {
    // Made each time, as in `updates.rs`. A proxy would show its own address.
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(SEEN_WAIT)
        .build()?;
    let request = client.get(url);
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
async fn who_has(line: &Line, address: Ipv4Addr, opened: NonZeroU16) -> io::Result<Sharing> {
    line.leads_to(address)?;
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

/// How the router was asked.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = OutsideAccessAsked)]
pub enum Asked {
    Upnp,
    Pcp,
    NatPmp,
}

/// A no, or silence.
#[derive(Debug, PartialEq)]
#[cfg_attr(test, derive(Serialize))]
pub struct Refusal {
    pub asked: Asked,
    /// What came back, for the person who reads it. None: nothing did.
    pub said: Option<String>,
    /// The router said no. Otherwise it may have done it all the same: no answer came, or none that is clear.
    pub is_no: bool,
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
            is_no: true,
        }
    }

    fn silence(asked: Asked) -> Self {
        Self {
            asked,
            said: None,
            is_no: false,
        }
    }
}

impl Display for Asked {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Upnp => "UPnP",
            Self::Pcp => "PCP",
            Self::NatPmp => "NAT-PMP",
        })
    }
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let said = self.said.as_deref().unwrap_or("no answer");
        write!(f, "{}: {said}", self.asked)
    }
}

async fn answer<T, E: Display>(
    asked: Asked,
    wait: Duration,
    question: impl Future<Output = Result<T, E>>,
) -> Result<T, Refusal> {
    clear_answer(asked, wait, question, |_| true).await
}

/// The same for a question that opens something. `is_no` tells the router's own refusals from everything else
/// that can go wrong with an answer, such as a connection that breaks off.
async fn clear_answer<T, E: Display>(
    asked: Asked,
    wait: Duration,
    question: impl Future<Output = Result<T, E>>,
    is_no: fn(&E) -> bool,
) -> Result<T, Refusal> {
    match timeout(wait, question).await {
        Ok(answer) => answer.map_err(|error| Refusal {
            is_no: is_no(&error),
            ..Refusal::new(asked, error)
        }),
        Err(_) => Err(Refusal::silence(asked)),
    }
}

/// The router answered with the number of an error, or doesn't know the question.
fn is_upnp_no(error: &RequestError) -> bool {
    matches!(
        error,
        RequestError::ErrorCode(..) | RequestError::UnsupportedAction(_)
    )
}

/// Nobody listens at that port of the router.
fn is_nobody_there(error: &io::Error) -> bool {
    error.kind() == ErrorKind::ConnectionRefused
}

fn is_pcp_no(error: &pcp::Failure) -> bool {
    use pcp::Failure::{InvalidResponse, Nonce, Socket, Timeout};
    match error {
        Socket(error) => is_nobody_there(error),
        InvalidResponse(_) | Nonce | Timeout => false,
        _ => true,
    }
}

fn is_nat_pmp_no(error: &natpmp::Failure) -> bool {
    use natpmp::Failure::{InvalidResponse, Socket, Timeout};
    match error {
        Socket(error) => is_nobody_there(error),
        InvalidResponse(_) | Timeout => false,
        _ => true,
    }
}

/// One TCP port that the router lets in to this machine. Saved, it can be renewed and closed by another run.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Opening {
    pub line: Line,
    /// The same outside and on this machine.
    pub port: NonZeroU16,
    way: Way,
    /// The latest it can be open, in milliseconds since 1970.
    pub ends_at: i64,
    /// The same by a clock that nobody sets. A machine without a battery for its clock starts in the past, and
    /// then jumps ahead. None: another run asked for it.
    #[serde(skip)]
    ends: Option<Instant>,
    /// When the router was last asked to open it and gave no clear answer.
    #[serde(default)]
    unclear_at: Option<i64>,
    /// The router gave it for longer than we ask for, and didn't take that back.
    #[serde(default)]
    is_too_long: bool,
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

/// Every way to open this port that the router may know, in the order to try. None is asked for yet.
pub fn ways(line: &Line, port: NonZeroU16) -> Vec<Opening> {
    let random = || getrandom::u32().expect("the system has random numbers");
    let pcp = Way::Pcp([random(), random(), random()]);
    let ways = if line.address.is_ipv4() {
        vec![Way::Upnp, pcp, Way::NatPmp]
    } else {
        vec![pcp, Way::UpnpPinhole(None)]
    };
    let opening = |way| Opening {
        line: line.clone(),
        port,
        way,
        ends_at: 0,
        ends: None,
        unclear_at: None,
        is_too_long: false,
    };
    ways.into_iter().map(opening).collect()
}

impl Opening {
    pub fn asked(&self) -> Asked {
        match self.way {
            Way::Upnp | Way::UpnpPinhole(_) => Asked::Upnp,
            Way::Pcp(_) => Asked::Pcp,
            Way::NatPmp => Asked::NatPmp,
        }
    }

    /// Opens it, or lets it last longer. Always the same request, so it also opens the port again after the
    /// router forgot it.
    ///
    /// `write_down` gets it right before the router does, as it is if no answer ever comes: this program can be
    /// ended at any moment, and then nobody would know what may be open. False: it can't, and nothing is asked.
    pub async fn renew(
        &mut self,
        now: i64,
        write_down: impl Fn(&Self) -> bool,
    ) -> Result<(), Refusal> {
        let port = self.port.get();
        let asked = self.asked();
        let will_ask = || {
            let mut maybe = self.clone();
            maybe.may_be_open(now, LASTS);
            let is_written = write_down(&maybe);
            is_written.then_some(()).ok_or(Refusal::silence(asked))
        };
        let mut added = None;
        let (lasts, answered) = match &self.way {
            Way::Upnp => {
                let router = upnp_router(&self.line).await?;
                will_ask()?;
                let here = SocketAddr::new(self.line.address, port);
                match add_port(&router, here, LASTS).await {
                    Ok(true) => only_as_long_as_asked(&router, here).await,
                    Ok(false) => (LASTS, Err(Refusal::new(asked, AddPortError::PortInUse))),
                    Err(refusal) => (LASTS, Err(refusal)),
                }
            }
            Way::UpnpPinhole(_) => {
                let router = upnp_ipv6_router(&self.line).await?;
                will_ask()?;
                let answered = add_pinhole(&router, &self.line, port, LASTS).await;
                (LASTS, answered.map(|number| added = Some(number)))
            }
            Way::Pcp(number) => {
                will_ask()?;
                let question = self.line.pcp(self.port, *number, LASTS);
                let answer = clear_answer(asked, PCP_WAIT, question, is_pcp_no);
                only_as_asked(asked, answer.await).await
            }
            Way::NatPmp => {
                self.line.is_still_ours(asked)?;
                will_ask()?;
                let question = natpmp::port_mapping(
                    self.line.pcp_router(),
                    InternetProtocol::Tcp,
                    self.port,
                    pcp_options(self.port, LASTS),
                );
                let answer = clear_answer(asked, PCP_WAIT, question, is_nat_pmp_no);
                only_as_asked(asked, answer.await).await
            }
        };
        if added.is_some() {
            self.way = Way::UpnpPinhole(added);
        }
        self.answered(now, lasts, answered)
    }

    /// `lasts` in seconds.
    fn answered(
        &mut self,
        now: i64,
        lasts: u32,
        asked: Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        match &asked {
            Ok(()) => self.lasts(now, lasts),
            Err(refusal) if refusal.is_no => {}
            Err(_) => self.may_be_open(now, lasts),
        }
        asked
    }

    fn lasts(&mut self, now: i64, seconds: u32) {
        self.ends_at = now + i64::from(seconds) * SECOND;
        self.ends = Some(Instant::now() + Duration::from_secs(seconds.into()));
        self.is_too_long = seconds > LASTS;
    }

    fn may_be_open(&mut self, now: i64, seconds: u32) {
        self.unclear_at = Some(now);
        // Without a clear answer, one that lasts longer than this can still be there.
        if !self.is_too_long || seconds > LASTS {
            self.lasts(now, seconds);
        }
    }

    pub fn is_over(&self, now: i64) -> bool {
        self.ends
            .map_or(self.ends_at <= now, |end| end <= Instant::now())
    }

    /// Ok only when the port is closed as far as the router says, or the opening is over. After a refusal
    /// `ends_at` says how long it still lasts.
    pub async fn close(&mut self, now: i64) -> Result<(), Refusal> {
        // By now the router can have given the port to another device, and many let anyone close anything.
        if self.is_over(now) {
            return Ok(());
        }
        match self.way {
            Way::Upnp => {
                let router = upnp_router(&self.line).await?;
                let here = SocketAddr::new(self.line.address, self.port.get());
                let is_ours = match is_ours(&router, here).await {
                    Some(is_ours) => is_ours,
                    None => self.ask_whose(&router, here, now).await?,
                };
                // Not ours, as after a restart of the router, which forgot it.
                if is_ours {
                    remove_port(&router, self.port.get()).await?;
                }
            }
            Way::UpnpPinhole(number) => {
                let router = upnp_ipv6_router(&self.line).await?;
                let number = match number {
                    Some(number) => number,
                    // The answer with the number got lost. The router gives the same one to the same question.
                    None => add_pinhole(&router, &self.line, self.port.get(), 1).await?,
                };
                let removed = async {
                    match router.remove_pinhole(number).await {
                        Err(PinholeError::NoSuchEntry) => Ok(()),
                        answer => answer,
                    }
                };
                answer(Asked::Upnp, UPNP_WAIT, removed).await?;
            }
            Way::Pcp(number) => self.close_pcp(number, now).await?,
            Way::NatPmp => {
                self.line.is_still_ours(Asked::NatPmp)?;
                let closed = natpmp::try_drop_mapping(
                    self.line.pcp_router(),
                    InternetProtocol::Tcp,
                    Some(self.port),
                    Some(PCP_TRIES),
                );
                answer(Asked::NatPmp, PCP_WAIT, closed).await?;
            }
        }
        // Each UPnP question has a connection of its own, so a slow router can answer this one first, and then
        // open the port after all. PCP and NAT-PMP questions wait in one line.
        let is_late = |at: i64| (0..CAN_BE_LATE).contains(&(now - at));
        if self.asked() == Asked::Upnp && self.unclear_at.is_some_and(is_late) {
            return Err(Refusal::new(
                Asked::Upnp,
                "it isn't open now, but a request to open it had no clear answer, so it can still come",
            ));
        }
        (self.ends_at, self.ends) = (now, None);
        Ok(())
    }

    /// Whether the port on the router is ours, for a router whose list doesn't tell: asks for ours again, for as
    /// short as it goes. When another device has the port, that is refused.
    async fn ask_whose(
        &mut self,
        router: &Gateway<Tokio>,
        here: SocketAddr,
        now: i64,
    ) -> Result<bool, Refusal> {
        // The router can have forgotten ours, and then this opens it. So never for longer than ours lasts anyway.
        if self.ends_at <= now + i64::from(SHORTEST) * SECOND + CAN_BE_LATE {
            return Err(Refusal::new(
                Asked::Upnp,
                "the router doesn't say whose port it is, so ours is left to end by itself",
            ));
        }
        let asked = add_port(router, here, SHORTEST).await;
        if asked.as_ref().is_err_and(|refusal| !refusal.is_no) {
            self.unclear_at = Some(now);
        }
        asked
    }

    async fn close_pcp(&mut self, number: [u32; 3], now: i64) -> Result<(), Refusal> {
        let mut is_forbidden = false;
        let closed = answer(Asked::Pcp, PCP_WAIT, async {
            let closed = pcp::try_drop_mapping(
                self.line.pcp_router(),
                self.line.address,
                number,
                pcp::DropMappingRange::Single {
                    protocol: InternetProtocol::Tcp,
                    internal_port: self.port,
                },
                Some(PCP_TRIES),
            )
            .await;
            is_forbidden = matches!(closed, Err(pcp::Failure::NotAuthorized(_)));
            closed
        });
        let closed = closed.await;
        // miniupnpd 2.3.4, which many routers run, refuses this over IPv6 once an opening was renewed. It does
        // take a shorter time, and then ends it after 2 minutes. Only then: the same question opens the port when
        // the router has forgotten it, and asked again and again it would keep it open.
        let sooner = now + i64::from(SHORTEST) * SECOND;
        if is_forbidden && self.ends_at > sooner && self.line.address.is_ipv6() {
            let shorter = self.line.pcp(self.port, number, 1);
            if let Ok(mapping) = answer(Asked::Pcp, PCP_WAIT, shorter).await {
                self.lasts(now, mapping.lifetime());
            }
        }
        closed
    }
}

impl Line {
    /// The same way from this machine to its router, so what was opened on it can be renewed.
    pub fn is_same(&self, other: &Self) -> bool {
        (self.address, self.router) == (other.address, other.router)
    }

    /// Fails when this machine uses another address for that: it got a new one, or a VPN takes what goes to the
    /// internet, and then an answer from there says nothing about this home. Only for IPv4.
    fn leads_to(&self, to: impl Into<IpAddr>) -> io::Result<()> {
        let from = sends_from(to.into())?;
        if from == self.address {
            return Ok(());
        }
        let ours = self.address;
        Err(io::Error::other(format!(
            "this machine sends from {from}, not from {ours}"
        )))
    }

    /// UPnP and NAT-PMP don't say whose port they mean: with another address the router would answer for that one.
    fn is_still_ours(&self, asked: Asked) -> Result<(), Refusal> {
        self.leads_to(self.router)
            .map_err(|error| Refusal::new(asked, error))
    }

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

/// PCP and NAT-PMP open another port when the one we ask for is taken, and can open it for another time than we ask.
/// Nobody would find the one, and the other would stay open after a crash or be closed between two looks, so both go
/// back. With how many seconds it lasts, or can last when no answer came.
async fn only_as_asked(
    asked: Asked,
    mapping: Result<PortMapping, Refusal>,
) -> (u32, Result<(), Refusal>) {
    let mapping = match mapping {
        Ok(mapping) => mapping,
        Err(refusal) => return (LASTS, Err(refusal)),
    };
    let lasts = mapping.lifetime();
    let (opened, wanted) = (mapping.external_port(), mapping.internal_port());
    let did = if opened != wanted {
        format!("the router opened port {opened} in place of {wanted}")
    } else if !(LEAST..=LASTS).contains(&lasts) {
        opened_for(lasts)
    } else {
        return (lasts, Ok(()));
    };
    let closed = timeout(PCP_WAIT, mapping.try_drop()).await;
    let is_closed = matches!(closed, Ok(Ok(())));
    (lasts, Err(taken_back(asked, &did, is_closed)))
}

fn opened_for(seconds: u32) -> String {
    if seconds == NO_END {
        return "the router opened the port without an end".to_owned();
    }
    let (minutes, wanted) = (seconds.div_ceil(60), LASTS / 60);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("the router opened the port for {minutes} {unit} in place of {wanted}")
}

/// What the router did isn't what we asked for.
fn taken_back(asked: Asked, did: &str, is_closed: bool) -> Refusal {
    let end = if is_closed {
        "so we closed that again"
    } else {
        "and didn't close that again"
    };
    Refusal {
        // Closing goes by the port on this machine, so later tries can still close the other one.
        is_no: is_closed,
        ..Refusal::new(asked, format!("{did}, {end}"))
    }
}

/// The router's UPnP service. Any device at home can say that it is a router, so only an answer from the default
/// gateway counts. The library stops at the first answer, so we also ask the router alone.
async fn upnp_router(line: &Line) -> Result<Gateway<Tokio>, Refusal> {
    line.is_still_ours(Asked::Upnp)?;
    let find = async |to: IpAddr| {
        let mut options = SearchOptions::default();
        options.bind_addr = (line.address, 0).into();
        options.broadcast_address = (to, UPNP_PORT).into();
        let found = search_gateway(options).await.ok()?;
        (found.addr.ip() == line.router).then_some(found)
    };
    let found = async {
        select! {
            Some(router) = find(UPNP_EVERYONE.into()) => Ok(router),
            Some(router) = find(line.router) => Ok(router),
            // Before the time was up, so this isn't silence.
            else => Err("the search failed"),
        }
    };
    answer(Asked::Upnp, SEARCH_WAIT, found).await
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

/// Only a public address or the router's own: none of this machine's loopback and no `fe80::` of another device.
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

/// False: another device has the port.
async fn add_port(
    router: &Gateway<Tokio>,
    here: SocketAddr,
    seconds: u32,
) -> Result<bool, Refusal> {
    let added = router.add_port(PortMappingProtocol::TCP, here.port(), here, seconds, NAME);
    let Ok(added) = timeout(UPNP_WAIT, added).await else {
        return Err(Refusal::silence(Asked::Upnp));
    };
    match added {
        Ok(()) => Ok(true),
        Err(AddPortError::PortInUse) => Ok(false),
        // Never asked for: after a crash it would stay open for good.
        Err(AddPortError::OnlyPermanentLeasesSupported) => Err(Refusal::new(
            Asked::Upnp,
            "this router can only open a port without an end, so a crash would leave it open. Open the port there by hand, and set https.outside_access to by_hand",
        )),
        Err(error) => {
            let is_no = match &error {
                AddPortError::RequestError(error) => is_upnp_no(error),
                _ => true,
            };
            Err(Refusal {
                is_no,
                ..Refusal::new(Asked::Upnp, error)
            })
        }
    }
}

/// The router's number for it.
async fn add_pinhole(
    router: &Ipv6FirewallGateway<Tokio>,
    line: &Line,
    port: u16,
    seconds: u32,
) -> Result<u16, Refusal> {
    let IpAddr::V6(address) = line.address else {
        unreachable!("only IPv6 has pinholes")
    };
    let here = SocketAddrV6::new(address, port, 0, 0);
    let added = router.add_pinhole(PortMappingProtocol::TCP, here, seconds);
    let is_no = |error: &PinholeError| match error {
        PinholeError::RequestError(error) => is_upnp_no(error),
        _ => true,
    };
    clear_answer(Asked::Upnp, UPNP_WAIT, added, is_no).await
}

/// Some routers say yes to an hour and open the port for another time, or for good. Only their list shows it. When
/// that doesn't tell, the yes counts.
async fn only_as_long_as_asked(
    router: &Gateway<Tokio>,
    here: SocketAddr,
) -> (u32, Result<(), Refusal>) {
    let lasts = match listed(router, here).await {
        Some(Some(0)) => NO_END,
        Some(Some(seconds)) if (LEAST..=LASTS).contains(&seconds) => return (seconds, Ok(())),
        Some(Some(seconds)) => seconds,
        _ => return (LASTS, Ok(())),
    };
    let closed = remove_port(router, here.port()).await;
    let refusal = taken_back(Asked::Upnp, &opened_for(lasts), closed.is_ok());
    (lasts, Err(refusal))
}

/// Whether the router has this port open to this server, by its own list. False: to someone else, or to nobody.
/// None: it doesn't tell.
async fn is_ours(router: &Gateway<Tokio>, here: SocketAddr) -> Option<bool> {
    Some(listed(router, here).await?.is_some())
}

/// How many seconds this port is still open to this server, by the router's own list. 0: without an end.
/// Some(None): it is open to another device, to another program on this machine, or to nobody. None: the router
/// doesn't tell.
async fn listed(router: &Gateway<Tokio>, here: SocketAddr) -> Option<Option<u32>> {
    use GetGenericPortMappingEntryError::SpecifiedArrayIndexInvalid;
    let look = async {
        let mut index = 0;
        loop {
            match router.get_generic_port_mapping_entry(index).await {
                Ok(entry)
                    if (entry.external_port, entry.protocol)
                        == (here.port(), PortMappingProtocol::TCP) =>
                {
                    // It can be a name, which tells nothing.
                    let to = entry.internal_client.parse::<IpAddr>();
                    let is_ours = to.ok()? == here.ip() && entry.internal_port == here.port();
                    return Some(is_ours.then_some(entry.lease_duration));
                }
                Ok(_) => index += 1,
                // After the last one.
                Err(SpecifiedArrayIndexInvalid) => return Some(None),
                Err(_) => return None,
            }
        }
    };
    timeout(UPNP_WAIT, look).await.ok().flatten()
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
    use std::{env, fs, future::pending, path::Path, time::Instant};

    use axum::{Router, response::Redirect, routing::get};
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
            "192.0.0.2",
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
        let none = Some(Ipv4Addr::UNSPECIFIED);
        let address = Some(Ipv4Addr::new(203, 0, 113, 5));
        assert_eq!(first_named(none, address), address);
        assert_eq!(first_named(None, none), None);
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

    #[tokio::test]
    async fn only_a_short_answer_from_the_asked_place_counts() {
        let own = "ip=203.0.113.5\n";
        let service = Router::new()
            .route("/", get(async move || own))
            .route("/elsewhere", get(async || Redirect::temporary("/")))
            .route("/long", get(async move || own.repeat(LARGEST_ANSWER / 10)));
        let place = served(service).await;
        let seen = async |path| seen_from(&format!("http://{place}{path}")).await.ok();
        assert_eq!(seen("/").await, Some(Ipv4Addr::new(203, 0, 113, 5)));
        assert_eq!(seen("/elsewhere").await, None);
        assert_eq!(seen("/long").await, None);
    }

    #[test]
    fn a_refusal_is_one_short_line() {
        let refusal = Refusal::new(Asked::Upnp, "<p>\n".repeat(1000));
        assert_eq!(refusal.said, Some("<p> ".repeat(50)));
    }

    #[test]
    fn a_router_names_a_public_address_or_its_own() {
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

    async fn served(service: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
        let listener = listener.unwrap();
        let place = listener.local_addr().unwrap();
        tokio::spawn(axum::serve(listener, service).into_future());
        place
    }

    /// A router's UPnP service that gives each question to `answer`: Ok, or the number of an error. 0: silence,
    /// 1: a page that isn't an answer.
    async fn upnp_that(answer: fn(&str) -> Result<(), u16>) -> Gateway<Tokio> {
        let service = Router::new().fallback(async move |question: String| {
            match answer(&question) {
                Ok(()) => format!(
                    "<e><Body><AddPortMappingResponse/><DeletePortMappingResponse/>\
                     <GetGenericPortMappingEntryResponse><NewRemoteHost/><NewExternalPort>{PORT}</NewExternalPort>\
                     <NewProtocol>TCP</NewProtocol><NewInternalPort>{PORT}</NewInternalPort>\
                     <NewInternalClient>a-name</NewInternalClient><NewEnabled>1</NewEnabled>\
                     <NewPortMappingDescription/><NewLeaseDuration>9</NewLeaseDuration>\
                     </GetGenericPortMappingEntryResponse></Body></e>"
                ),
                Err(0) => pending().await,
                Err(1) => "<html>busy</html>".to_owned(),
                Err(number) => format!(
                    "<e><Body><Fault><detail><UPnPError><errorCode>{number}</errorCode>\
                     <errorDescription>No\nway</errorDescription></UPnPError></detail></Fault></Body></e>"
                ),
            }
        });
        let addr = served(service).await;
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
    async fn no_opening_is_without_an_end() {
        let here = "192.168.1.5:8421".parse().unwrap();
        let asked = async |answer| add_port(&upnp_that(answer).await, here, LASTS).await;
        assert_eq!(asked(|_| Ok(())).await, Ok(true));
        assert_eq!(asked(|_| Err(718)).await, Ok(false));
        let without_end = |question: &str| {
            let is_forever = question.contains(">0</NewLeaseDuration>");
            if is_forever { Ok(()) } else { Err(725) }
        };
        let refusal = asked(without_end).await.unwrap_err();
        assert!(refusal.is_no, "{refusal}");
        let said = refusal.said.unwrap();
        assert!(
            said.contains("without an end") && said.ends_with("to by_hand"),
            "{said}"
        );
        // It can have opened the port and then answered with nonsense.
        let refusal = asked(|_| Err(1)).await.unwrap_err();
        assert!(!refusal.is_no && refusal.said.is_some(), "{refusal}");
    }

    #[tokio::test]
    async fn a_router_that_does_not_tell_whose_port_it_is_gets_asked() {
        let here = "192.168.1.5:8421".parse().unwrap();
        // It names the device, has none after the last one, or doesn't say.
        for (answer, expected) in [(Ok(()), None), (Err(713), Some(false)), (Err(501), None)] {
            let router = upnp_that(match answer {
                Ok(()) => |_| Ok(()),
                Err(713) => |_| Err(713),
                Err(_) => |_| Err(501),
            });
            assert_eq!(is_ours(&router.await, here).await, expected, "{answer:?}");
        }

        let hour = i64::from(LASTS) * SECOND;
        let ask = async |ends_at, answer| {
            let mut opening = nowhere(Way::Upnp, ends_at);
            let router = upnp_that(answer).await;
            let asked = opening.ask_whose(&router, here, 0).await;
            assert_eq!(opening.ends_at, ends_at);
            (asked.ok(), opening.unclear_at)
        };
        let only_short = |question: &str| {
            let is_short = question.contains(">120</NewLeaseDuration>");
            if is_short { Ok(()) } else { Err(501) }
        };
        assert_eq!(ask(hour, only_short).await, (Some(true), None));
        assert_eq!(ask(hour, |_| Err(718)).await, (Some(false), None));
        assert_eq!(ask(hour, |_| Err(501)).await, (None, None));
        // The port may open after all.
        assert_eq!(ask(hour, |_| Err(1)).await, (None, Some(0)));
        // It would last longer than ours did.
        assert_eq!(ask(2 * MINUTE, |_| Ok(())).await, (None, None));
    }

    #[test]
    fn after_silence_it_can_be_open() {
        let hour = i64::from(LASTS) * SECOND;
        // What came back, and until when it can be open then.
        for (asked, after) in [
            (Ok(()), 5 + hour),
            (Err(Refusal::silence(Asked::Upnp)), 5 + hour),
            (Err(Refusal::new(Asked::Upnp, "no")), 7),
        ] {
            let mut opening = nowhere(Way::Upnp, 7);
            let answered = opening.answered(5, LASTS, asked);
            assert_eq!(opening.ends_at, after, "{answered:?}");
        }
        // The router gave a day and didn't take it back. Silence after that makes it no shorter, a yes does.
        let day = 24 * hour;
        let mut opening = nowhere(Way::Upnp, 0);
        let is_open = Refusal {
            is_no: false,
            ..Refusal::new(Asked::Upnp, "")
        };
        let _ = opening.answered(5, 24 * LASTS, Err(is_open));
        assert_eq!(opening.ends_at, 5 + day);
        let _ = opening.answered(6, LASTS, Err(Refusal::silence(Asked::Upnp)));
        assert_eq!(opening.ends_at, 5 + day);
        let _ = opening.answered(7, LASTS, Ok(()));
        assert_eq!(opening.ends_at, 7 + hour);
    }

    /// This machine doesn't have the address, so asking fails before anything is sent.
    fn nowhere(way: Way, ends_at: i64) -> Opening {
        Opening {
            line: Line {
                address: Ipv4Addr::new(203, 0, 113, 5).into(),
                router: Ipv4Addr::new(127, 77, 0, 1).into(),
                interface: 0,
            },
            port: PORT,
            way,
            ends_at,
            ends: None,
            unclear_at: None,
            is_too_long: false,
        }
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

    #[test]
    fn only_a_clear_answer_over_udp_is_a_no() {
        let refused = || io::Error::from(ErrorKind::ConnectionRefused);
        let broken = || io::Error::from(ErrorKind::NetworkDown);
        assert!(is_pcp_no(&pcp::Failure::NotAuthorized(5)));
        assert!(is_pcp_no(&pcp::Failure::Socket(refused())));
        assert!(is_nat_pmp_no(&natpmp::Failure::OutOfResources));
        assert!(is_nat_pmp_no(&natpmp::Failure::Socket(refused())));
        for unclear in [
            pcp::Failure::Nonce,
            pcp::Failure::Timeout,
            pcp::Failure::Socket(broken()),
        ] {
            assert!(!is_pcp_no(&unclear), "{unclear}");
        }
        for unclear in [natpmp::Failure::Timeout, natpmp::Failure::Socket(broken())] {
            assert!(!is_nat_pmp_no(&unclear), "{unclear}");
        }
    }

    #[tokio::test]
    async fn a_clock_that_jumps_ends_no_opening() {
        let mut opening = nowhere(Way::NatPmp, 0);
        opening.lasts(1000, LASTS);
        let much_later = 1000 + 1000 * i64::from(LASTS) * SECOND;
        assert!(!opening.is_over(much_later));
        // So the router is asked, and here there is none.
        assert!(opening.close(much_later).await.is_err());
    }

    #[tokio::test]
    async fn an_opening_that_is_over_is_not_closed_again() {
        for way in [Way::Upnp, Way::Pcp([1, 2, 3]), Way::NatPmp] {
            let mut opening = nowhere(way, 1000);
            assert_eq!(opening.close(1000).await, Ok(()));
            assert!(opening.close(999).await.is_err());
        }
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
        let saved = Path::new(&folder).join("openings");
        let started = Instant::now();
        let answer = match step.as_str() {
            "look" => json!(look(&ipv4, PORT, true).await),
            "home" => json!({ "ipv4": ipv4, "ipv6": home.ipv6 }),
            "renew" | "close" => {
                let text = fs::read(&saved).unwrap();
                let mut openings: Vec<Opening> = serde_json::from_slice(&text).unwrap();
                let mut answers = Vec::new();
                for opening in &mut openings {
                    let done = if step == "renew" {
                        opening.renew(clock::now(), |_| true).await
                    } else {
                        opening.close(clock::now()).await
                    };
                    let lasts = (opening.ends_at - clock::now()) / SECOND;
                    let way = &opening.way;
                    answers.push(json!({ "refusal": done.err(), "way": way, "lasts": lasts }));
                }
                fs::write(&saved, json!(openings).to_string()).unwrap();
                json!(answers)
            }
            _ => {
                let line = if step == "open ipv6" {
                    home.ipv6.unwrap()
                } else {
                    ipv4
                };
                let (mut opened, mut refusals, mut held) = (None, Vec::new(), Vec::new());
                for mut opening in ways(&line, PORT) {
                    // miniupnpd always has PCP too, so nothing else gets that far.
                    if step == "open nat_pmp" && opening.way != Way::NatPmp {
                        continue;
                    }
                    let now = clock::now();
                    let asked = opening.renew(now, |_| true).await;
                    if !opening.is_over(now) {
                        held.push(opening.clone());
                    }
                    match asked {
                        Ok(()) => {
                            opened = Some(opening);
                            break;
                        }
                        Err(refusal) => refusals.push(refusal),
                    }
                }
                fs::write(&saved, json!(held).to_string()).unwrap();
                let maybe_open = held.len() - usize::from(opened.is_some());
                json!({ "opened": opened, "refusals": refusals, "maybe_open": maybe_open })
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
