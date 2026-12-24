//! Outside access: how the server is reached from the internet, looking after the port on the router, its
//! route, and `rustfin outside-access`. How the router is asked is in `router.rs`.

use std::{
    fmt::{self, Display, Formatter, Write},
    fs,
    io::ErrorKind,
    mem,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State as Shared};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    join, select,
    sync::watch,
    time::{sleep, timeout},
};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{App, CommonErrors, GuardErrors},
    clock::{self, Clock, HOUR},
    db, dns,
    edit_settings::Running,
    http,
    https::{self, Https, KEEP_NAME},
    jobs,
    record::replace_file,
    router::{self, Asked, Home, Line, Opening, Refusal, Sharing},
    self_check::Warning,
    sessions::{Admin, OrKey},
    settings::{self, OutsideAccess, Settings},
    setup,
};

/// The job.
pub const LOOK_AFTER: &str = "look after outside access";

const SETTING: &str = "https.outside_access";
/// In the config folder and not in the database: it is about this machine and its router, so neither a backup
/// nor a restore may change it.
const FILE: &str = "outside-access.json";
/// How long the first look after a start waits for the other job to find the DNS records right.
const DNS_WAIT: u32 = 30;
/// How long an outside check waits for the address of this home. Its page waits 5 seconds for one try.
const SEEN_WAIT: Duration = Duration::from_secs(3);

/// What keeps people from getting in from outside.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = OutsideAccessProblem)]
pub enum Problem {
    /// There is no admin yet.
    SetupNotFinished,
    /// The HTTPS port, the certificate or the DNS records are not right, or not yet.
    HttpsNotWorking,
    /// The port is open, or you opened it, but the DNS records are not right, so the server's name may not lead
    /// there.
    DnsNotRight,
    /// The server runs in a container with a network of its own.
    NeedsHostNetwork,
    /// The server doesn't listen on the address that the router would have to lead to.
    NotListening,
    /// The server finds no way through a router to the internet.
    NoRouter,
    /// Others use the home's IPv4 address too, and there is no IPv6 address that stays.
    SharedAddress,
    /// The router didn't open the port in any way the server knows.
    RouterRefused,
}

impl Problem {
    /// What is wrong and what to do. It goes in the log too, so without names and addresses.
    pub fn message(self) -> &'static str {
        match self {
            Self::SetupNotFinished => {
                "Outside access waits until the server is set up. Open the server at home and make the first admin account."
            }
            Self::HttpsNotWorking => {
                "Outside access waits until HTTPS works: its port, its certificate and, with a token, its DNS records. The server's log and its warnings say what is wrong there. If they say nothing, the server is still busy with it."
            }
            Self::DnsNotRight => {
                "The DNS records aren't as they should be, so people may not get in by the server's name. The server's log and its warnings say what is wrong."
            }
            Self::NeedsHostNetwork => {
                "The server runs in a container with a network of its own, so it can't ask your router. Give the container host networking, or open the port on the router yourself and set https.outside_access to by_hand."
            }
            Self::NotListening => {
                "The server doesn't listen on the address that your router would lead people to. Take http.address out of the settings, or set it to ::, then restart the server."
            }
            Self::NoRouter => {
                "The server finds no way through a router to the internet, so nobody can reach it from outside. Check this machine's internet connection. It is also like this when a VPN on this machine takes everything that goes to the internet."
            }
            Self::SharedAddress => {
                "Nobody can reach your home from outside: your provider or a second router has your home's IPv4 address, and this machine has no IPv6 address that stays. Ask your provider for an IPv4 address of your own or for IPv6, put a second router of your own in bridge mode, or use Tailscale: see docs/guides/tailscale.md. If your router passes every port on to one device (DMZ, exposed host), the server can't tell that from a shared address: switch that off, and open only the port in https.port."
            }
            Self::RouterRefused => {
                "Your router didn't open the port. Switch on UPnP or PCP in its settings, or open the port there yourself and set https.outside_access to by_hand. If neither works, use Tailscale: see docs/guides/tailscale.md. `rustfin outside-access status` shows what the router answered."
            }
        }
    }

    /// The first is part of getting started, and HTTPS has warnings of its own for the other two.
    fn is_warning(self) -> bool {
        !matches!(
            self,
            Self::SetupNotFinished | Self::HttpsNotWorking | Self::DnsNotRight
        )
    }
}

/// What the server's name leads to, and so which DNS records there should be.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Leads {
    /// This machine's address at home. Nobody gets in from outside through it.
    #[default]
    Home,
    /// The home's own public IPv4 address. The second name then leads to this machine at home.
    Ipv4(Ipv4Addr),
    /// This machine's public IPv6 address. Over IPv4 the name still leads to it at home.
    Ipv6(Ipv6Addr),
}

impl Leads {
    fn over(self) -> Option<Over> {
        match self {
            Self::Home => None,
            Self::Ipv4(_) => Some(Over::Ipv4),
            Self::Ipv6(_) => Some(Over::Ipv6),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
#[schema(as = OutsideAccessOver)]
pub enum Over {
    Ipv4,
    /// Some networks have no IPv6 yet, and from those nobody gets in this way.
    Ipv6,
}

impl From<IpAddr> for Over {
    fn from(address: IpAddr) -> Self {
        if address.is_ipv4() {
            Self::Ipv4
        } else {
            Self::Ipv6
        }
    }
}

impl Display for Over {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ipv4 => "IPv4",
            Self::Ipv6 => "IPv6",
        })
    }
}

/// A no from the router, or silence.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, ToSchema)]
#[schema(as = OutsideAccessAnswer)]
struct Answer {
    over: Over,
    asked: Asked,
    /// What the router said, or what is wrong with that. None: no answer came.
    said: Option<String>,
}

impl Answer {
    fn new(line: &Line, refusal: Refusal) -> Self {
        Self {
            over: line.address.into(),
            asked: refusal.asked,
            said: refusal.said,
        }
    }
}

/// An opening on the router, or one that may be there because an answer got lost.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Held {
    opening: Opening,
    /// Set: the server's name leads to it, and by the router's last yes it is open until then. None: it is only
    /// here to be closed.
    counts_until: Option<i64>,
    /// The log has said that the router didn't close it.
    #[serde(default)]
    is_told: bool,
}

impl Held {
    /// The same port on the same line. However it was asked for, the router can have only one opening there, so
    /// closing one closes the other.
    fn is_beside(&self, other: &Opening) -> bool {
        self.opening.port == other.port && self.opening.line.is_same(&other.line)
    }

    fn is(&self, other: &Opening) -> bool {
        self.is_beside(other) && self.opening.asked() == other.asked()
    }
}

/// What the server knows, as in its file.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct State {
    /// What the server ran with then.
    mode: Option<OutsideAccess>,
    /// At most one for each way to ask, on each line and port.
    held: Vec<Held>,
    /// Set: the file couldn't be read, or not all of it. Until then the router can have something open that isn't
    /// in here.
    unknown_until: Option<i64>,
    leads: Leads,
    /// The home's own, as last seen.
    public_ipv4: Option<Ipv4Addr>,
    /// The one the internet saw last. Others can have it too.
    seen_ipv4: Option<Ipv4Addr>,
    /// The one before that.
    seen_before: Option<Ipv4Addr>,
    sharing: Option<Sharing>,
    problem: Option<Problem>,
    /// From the last time the router was asked, for each kind of address.
    answers: Vec<Answer>,
    ipv4_tried_at: Option<i64>,
    looked_at: Option<i64>,
}

impl State {
    /// With what is wrong with the file. Then only the openings are taken from it, as far as they can be read:
    /// they still have to be closed after a change to an older version, which may not know every word in it.
    fn read(config: &Path, now: i64) -> (Self, Option<anyhow::Error>) {
        let path = config.join(FILE);
        let unknown = Self {
            // Nothing is asked for that lasts longer.
            unknown_until: Some(now + HOUR),
            ..Self::default()
        };
        let (state, error) = match fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (unknown, Some(error.into())),
            Ok(text) => match serde_json::from_slice(&text) {
                Ok(state) => (state, None),
                Err(error) => {
                    let state = Self {
                        held: openings_in(&text),
                        ..unknown
                    };
                    (state, Some(anyhow::Error::from(error)))
                }
            },
        };
        let cant_read = || format!("can't read {}", path.display());
        (state, error.map(|error| error.context(cant_read())))
    }

    /// What is over is not in use either. To use it again takes all that has to be true for a new one.
    fn forget_over(&mut self, now: i64) {
        let is_ahead = |end: &i64| *end > now;
        self.unknown_until = self.unknown_until.filter(is_ahead);
        for held in &mut self.held {
            held.counts_until = held.counts_until.filter(is_ahead);
        }
        self.held.retain(|held| !held.opening.is_over(now));
    }

    fn in_use(&self) -> Option<&Held> {
        self.held.iter().find(|held| held.counts_until.is_some())
    }

    /// Where the opening in use lets people in.
    fn leads_in_use(&self) -> Option<Leads> {
        match self.in_use()?.opening.line.address {
            IpAddr::V4(_) => self.public_ipv4.map(Leads::Ipv4),
            IpAddr::V6(address) => Some(Leads::Ipv6(address)),
        }
    }

    /// Those that nobody gets in by, or should. Not the ones beside the one in use: they go when that goes.
    fn unused(&self) -> Vec<Opening> {
        let in_use = self.in_use();
        let held = self.held.iter().map(|held| &held.opening);
        held.filter(|opening| in_use.is_none_or(|used| !used.is_beside(opening)))
            .cloned()
            .collect()
    }

    fn put(&mut self, opening: &Opening, now: i64) {
        let at = self.held.iter().position(|held| held.is(opening));
        match at {
            Some(at) if opening.is_over(now) => drop(self.held.remove(at)),
            Some(at) => {
                let held = &mut self.held[at];
                held.opening = opening.clone();
                // A router that refuses to close it can still let it end sooner.
                held.counts_until = held.counts_until.map(|end| end.min(opening.ends_at));
            }
            None if opening.is_over(now) => {}
            None => self.held.push(Held {
                opening: opening.clone(),
                counts_until: None,
                is_told: false,
            }),
        }
    }

    fn use_only(&mut self, opening: &Opening) {
        for held in &mut self.held {
            held.counts_until = held.is(opening).then_some(held.opening.ends_at);
        }
    }

    fn use_nothing(&mut self) {
        for held in &mut self.held {
            held.counts_until = None;
        }
    }

    fn saw_ipv4(&mut self, address: Ipv4Addr) {
        let had = self.seen_ipv4.replace(address);
        self.seen_before = had.filter(|had| *had != address).or(self.seen_before);
    }

    fn answered(&mut self, over: Over, answers: Vec<Answer>) {
        self.answers.retain(|answer| answer.over != over);
        self.answers.extend(answers);
    }
}

/// Every opening in the file that this version knows.
fn openings_in(text: &[u8]) -> Vec<Held> {
    let all: serde_json::Value = serde_json::from_slice(text).unwrap_or_default();
    let all = all["held"].as_array().into_iter().flatten();
    all.filter_map(|held| Held::deserialize(held).ok())
        .collect()
}

/// The IPv4 address that the internet sees for this home.
#[derive(Clone, Copy)]
pub struct SeenIpv4 {
    pub address: Ipv4Addr,
    /// Others outside this home come from it too, as far as the server knows.
    pub is_shared: bool,
    /// The one before it. A connection that is older than the change still shows it.
    pub before: Option<Ipv4Addr>,
}

pub struct Outside {
    settings: settings::Https,
    /// None: the port in the settings is 0, which nobody can open.
    port: Option<NonZeroU16>,
    listens_at: IpAddr,
    config: PathBuf,
    state: Mutex<State>,
    /// True: the server stops, and must ask for nothing new.
    stopping: watch::Sender<bool>,
    /// True: the router has a request to open the port and hasn't answered yet.
    asking: watch::Sender<bool>,
    /// Locked while the job works.
    working: tokio::sync::Mutex<()>,
}

impl Outside {
    pub fn new(settings: &Settings) -> Self {
        let mode = settings.https.outside_access;
        let config = settings.folders.config.clone();
        let (mut state, error) = State::read(&config, clock::now());
        if let Some(error) = error {
            tracing::error!(
                error = format!("{error:#}"),
                "the server may not know everything that it opened on the router. What it doesn't know ends within an hour"
            );
        }
        // Otherwise the name goes on leading where it did until the job has looked. DNS servers would remember
        // a wrong answer for minutes.
        if mode == OutsideAccess::Off {
            state.leads = Leads::Home;
        }
        if mode != OutsideAccess::On {
            state.use_nothing();
        }
        if state.mode != Some(mode) {
            state.problem = None;
        }
        Self {
            port: NonZeroU16::new(settings.https.port),
            settings: settings.https.clone(),
            listens_at: settings.http.address,
            config,
            state: Mutex::new(state),
            stopping: watch::Sender::new(false),
            asking: watch::Sender::new(false),
            working: tokio::sync::Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no panic while locked")
    }

    /// Changes what the server knows, and then its file.
    fn change(&self, change: impl FnOnce(&mut State)) -> Result<()> {
        let text = {
            let mut state = self.state();
            change(&mut state);
            serde_json::to_string(&*state)?
        };
        // Not while it is locked: requests wait for that, and a disk can be slow. Only the job and what runs
        // before or after it come here, so an older text never takes the place of a newer one.
        let path = self.config.join(FILE);
        replace_file(&path, &text).with_context(|| format!("can't write {}", path.display()))
    }

    /// The same, where the work goes on all the same. False: it isn't in the file.
    fn note(&self, change: impl FnOnce(&mut State)) -> bool {
        let changed = self.change(change);
        if let Err(error) = &changed {
            tracing::error!(error = format!("{error:#}"), "outside access");
        }
        changed.is_ok()
    }

    /// What the owner wants, in the settings the server runs with.
    pub fn mode(&self) -> OutsideAccess {
        self.settings.outside_access
    }

    /// Whether the job has anything to look after: also what is left on a router from before, or may be.
    pub fn has_work(&self) -> bool {
        let state = self.state();
        self.mode() != OutsideAccess::Off || !state.held.is_empty() || state.unknown_until.is_some()
    }

    /// At a start where the job has nothing to do: otherwise `status` would go on saying that the server runs
    /// with the setting from before.
    pub fn note_mode(&self) {
        let is_old = |had: OutsideAccess| had != self.mode();
        if self.state().mode.is_some_and(is_old) {
            self.note(|state| state.mode = Some(self.mode()));
        }
    }

    /// The IPv4 address that the internet sees when someone at home asks, also when outside access is off. Asked
    /// for each time, because the provider can change it at any moment. None: nobody can tell now.
    pub async fn seen_ipv4(&self) -> Option<SeenIpv4> {
        let address = if cfg!(test) {
            // What `has_seen_ipv4` says, in place of the internet.
            self.state().seen_ipv4?
        } else {
            let line = read_home().ipv4?;
            timeout(SEEN_WAIT, router::seen(&line)).await.ok()?.ok()?
        };
        let mut state = self.state();
        state.saw_ipv4(address);
        Some(SeenIpv4 {
            address,
            is_shared: state.sharing == Some(Sharing::Shared),
            before: state.seen_before,
        })
    }

    #[cfg(test)]
    pub fn has_seen_ipv4(&self, address: Ipv4Addr, sharing: Sharing) {
        let mut state = self.state();
        state.saw_ipv4(address);
        state.sharing = Some(sharing);
    }

    /// Where the server's name should lead now.
    pub fn leads(&self) -> Leads {
        self.state().leads
    }

    pub fn warning(&self) -> Option<Warning> {
        let problem = self.state().problem.filter(|problem| problem.is_warning());
        problem.map(|problem| Warning::OutsideAccessNotWorking { problem })
    }

    fn listens_on(&self, address: IpAddr) -> bool {
        match self.listens_at {
            IpAddr::V6(all) if all.is_unspecified() => true,
            IpAddr::V4(all) if all.is_unspecified() => address.is_ipv4(),
            one => one == address,
        }
    }

    async fn run(&self, app: &App) -> Result<()> {
        // First, so that a disk that is full fails the job. Nothing may be opened that isn't in the file.
        let now = app.clock.now();
        let written = self.change(|state| {
            state.mode = Some(self.mode());
            state.forget_over(now);
        });
        let (leads, problem) = match self.mode() {
            OutsideAccess::Off => (Leads::Home, None),
            // Closing needs no file.
            OutsideAccess::On if written.is_err() => match self.missing(app).await? {
                Some(problem) => {
                    self.state().use_nothing();
                    (Leads::Home, Some(problem))
                }
                None => return written,
            },
            OutsideAccess::ByHand => self.by_hand().await,
            OutsideAccess::On => self.by_router(app).await?,
        };
        let (had, before) = {
            let state = self.state();
            (state.leads, state.problem)
        };
        // Otherwise the other job has not made the new records yet.
        let problem = problem.or_else(|| dns_problem(&app.https, leads).filter(|_| leads == had));
        let written = written.and(self.change(|state| {
            state.leads = leads;
            state.problem = problem;
            state.looked_at = Some(app.clock.now());
        }));
        if leads != had {
            match leads.over() {
                Some(over) => {
                    tracing::info!(%over, "outside access: the server's name leads outside now")
                }
                None => tracing::info!("outside access: the server's name leads home now"),
            }
        }
        if problem != before {
            app.self_check.look(app).await;
        }
        self.close_unused(app).await;
        if leads != had {
            // Once more when it runs already: that run has the old address.
            jobs::want(&app.db, KEEP_NAME).await?;
            app.jobs.start_wanted(KEEP_NAME);
        }
        written
    }

    /// What has to be true before anything is opened, and as long as it is open.
    async fn missing(&self, app: &App) -> Result<Option<Problem>> {
        Ok(if !setup::is_done(&app.db).await? {
            Some(Problem::SetupNotFinished)
        } else if self.port.is_none() || !app.https.serves(app.clock.now()) {
            Some(Problem::HttpsNotWorking)
        } else if !https::knows_own_addresses() {
            Some(Problem::NeedsHostNetwork)
        } else {
            None
        })
    }

    /// Asks the router for the port, or renews what is open. Returns where the name should lead.
    async fn by_router(&self, app: &App) -> Result<(Leads, Option<Problem>)> {
        let (missing, port) = (self.missing(app).await?, self.port);
        let (None, Some(port)) = (missing, port) else {
            self.note(State::use_nothing);
            return Ok((Leads::Home, missing));
        };
        let home = read_home();
        let looking = async {
            let line = home.ipv4.as_ref()?;
            Some(router::look(line, port, true).await)
        };
        let ((), seen) = join!(self.keep(&home, port, &app.clock), looking);
        self.saw(seen);
        let (in_use, sharing, tried_at) = {
            let state = self.state();
            (state.leads_in_use(), state.sharing, state.ipv4_tried_at)
        };
        let (ipv4, ipv6) = self.usable(&home);
        let is_own = sharing == Some(Sharing::Own);
        let now = app.clock.now();
        let is_tried = tried_at.is_some_and(|at| (0..HOUR).contains(&(now - at)));
        let to_try = match in_use {
            // Networks without IPv6 get in too then.
            Some(Leads::Ipv6(_)) if is_own && !is_tried => [ipv4, None],
            Some(_) => [None, None],
            None if is_own => [ipv4, ipv6],
            None => [ipv6, ipv4],
        };
        let mut to_try = to_try.into_iter().flatten().peekable();
        if to_try.peek().is_none() {
            return Ok(match in_use {
                Some(leads) => (leads, None),
                None => (Leads::Home, Some(self.nothing_to_try(&home))),
            });
        }
        // Not asked while something is open: a DNS host that is silent for a while closes nothing.
        if !self.dns_is_right(app, in_use.is_none()).await? {
            return Ok(match in_use {
                Some(leads) => (leads, None),
                // The records can be wrong for outside only, as when someone else has the second name. Those for
                // home are asked for then, or nothing would ever be opened again.
                None if app.https.has_records(self.leads()) == Some(false) => {
                    (Leads::Home, Some(Problem::HttpsNotWorking))
                }
                None => (self.leads(), Some(Problem::HttpsNotWorking)),
            });
        }
        for line in to_try {
            if self.open(&line, port, &app.clock).await {
                break;
            }
        }
        let in_use = self.state().leads_in_use();
        Ok(match in_use {
            Some(leads) => (leads, None),
            None => (Leads::Home, Some(Problem::RouterRefused)),
        })
    }

    /// The owner opened the port. Asks the router for nothing, not even for its address.
    async fn by_hand(&self) -> (Leads, Option<Problem>) {
        let mut home = read_home();
        let knows_home = https::knows_own_addresses();
        let mut seen = None;
        if let (Some(line), Some(port)) = (&home.ipv4, self.port) {
            let mut found = router::look(line, port, false).await;
            if !knows_home {
                // The first router from here is the container's, which passes everything on.
                found.sharing = Sharing::NotKnown;
            }
            seen = Some(found);
        }
        if !knows_home {
            home.ipv6 = None;
        }
        self.saw(seen);
        let (ipv4, ipv6) = self.usable(&home);
        let (had, public, sharing) = {
            let state = self.state();
            // Also one that this home shares: the owner can have opened the port on a second router too.
            let public = state.public_ipv4.or(state.seen_ipv4);
            (state.leads, public, state.sharing)
        };
        let ipv4 = ipv4.and(public).map(Leads::Ipv4);
        let ipv6 = ipv6.and_then(|line| match line.address {
            IpAddr::V6(address) => Some(Leads::Ipv6(address)),
            IpAddr::V4(_) => None,
        });
        let prefers_ipv6 = match sharing {
            Some(Sharing::Own) => false,
            Some(Sharing::Shared) => true,
            // One look that can't tell is no reason to change over.
            Some(Sharing::NotKnown) | None => had.over() == Some(Over::Ipv6),
        };
        let leads = if prefers_ipv6 {
            ipv6.or(ipv4)
        } else {
            ipv4.or(ipv6)
        };
        match leads {
            Some(leads) => (leads, None),
            // The network can be down for a moment.
            None if home.ipv4.is_none() && home.ipv6.is_none() => (had, Some(Problem::NoRouter)),
            None => (Leads::Home, Some(self.nothing_to_try(&home))),
        }
    }

    /// `seen`: None without IPv4, or while the network is down.
    fn saw(&self, seen: Option<router::Outside>) {
        self.note(|state| {
            state.sharing = seen.as_ref().map(|seen| seen.sharing);
            let address = seen.as_ref().and_then(|seen| seen.address);
            if let Some(address) = address {
                state.saw_ipv4(address);
            }
            match seen {
                None => {}
                Some(seen) if seen.sharing == Sharing::Shared => {
                    state.public_ipv4 = None;
                    // It leads to someone else's router.
                    let is_ipv4 = |held: &Held| held.opening.line.address.is_ipv4();
                    if state.in_use().is_some_and(is_ipv4) {
                        state.use_nothing();
                    }
                }
                Some(seen) => state.public_ipv4 = seen.address.or(state.public_ipv4),
            }
        });
    }

    /// The lines that can lead people here.
    fn usable(&self, home: &Home) -> (Option<Line>, Option<Line>) {
        let is_reached = |line: &Line| self.listens_on(line.address);
        let has_ipv4 = self.state().public_ipv4.is_some() || self.mode() == OutsideAccess::ByHand;
        (
            home.ipv4.clone().filter(is_reached).filter(|_| has_ipv4),
            home.ipv6.clone().filter(is_reached),
        )
    }

    fn nothing_to_try(&self, home: &Home) -> Problem {
        // By hand that doesn't stop anyone.
        let is_shared =
            self.mode() == OutsideAccess::On && self.state().sharing == Some(Sharing::Shared);
        let mut lines = home.ipv4.iter().filter(|_| !is_shared).chain(&home.ipv6);
        if lines.any(|line| !self.listens_on(line.address)) {
            Problem::NotListening
        } else if is_shared {
            Problem::SharedAddress
        } else {
            Problem::NoRouter
        }
    }

    /// Renews what is in use. After a no, or on another line than it was, it isn't in use any more.
    async fn keep(&self, home: &Home, port: NonZeroU16, clock: &Clock) {
        let in_use = self.state().in_use().map(|held| held.opening.clone());
        let Some(mut opening) = in_use else {
            return;
        };
        let address = opening.line.address;
        let line = if address.is_ipv4() {
            &home.ipv4
        } else {
            &home.ipv6
        };
        let is_kept = if opening.port != port || !self.listens_on(address) {
            false
        } else if let Some(line) = line {
            if line.is_same(&opening.line) {
                opening.line = line.clone();
                match self.ask(opening, clock).await {
                    Ok(()) => return,
                    // It wasn't asked any more.
                    Err(_) if self.is_stopping() => return,
                    Err(refusal) => {
                        let is_unclear = !refusal.is_no;
                        let answer = Answer::new(line, refusal);
                        self.note(|state| state.answered(answer.over, vec![answer]));
                        is_unclear
                    }
                }
            } else {
                false
            }
        } else {
            // The network can be down for a moment.
            true
        };
        if !is_kept {
            self.note(State::use_nothing);
        }
    }

    /// Whether the DNS host has our records as they should be. When it is silent in this run and the name leads
    /// outside since the last one, that counts: with the port closed nobody could use the name, at home either.
    async fn dns_is_right(&self, app: &App, waits: bool) -> Result<bool> {
        let is_right = || app.https.has_records(self.leads());
        for _ in 0..DNS_WAIT {
            if !waits || is_right().is_some() {
                break;
            }
            sleep(Duration::from_secs(1)).await;
        }
        if let Some(is_right) = is_right() {
            return Ok(is_right);
        }
        let leads = self.leads();
        let records = app.https.records(leads);
        let is_settled = dns::is_settled(&app.db, self.settings.dns_host, &records).await?;
        Ok(leads != Leads::Home && !records.is_empty() && is_settled)
    }

    /// Asks in every way until one works, and that one is in use from then on.
    async fn open(&self, line: &Line, port: NonZeroU16, clock: &Clock) -> bool {
        let over = line.address.into();
        if over == Over::Ipv4 {
            self.note(|state| state.ipv4_tried_at = Some(clock.now()));
        }
        let mut answers = Vec::new();
        let mut is_open = false;
        for new in router::ways(line, port) {
            // One that got no answer before is asked for with the same number, or they would pile up.
            let held = self.state().held.iter().find(|held| held.is(&new)).cloned();
            let opening = held.map_or(new, |held| held.opening);
            match self.ask(opening, clock).await {
                Ok(()) => {
                    is_open = true;
                    break;
                }
                // The others weren't asked.
                Err(_) if self.is_stopping() => return false,
                Err(refusal) => answers.push(Answer::new(line, refusal)),
            }
        }
        for answer in &answers {
            let said = answer.said.as_deref().unwrap_or("no answer");
            tracing::debug!(%over, asked = %answer.asked, said, "the router didn't open the port");
        }
        self.note(|state| state.answered(over, answers));
        is_open
    }

    /// Asks for one opening. After a yes it is the one in use. What may be open is in the file all the time.
    async fn ask(&self, mut opening: Opening, clock: &Clock) -> Result<(), Refusal> {
        let now = clock.now();
        let write_down = |maybe: &Opening| {
            self.asking.send_replace(true);
            !self.is_stopping() && self.note(|state| state.put(maybe, now))
        };
        let asked = opening.renew(now, write_down).await;
        self.note(|state| {
            state.put(&opening, now);
            if asked.is_ok() {
                state.use_only(&opening);
            }
        });
        self.asking.send_replace(false);
        asked
    }

    async fn close_unused(&self, app: &App) {
        // What looks like ours in the router's list can be the rule that the owner made. Ours ends by itself.
        if self.mode() == OutsideAccess::ByHand {
            return;
        }
        let (is_open, unused) = {
            let state = self.state();
            (state.in_use().is_some(), state.unused())
        };
        // Until the name leads to the new way, people still come in by the old one. The next run closes it.
        if is_open && app.https.has_records(self.leads()) != Some(true) {
            return;
        }
        self.close(unused, &app.clock).await;
    }

    async fn close(&self, openings: Vec<Opening>, clock: &Clock) {
        join_all(openings.into_iter().map(async |mut opening| {
            let now = clock.now();
            let closed = opening.close(now).await;
            let mut is_told = false;
            self.note(|state| {
                state.put(&opening, now);
                let held = state.held.iter_mut().find(|held| held.is(&opening));
                is_told = held.is_some_and(|held| mem::replace(&mut held.is_told, true));
            });
            let port = opening.port;
            match closed {
                Ok(()) => tracing::info!(port, "the port on the router is closed"),
                Err(_) if is_told && !self.is_stopping() => {}
                Err(refusal) => {
                    let how_long = can_stay_open(&opening);
                    tracing::warn!(port, %refusal, "the port on the router may still be open: {how_long}");
                }
            }
        }))
        .await;
    }

    fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }

    /// The server stops: from now on the job asks for nothing more.
    pub fn stop(&self) {
        self.stopping.send_replace(true);
    }

    /// Waits for the stop, then closes everything, for `at_most` so long. What the router didn't close stays in
    /// the file for the next start.
    pub async fn close_at_stop(&self, clock: Clock, at_most: Duration) {
        let mut stopping = self.stopping.subscribe();
        let _ = stopping.wait_for(|is_stopping| *is_stopping).await;
        // As in `close_unused`.
        if self.mode() == OutsideAccess::ByHand {
            return;
        }
        let closing = async {
            // The job lets go of it once the router has answered what it was asked already.
            let _alone = self.working.lock().await;
            let all: Vec<_> = {
                let state = self.state();
                state.held.iter().map(|held| held.opening.clone()).collect()
            };
            self.close(all, &clock).await;
        };
        if timeout(at_most, closing).await.is_err() {
            for held in &self.state().held {
                tracing::warn!(
                    port = held.opening.port,
                    "the router didn't say in time that the port is closed: {}",
                    can_stay_open(&held.opening)
                );
            }
        }
    }
}

/// The records are wrong or can't be made, as far as this run of the server knows.
fn dns_problem(https: &Https, leads: Leads) -> Option<Problem> {
    let is_wrong = leads != Leads::Home && https.has_records(leads) == Some(false);
    is_wrong.then_some(Problem::DnsNotRight)
}

fn can_stay_open(opening: &Opening) -> String {
    let end = clock::show(opening.ends_at);
    format!("it can stay open until {end} UTC")
}

/// Without any line when the system doesn't tell.
fn read_home() -> Home {
    Home::read().unwrap_or_else(|error| {
        tracing::debug!(%error, "can't read which router leads to the internet");
        Home {
            ipv4: None,
            ipv6: None,
        }
    })
}

/// The job.
pub async fn look_after(app: App) -> Result<()> {
    let outside = &app.outside;
    let (mut stopping, mut asking) = (outside.stopping.subscribe(), outside.asking.subscribe());
    let stopped = async {
        let _ = stopping.wait_for(|is_stopping| *is_stopping).await;
        // Closing the port while the router still has the request to open it could come too early.
        let _ = asking.wait_for(|is_asking| !*is_asking).await;
    };
    select! {
        biased;
        () = stopped => Ok(()),
        done = async {
            let _alone = outside.working.lock().await;
            outside.run(&app).await
        } => done,
    }
}

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(show))
}

/// Outside access, as it is now. Times are milliseconds since 1970.
#[derive(Serialize, ToSchema)]
#[schema(as = OutsideAccess)]
struct Shown {
    /// The setting `https.outside_access` that the server runs with.
    mode: OutsideAccess,
    /// Where to open the server from outside, such as `https://tv.example.com:8421`. None: the mode is `off`.
    address: Option<String>,
    /// Always leads to the server at home. Some routers don't let devices at home use the other one. None: no
    /// DNS record is needed for it now, so nothing leads there, or your own certificate isn't for this name.
    second_address: Option<String>,
    /// How people get in. None: they don't. By hand it is the server's best guess: it can't see what the
    /// router does.
    open: Option<ShownOpen>,
    /// None: the server has not looked yet, or this machine has no IPv4 router.
    sharing: Option<Sharing>,
    problem: Option<ShownProblem>,
    /// Each way to ask that the router refused, or didn't answer, when it was last asked.
    answers: Vec<Answer>,
    /// The router may still let people in by an opening that the server wants closed, and goes on trying to close.
    /// Also for an hour after the server couldn't read what it had opened before.
    may_be_open: bool,
    /// The DNS records there should be now. Without a token you make them yourself. Empty: the server has no
    /// name, or can't tell this machine's address at home.
    records: Vec<ShownRecord>,
    /// When the server last looked after all this. It does so every 5 minutes. None: not yet.
    looked_at: Option<i64>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = OutsideAccessOpen)]
struct ShownOpen {
    over: Over,
    /// None: you opened the port yourself.
    asked: Option<Asked>,
    /// When it closes unless the server renews it. None: you opened the port yourself.
    ends_at: Option<i64>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = ShownOutsideAccessProblem)]
struct ShownProblem {
    problem: Problem,
    /// What is wrong and what to do, in English.
    message: &'static str,
}

#[derive(Serialize, ToSchema)]
#[schema(as = OutsideAccessRecord)]
struct ShownRecord {
    name: String,
    /// `A` or `AAAA`.
    kind: String,
    content: String,
}

impl Shown {
    fn new(settings: &settings::Https, https: &Https, mut state: State, now: i64) -> Self {
        // The job can have failed for that long.
        state.forget_over(now);
        let mode = settings.outside_access;
        let is_on = mode != OutsideAccess::Off;
        let name = settings.name.as_deref();
        let has_second = state.leads.over() == Some(Over::Ipv4);
        let open = match mode {
            OutsideAccess::Off => None,
            OutsideAccess::On => state.in_use().map(|held| ShownOpen {
                over: held.opening.line.address.into(),
                asked: Some(held.opening.asked()),
                ends_at: held.counts_until,
            }),
            OutsideAccess::ByHand => state.leads.over().map(|over| ShownOpen {
                over,
                asked: None,
                ends_at: None,
            }),
        };
        let records = https.records(state.leads).into_iter();
        Self {
            mode,
            address: address(settings),
            second_address: name
                .filter(|_| is_on && has_second)
                .map(second_name)
                .filter(|second| https::own_certificate_is_for(settings, second))
                .map(|second| https::address(&second, settings.port)),
            open,
            sharing: state.sharing.filter(|_| is_on),
            problem: state.problem.map(|problem| ShownProblem {
                problem,
                message: problem.message(),
            }),
            may_be_open: !state.unused().is_empty() || state.unknown_until.is_some(),
            answers: state.answers,
            records: records
                .map(|record| ShownRecord {
                    name: record.name,
                    kind: record.kind,
                    content: record.content,
                })
                .collect(),
            looked_at: state.looked_at,
        }
    }
}

/// Outside access: how people get in, and what is wrong. For admins, and their API keys.
///
/// The setting `https.outside_access` says what should be, see `changeSetting`. The job
/// `look after outside access` does the work.
#[utoipa::path(
    get,
    path = "/outside-access",
    operation_id = "getOutsideAccess",
    responses((status = 200, description = "As it is now", body = Shown), GuardErrors, CommonErrors)
)]
async fn show(_by: OrKey<Admin>, Shared(app): Shared<App>) -> Json<Shown> {
    let mut state = app.outside.state().clone();
    // The other job can have found out more since.
    if matches!(state.problem, None | Some(Problem::DnsNotRight)) {
        state.problem = dns_problem(&app.https, state.leads);
    }
    let now = app.clock.now();
    Json(Shown::new(&app.outside.settings, &app.https, state, now))
}

/// `rustfin outside-access status`. From the settings and the server's file, so also while it doesn't run.
pub fn show_status(settings: Settings) -> Result<()> {
    let config = &settings.folders.config;
    let (state, error) = State::read(config, clock::now());
    let runs = http::check_health(&settings.http).is_ok();
    let has_token = https::has_token(config);
    print!("{}", status(&settings, state, runs, has_token));
    if let Some(error) = error {
        println!("{error:#}");
    }
    Ok(())
}

fn status(settings: &Settings, mut state: State, runs: bool, has_token: bool) -> String {
    let mode = settings.https.outside_access;
    let had_mode = state.mode;
    let is_new = had_mode != Some(mode);
    if mode != OutsideAccess::On {
        state.use_nothing();
    }
    let now = clock::now();
    state.forget_over(now);
    let (held, unknown_until) = (state.unused(), state.unknown_until);
    let shown = Shown::new(&settings.https, &Https::new(settings), state, now);
    let mut text = String::new();
    let mut say = |line: fmt::Arguments| writeln!(text, "{line}").expect("a text takes everything");

    say(format_args!(
        "Outside access is {}.",
        match mode {
            OutsideAccess::Off => "off",
            OutsideAccess::On => "on",
            OutsideAccess::ByHand => "on, and you open the port on the router yourself",
        }
    ));
    if let Some(address) = &settings.http.public_address {
        say(format_args!(
            "People outside use {address}, from http.public_address. If nobody gets in there, look at your reverse proxy and at the way to it."
        ));
    }
    match (runs, is_new) {
        (false, _) => say(format_args!(
            "The server isn't running, so nobody gets in. This is from when it last ran."
        )),
        (true, true) if (mode, had_mode) != (OutsideAccess::Off, None) => say(format_args!(
            "The server still runs with another setting, or has not looked after it yet. Restart it if you changed the setting."
        )),
        _ => {}
    }
    if !is_new && mode != OutsideAccess::Off {
        match &shown.open {
            Some(ShownOpen {
                over,
                asked: Some(asked),
                ends_at: Some(end),
            }) => say(format_args!(
                "The router has TCP port {} open over {over} (asked with {asked}). It closes at {} UTC unless the server renews it.",
                settings.https.port,
                clock::show(*end)
            )),
            Some(ShownOpen { over, .. }) => say(format_args!(
                "The server's name leads outside over {over}. Whether your router lets TCP port {} in, the server can't see.",
                settings.https.port
            )),
            None => say(format_args!("Nobody gets in from outside.")),
        }
        if let Some(open) = &shown.open {
            if let Some(address) = &shown.address {
                say(format_args!("From outside: {address}"));
            }
            if let Some(address) = &shown.second_address {
                say(format_args!(
                    "At home, if that doesn't open there: {address}"
                ));
            } else if open.over == Over::Ipv4
                && let Some(name) = &settings.https.name
            {
                let second = second_name(name);
                say(format_args!(
                    "Some routers don't let devices at home use that address. {second} would lead them here, but your own certificate isn't for that name. Get one for both, or for every name beside it."
                ));
            }
            if open.asked.is_none()
                && open.over == Over::Ipv4
                && shown.sharing == Some(Sharing::Shared)
            {
                say(format_args!(
                    "Your provider or a second router has your home's IPv4 address. This works only if the port is open on every router on the way, and never if your provider shares the address with other homes."
                ));
            }
            if open.over == Over::Ipv6 {
                say(format_args!(
                    "Some networks have no IPv6 yet. From those nobody gets in this way."
                ));
            }
        }
        if let Some(problem) = &shown.problem {
            say(format_args!("{}", problem.message));
        }
    }
    // When it is off, the router was only asked to close something.
    if !shown.answers.is_empty() && !is_new && mode == OutsideAccess::On {
        say(format_args!(
            "What the router refused when it was last asked:"
        ));
        for Answer { over, asked, said } in &shown.answers {
            let said = said.as_deref().unwrap_or("no answer");
            say(format_args!("  {asked} over {over}: {said}"));
        }
    }
    let next = if mode == OutsideAccess::ByHand && !(runs && is_new) {
        "By hand the server asks the router for nothing, so that ends by itself."
    } else if runs && !is_new {
        "The server goes on trying to close that."
    } else if mode == OutsideAccess::On {
        "At its next start the server goes on using that, or closes it."
    } else if runs {
        "A restart of the server closes that."
    } else {
        "The server closes that at its next start."
    };
    for opening in &held {
        say(format_args!(
            "The router may still let TCP port {} in to {}: {}. {next}",
            opening.port,
            opening.line.address,
            can_stay_open(opening)
        ));
    }
    if let Some(end) = unknown_until {
        say(format_args!(
            "The server couldn't read all that it noted about your router. Until {} UTC the router may still let people in by an opening that the server doesn't know. The list of open ports in the router's settings, often under UPnP, shows it. You can remove it there.",
            clock::show(end)
        ));
    }
    if !is_new && mode != OutsideAccess::Off && !has_token && !shown.records.is_empty() {
        say(format_args!("The DNS records you need:"));
        for ShownRecord {
            name,
            kind,
            content,
        } in &shown.records
        {
            say(format_args!("  {name} {kind} {content}"));
        }
    }
    if let Some(at) = shown.looked_at {
        say(format_args!(
            "The server last looked at {} UTC.",
            clock::show(at)
        ));
    }
    text
}

/// Where to open the server from outside, such as `https://tv.example.com:8421`. None: the mode is `off`. It says
/// nothing about whether anyone gets in there now.
pub fn address(settings: &settings::Https) -> Option<String> {
    let name = settings.name.as_deref()?;
    let is_on = settings.outside_access != OutsideAccess::Off;
    is_on.then(|| https::address(name, settings.port))
}

/// The server's own names: `https.name`, and unless the mode is `off` the second one, also while no DNS record
/// leads there.
pub fn names(settings: &settings::Https) -> Vec<String> {
    let Some(name) = &settings.name else {
        return Vec::new();
    };
    let second = (settings.outside_access != OutsideAccess::Off).then(|| second_name(name));
    [name.clone()].into_iter().chain(second).collect()
}

/// `tv-home.example.com` for `tv.example.com`: beside it, so that the same certificate is for both.
pub fn second_name(name: &str) -> String {
    name.replacen('.', "-home.", 1)
}

/// `rustfin outside-access on`, `off` and `by-hand`. Also while the server runs.
#[tokio::main(flavor = "current_thread")]
pub async fn change_mode(settings: Settings, mode: OutsideAccess) -> Result<()> {
    let https = &settings.https;
    let running = Running::new(&settings);
    ensure!(
        !running.is_from_variable(SETTING)?,
        "a variable sets {SETTING}, and it wins over what this command would save. Change it there, or take the variable away"
    );
    let address = https.name.as_deref();
    let address = address.map(|name| https::address(name, https.port));
    ensure!(
        address.is_some() || mode == OutsideAccess::Off,
        "the server has no name yet. Set up HTTPS first: rustfin https"
    );
    let db = db::open_existing(&settings.folders.config).await?;
    running
        .change_by_command(&db, SETTING, &json!(mode))
        .await?;
    db.close().await;

    let (address, port) = (address.unwrap_or_default(), https.port);
    match mode {
        OutsideAccess::On => println!(
            "Saved. Restart the server: it then asks your router to let TCP port {port} in. Once that works, anyone on the internet can reach the sign-in page at {address}, so everyone with an account needs a good password."
        ),
        OutsideAccess::Off => println!(
            "Saved. Restart the server: as it stops, it closes the port that it opened on your router. Until then that port stays open. If you opened one on the router yourself, close it there."
        ),
        OutsideAccess::ByHand => {
            println!("Saved. On your router, let these in:");
            let home = https::home_address(https);
            let to = home.map_or("this machine's address at home".to_owned(), |home| {
                home.to_string()
            });
            println!("  over IPv4: TCP port {port}, to {to}, port {port}");
            if let Some(address) = own_ipv6() {
                println!("  over IPv6: TCP port {port}, to {address}");
            }
            println!(
                "Then restart the server. It asks the router for nothing. Once that works, anyone on the internet can reach the sign-in page at {address}, so everyone with an account needs a good password."
            );
            if home.is_none() {
                println!("{}", https::Problem::HomeAddressUnknown.message());
            }
        }
    }
    Ok(())
}

/// This machine's public IPv6 address that stays, if the server can know it.
fn own_ipv6() -> Option<IpAddr> {
    let home = https::knows_own_addresses().then(Home::read)?;
    Some(home.ok()?.ipv6?.address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    use crate::{
        settings::Http,
        testing::{self, TestServer},
    };

    #[test]
    fn the_names_and_the_address_follow_the_mode() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        let mut of = |name: Option<&str>, port, mode| {
            settings.https.name = name.map(Into::into);
            settings.https.port = port;
            settings.https.outside_access = mode;
            (names(&settings.https), address(&settings.https))
        };
        let name = "tv.example.com";
        assert_eq!(of(None, 8421, OutsideAccess::Off), (vec![], None));
        let off = of(Some(name), 8421, OutsideAccess::Off);
        assert_eq!(off, (vec![name.to_owned()], None));
        for mode in [OutsideAccess::On, OutsideAccess::ByHand] {
            for (port, address) in [
                (8421, "https://tv.example.com:8421"),
                (443, "https://tv.example.com"),
            ] {
                let (names, shown) = of(Some(name), port, mode);
                assert_eq!(names, [name, "tv-home.example.com"]);
                assert_eq!(shown.as_deref(), Some(address));
            }
        }
    }

    fn held(address: &str, port: u16, way: &Value, ends_at: i64, used: bool) -> Value {
        let router = if address.contains(':') {
            "fe80::1"
        } else {
            "192.168.77.1"
        };
        json!({
            "opening": {
                "line": {"address": address, "router": router, "interface": 2},
                "port": port,
                "way": way,
                "ends_at": ends_at,
            },
            "counts_until": used.then_some(ends_at),
        })
    }

    fn named(mode: OutsideAccess) -> settings::Https {
        settings::Https {
            name: Some("tv.example.com".to_owned()),
            home_address: Some(Ipv4Addr::new(192, 168, 77, 2)),
            outside_access: mode,
            ..Default::default()
        }
    }

    #[test]
    fn after_a_start_the_name_leads_where_it_did_unless_it_is_off() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        let file = folder.path().join(FILE);
        let leads = json!({"ipv4": "203.0.113.5"});
        let end = clock::now() + HOUR;
        let open = held("192.168.77.2", 8421, &json!("upnp"), end, true);
        let text = json!({"mode": "on", "problem": "no_router", "leads": leads, "held": [open]});
        for (mode, leads, is_used, has_problem) in [
            (
                OutsideAccess::On,
                Leads::Ipv4([203, 0, 113, 5].into()),
                true,
                true,
            ),
            (
                OutsideAccess::ByHand,
                Leads::Ipv4([203, 0, 113, 5].into()),
                false,
                false,
            ),
            (OutsideAccess::Off, Leads::Home, false, false),
        ] {
            fs::write(&file, text.to_string()).unwrap();
            settings.https = named(mode);
            let outside = Outside::new(&settings);
            assert_eq!(outside.leads(), leads);
            assert_eq!(outside.state().in_use().is_some(), is_used);
            assert_eq!(outside.warning().is_some(), has_problem);
            // Also when it is off: the router has the port open.
            assert!(outside.has_work());
        }
    }

    #[tokio::test]
    async fn what_the_file_lost_can_be_open_for_an_hour() {
        let server = TestServer::with_https(&named(OutsideAccess::Off)).await;
        let admin = server.admin().await;
        let mut settings = testing::settings(server.config(), &Http::default());
        settings.https = named(OutsideAccess::Off);
        let file = server.config().join(FILE);
        let end = clock::now() + HOUR;
        // From a newer version. What this one can read still has to be closed.
        let unknown = json!({"opening": {"way": "new"}});
        let known = held("203.0.113.5", 8421, &json!("upnp"), end, true);
        let newer = json!({"mode": "on", "sharing": "new", "held": [unknown, known]}).to_string();
        for (text, held) in [("", 0), ("{\"held\": 5}", 0), (&newer, 1)] {
            fs::write(&file, text).unwrap();
            // The server starts all the same.
            let outside = Outside::new(&settings);
            assert!(outside.has_work());
            let state = outside.state().clone();
            assert_eq!(state.held.len(), held);
            let until = state.unknown_until.unwrap();
            assert!((end..end + HOUR).contains(&until));

            *server.app.outside.state() = state;
            // The router isn't there, so nothing is sent.
            look_after(server.app.clone()).await.unwrap();
            // A restart changes nothing.
            let (state, error) = State::read(server.config(), 0);
            assert!(error.is_none());
            assert_eq!(state.unknown_until, Some(until));
            let said = status(&settings, state, true, true);
            let until = format!("Until {} UTC the router may", clock::show(until));
            assert!(said.contains(&until), "{said}");
        }

        server.app.outside.state().held.clear();
        let may_be_open = async || {
            let what = "GET /v1/outside-access";
            server.ask(&admin, what, Value::Null).await.body["may_be_open"].clone()
        };
        assert_eq!(may_be_open().await, true);
        assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        server.app.clock.move_on(Duration::from_secs(60 * 60));
        assert_eq!(may_be_open().await, false);
        look_after(server.app.clone()).await.unwrap();
        assert!(!server.app.outside.has_work());
    }

    #[test]
    fn a_start_without_work_still_leaves_the_mode() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        settings.https = named(OutsideAccess::Off);
        Outside::new(&settings).note_mode();
        assert!(!folder.path().join(FILE).exists());
        // As a stop leaves it.
        let text = json!({"mode": "on", "leads": {"ipv4": "203.0.113.5"}, "looked_at": 5});
        fs::write(folder.path().join(FILE), text.to_string()).unwrap();
        let outside = Outside::new(&settings);
        assert!(!outside.has_work());
        outside.note_mode();
        let (state, _) = State::read(folder.path(), 0);
        let said = status(&settings, state, true, true);
        assert!(!said.contains("Restart"), "{said}");
    }

    #[tokio::test]
    async fn closing_needs_no_file() {
        let server = TestServer::with_https(&named(OutsideAccess::On)).await;
        let end = clock::now() + HOUR;
        // No machine has this address, so nothing is sent.
        let open = held("203.0.113.5", 8421, &json!("upnp"), end, true);
        let leads = json!({"ipv4": "203.0.113.5"});
        *server.app.outside.state() =
            serde_json::from_value(json!({"held": [open], "leads": leads})).unwrap();
        // In the way of the file.
        fs::create_dir(server.config().join(FILE)).unwrap();
        // It has no certificate.
        assert!(look_after(server.app.clone()).await.is_err());
        let state = server.app.outside.state();
        assert!(state.in_use().is_none());
        assert_eq!(state.leads, Leads::Home);
        assert!(state.held[0].is_told, "it didn't try to close it");
    }

    #[test]
    fn what_is_beside_the_one_in_use_is_left_alone() {
        let end = clock::now() + HOUR;
        let pcp = json!({"pcp": [1, 2, 3]});
        let list = [
            held("192.168.77.2", 8421, &json!("upnp"), end, false),
            held("192.168.77.2", 8421, &pcp, end, true),
            held("192.168.77.2", 8000, &pcp, end, false),
            held("192.168.77.9", 8421, &pcp, end, false),
            held("2001:db8::2", 8421, &pcp, end, false),
        ];
        let mut state: State = serde_json::from_value(json!({"held": list})).unwrap();
        let unused = |state: &State| {
            let unused = state.unused().into_iter();
            let place = |opening: Opening| (opening.line.address.to_string(), opening.port.get());
            unused.map(place).collect::<Vec<_>>()
        };
        let others = [
            ("192.168.77.2".to_owned(), 8000),
            ("192.168.77.9".to_owned(), 8421),
            ("2001:db8::2".to_owned(), 8421),
        ];
        assert_eq!(unused(&state), others);
        state.use_nothing();
        assert_eq!(unused(&state).len(), 5);

        // One of each kind on a line, and none that is over.
        let first = state.held[0].opening.clone();
        state.put(&first, 5);
        assert_eq!(state.held.len(), 5);
        let second = state.held[1].opening.clone();
        state.put(&second, end);
        assert_eq!(state.held.len(), 4);
    }

    #[test]
    fn one_that_ends_sooner_is_not_shown_for_longer() {
        let end = clock::now() + HOUR;
        let open = held("2001:db8::2", 8421, &json!({"pcp": [1, 2, 3]}), end, true);
        let mut state: State = serde_json::from_value(json!({"held": [open]})).unwrap();
        let mut opening = state.held[0].opening.clone();
        // As when it is asked for again: until the answer comes, only the yes before that counts.
        opening.ends_at = end + 5;
        state.put(&opening, 0);
        assert_eq!(state.held[0].counts_until, Some(end));
        opening.ends_at = end - 5;
        state.put(&opening, 0);
        assert_eq!(state.held[0].counts_until, Some(end - 5));
    }

    #[test]
    fn what_is_over_is_not_in_use() {
        let open = held("192.168.77.2", 8421, &json!("upnp"), 100, true);
        // The router's last yes is over, and what it was asked for after that may be open.
        let mut unclear = open.clone();
        unclear["counts_until"] = json!(50);
        for (held, now, is_held, is_used) in [
            (&open, 99, true, true),
            (&open, 100, false, false),
            (&unclear, 50, true, false),
        ] {
            let mut state: State = serde_json::from_value(json!({"held": [held]})).unwrap();
            state.forget_over(now);
            let found = (!state.held.is_empty(), state.in_use().is_some());
            assert_eq!(found, (is_held, is_used), "{now}");
        }
    }

    #[test]
    fn the_server_listens_where_the_router_leads() {
        let folder = tempfile::tempdir().unwrap();
        let ipv4 = "192.168.77.2".parse().unwrap();
        let ipv6 = "2001:db8::2".parse().unwrap();
        for (address, over_ipv4, over_ipv6) in [
            ("::", true, true),
            ("0.0.0.0", true, false),
            ("192.168.77.2", true, false),
            ("192.168.77.9", false, false),
            ("2001:db8::2", false, true),
            ("::1", false, false),
        ] {
            let http = Http {
                address: address.parse().unwrap(),
                ..Http::default()
            };
            let outside = Outside::new(&testing::settings(folder.path(), &http));
            let listens = (outside.listens_on(ipv4), outside.listens_on(ipv6));
            assert_eq!(listens, (over_ipv4, over_ipv6), "{address}");
        }
    }

    #[tokio::test]
    async fn admins_and_their_scripts_see_how_it_is() {
        let server = TestServer::with_https(&named(OutsideAccess::On)).await;
        let admin = server.admin().await;
        let (key, _) = server.add_key(&admin).await;
        let end = clock::now() + HOUR;
        let list = [
            held("192.168.77.2", 8421, &json!("upnp"), end, true),
            held("2001:db8::2", 8421, &json!({"pcp": [1, 2, 3]}), end, false),
        ];
        let leads = json!({"ipv4": "203.0.113.5"});
        *server.app.outside.state() =
            serde_json::from_value(json!({"held": list, "leads": leads, "sharing": "own"}))
                .unwrap();
        let record = |name, content| json!({"name": name, "kind": "A", "content": content});
        let expected = json!({
            "mode": "on",
            "address": "https://tv.example.com:8421",
            "second_address": "https://tv-home.example.com:8421",
            "open": {"over": "ipv4", "asked": "upnp", "ends_at": end},
            "sharing": "own",
            "problem": null,
            "answers": [],
            "may_be_open": true,
            "records": [
                record("tv.example.com", "203.0.113.5"),
                record("tv-home.example.com", "192.168.77.2"),
            ],
            "looked_at": null,
        });
        let answer = server
            .ask(&key, "GET /v1/outside-access", Value::Null)
            .await;
        assert_eq!(answer.body, expected);
        server.app.clock.move_on(Duration::from_secs(60 * 60));
        let answer = server
            .ask(&key, "GET /v1/outside-access", Value::Null)
            .await;
        assert_eq!(answer.body["open"], Value::Null);

        server.app.outside.state().problem = Some(Problem::SharedAddress);
        let shared = json!({"kind": "outside_access_not_working", "problem": "shared_address"});
        assert_eq!(server.other_warnings(&admin).await, [shared]);
        // These are part of getting started, or HTTPS warns about them.
        for problem in [
            Problem::SetupNotFinished,
            Problem::HttpsNotWorking,
            Problem::DnsNotRight,
        ] {
            server.app.outside.state().problem = Some(problem);
            assert_eq!(server.other_warnings(&admin).await, [""; 0]);
        }
    }

    #[test]
    fn the_status_never_says_more_than_the_server_knows() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        let end = clock::now() + HOUR;
        let open = held("192.168.77.2", 8421, &json!("upnp"), end, true);
        let open = json!({"mode": "on", "held": [open], "leads": {"ipv4": "203.0.113.5"}});
        let mut said = |mode, state: &Value, runs, has_token| {
            settings.https = named(mode);
            let state = serde_json::from_value(state.clone()).unwrap();
            status(&settings, state, runs, has_token)
        };
        // The owner's own certificate.
        let path = folder.path().join("own.pem");
        for (made_for, is_shown) in [("tv.example.com", false), ("*.example.com", true)] {
            fs::write(&path, https::tests::made(made_for, 30).0).unwrap();
            let mut settings = testing::settings(folder.path(), &Http::default());
            settings.https = settings::Https {
                certificate: Some(path.clone()),
                ..named(OutsideAccess::On)
            };
            let state = serde_json::from_value(open.clone()).unwrap();
            let said = status(&settings, state, true, false);
            assert_eq!(said.contains("https://tv-home."), is_shown, "{said}");
            assert_eq!(said.contains("isn't for that name"), !is_shown, "{said}");
        }
        let end = clock::show(end);
        let is_open = format!(
            "The router has TCP port 8421 open over IPv4 (asked with UPnP). It closes at {end} UTC"
        );
        let may_be_open = format!(
            "may still let TCP port 8421 in to 192.168.77.2: it can stay open until {end} UTC"
        );
        let on = said(OutsideAccess::On, &open, true, true);
        assert!(on.contains(&is_open) && !on.contains(&may_be_open), "{on}");
        assert!(!on.contains("DNS records"), "{on}");
        let without_token = said(OutsideAccess::On, &open, true, false);
        assert!(
            without_token.contains("  tv-home.example.com A 192.168.77.2\n"),
            "{without_token}"
        );
        // Not restarted yet.
        for mode in [OutsideAccess::Off, OutsideAccess::ByHand] {
            let changed = said(mode, &open, true, true);
            assert!(
                changed.contains("Restart it") && changed.contains(&may_be_open),
                "{changed}"
            );
            assert!(!changed.contains(&is_open), "{changed}");
            assert!(
                changed.contains("A restart of the server closes that."),
                "{changed}"
            );
        }
        let stopped = said(OutsideAccess::Off, &open, false, true);
        assert!(
            stopped.contains("closes that at its next start"),
            "{stopped}"
        );
        let left = json!({"mode": "by_hand", "held": open["held"]});
        for (state, runs) in [(&left, true), (&left, false), (&open, false)] {
            let by_hand = said(OutsideAccess::ByHand, state, runs, true);
            assert!(by_hand.contains(&may_be_open), "{by_hand}");
            assert!(by_hand.contains("so that ends by itself"), "{by_hand}");
        }
        let stopped = said(OutsideAccess::On, &json!({"mode": "on"}), false, true);
        assert!(
            stopped.contains("isn't running") && stopped.contains("Nobody gets in"),
            "{stopped}"
        );
        // The owner opened it on two routers, or the provider shares the address: the server can't tell.
        let shared =
            json!({"mode": "by_hand", "leads": {"ipv4": "203.0.113.5"}, "sharing": "shared"});
        let shared = said(OutsideAccess::ByHand, &shared, true, true);
        assert!(shared.contains("on every router on the way"), "{shared}");
        let off = said(OutsideAccess::Off, &json!({}), true, true);
        assert_eq!(off, "Outside access is off.\n");
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_router_holds_up_a_stop_only_so_long() {
        // Takes questions and never answers. When another run of this test has the port, that one is as silent.
        let router = "127.77.0.1";
        let _silent = std::net::UdpSocket::bind((router, 5351));
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        settings.https = named(OutsideAccess::On);
        let end = clock::now() + HOUR;
        let mut open = held("127.0.0.1", 8421, &json!({"pcp": [1, 2, 3]}), end, true);
        open["opening"]["line"]["router"] = json!(router);
        fs::write(
            folder.path().join(FILE),
            json!({"held": [open]}).to_string(),
        )
        .unwrap();
        let outside = Outside::new(&settings);
        outside.stop();
        let started = tokio::time::Instant::now();
        let at_most = Duration::from_millis(500);
        outside.close_at_stop(Clock::default(), at_most).await;
        assert!(started.elapsed() < at_most * 2);
        // The next start goes on with it.
        assert!(State::read(folder.path(), 0).0.in_use().is_some());
    }
}
