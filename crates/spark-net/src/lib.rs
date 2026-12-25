//! Named messages between a host and its clients (ADR 0008), on a swappable transport (ADR 0009).
//!
//! One game hosts ([`Net::host`]), others join ([`Net::join`]). Every message has a name and JSON data and travels on a
//! [`Channel`]. Nothing runs in the background: the game calls [`Net::poll`] once per frame, which reads the network,
//! resends what was lost and returns what happened, so handlers run on the game thread in arrival order.
//!
//! Layers: [`transport`] moves packets ([`udp::Udp`] by default, [`web`] for browsers, [`transport::Loopback`] in tests); this module is the
//! session: handshake (game name, protocol, password), player numbers that survive a reconnect, the host's tick clock,
//! limits, and the messages.
#![forbid(unsafe_code)]

pub mod invite;
mod keys;
mod lab;
#[cfg(not(target_arch = "wasm32"))]
pub mod meet;
#[cfg(not(target_arch = "wasm32"))]
pub mod secure;
pub mod transport;
#[cfg(not(target_arch = "wasm32"))]
pub mod udp;
#[cfg(not(target_arch = "wasm32"))]
pub mod upnp;
pub mod voice;
pub mod web;

pub use invite::Invite;
pub use lab::NetLab;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use web_time::Instant;

use serde_json::{Value, json};

use transport::NetError;
pub use transport::{Channel, LinkConditioner, LinkStats, PeerId, Transport, TransportEvent};

/// Version of the session protocol; both sides must have the same.
pub const PROTOCOL: u32 = 5;
const MAGIC: &str = "SPKNET";
/// Largest data of one message, in bytes of its JSON.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// Longest message name.
pub const MAX_NAME: usize = 64;
/// A peer that sends more messages than this between two polls is disconnected (`"flood"`).
pub const MAX_QUEUED: usize = 2048;
/// ... or more bytes than this.
pub const MAX_QUEUED_BYTES: usize = 1 << 20;
/// Time a new connection has for its `hello`, and a join for the answer.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// A peer whose link timed out may come back this long with the same number.
pub const RECONNECT: Duration = Duration::from_secs(10);
/// A failed attempt to create a new transport should neither spin nor end the session.
const REDIAL_DELAY: Duration = Duration::from_millis(250);
/// Connections of one address that have not said hello yet. More would let one computer take every place.
const MAX_PENDING_FROM_ONE: usize = 16;
/// Reliable messages kept for a peer whose link is lost, until it is back (more: it leaves with `"too slow"`).
const MAX_BACKLOG_BYTES: usize = 1 << 20;
/// Limit catch-up work per peer and poll, leaving room for new traffic.
const BACKLOG_BURST: usize = 64;
/// How long the end of a session waits for the router to take its port back. If it is slower, the port closes by itself.
#[cfg(not(target_arch = "wasm32"))]
const ROUTER_GOODBYE: Duration = Duration::from_millis(400);
/// How often the host tells its clients its tick.
const CLOCK_EVERY: Duration = Duration::from_millis(250);
/// Most players a host accepts.
pub const MAX_PLAYERS: u32 = 1000;
/// How long clients of a session that migrates try to get back to a silent host before they turn to its successor.
const GIVE_UP: Duration = Duration::from_secs(3);
/// ... when a meeting server has to introduce them again.
const GIVE_UP_MEETING: Duration = Duration::from_secs(5);
/// ... and how long they wait for one successor. Longer than a link takes to time out: a successor that missed the goodbye
/// of the host notices only then.
const HEIR_WAIT: Duration = Duration::from_secs(15);
/// Successors the host keeps ready.
const HEIRS: usize = 4;
/// Player number of the host.
pub const HOST: u32 = 1;

/// What a host says when the session ends with it.
const ENDED: &str = "ended";
/// First byte of a [`Net::send_raw`] packet (JSON packets start with `{`).
const RAW: u8 = 0xB5;

/// What happened since the last [`Net::poll`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A client joined (host) / the host welcomed this client (client: player [`HOST`]).
    Join(u32),
    /// A player left; the reason is `"closed"` (it closed the game), `"kicked"`, `"flood"`, `"timeout"` (gone longer
    /// than [`RECONNECT`]), `"too slow"`, or why joining failed.
    Leave(u32, String),
    /// The host is gone and the session went on: the player that had this number is player [`HOST`] now. On the new host
    /// itself this is its own old number.
    Migrate(u32),
    /// Binary data of the engine (replication states), sent with [`Net::send_raw`]; never seen by game handlers.
    Raw {
        from: u32,
        bytes: Vec<u8>,
        channel: Channel,
    },
    Message {
        from: u32,
        name: String,
        data: Value,
        channel: Channel,
    },
}

/// Settings of [`Net::host`].
// No `Debug`: it holds the password and the secret.
#[derive(Clone)]
pub struct HostConfig {
    /// 0 = any free port (see [`Net::port`]).
    pub port: u16,
    pub max_players: u32,
    /// Listen on every address (other machines can join); otherwise 127.0.0.1 only.
    pub public: bool,
    /// Name of the game: a client of another game is refused.
    pub game: String,
    pub password: Option<String>,
    /// Secret of the host's key as 64 hexadecimal digits ([`new_secret`]), so clients know the host again after a
    /// restart. `None`: a new key every time.
    pub secret: Option<String>,
    /// When the host is gone, a client goes on with the session ([`Event::Migrate`]).
    pub migrate: bool,
    /// Players in a browser can join too ([`web`]): the host also listens on the TCP port of the same number.
    pub web: bool,
    /// A meeting server (`spark relay`) that brings in players the address alone does not: `host:port`, or
    /// `password@host:port`. With `public` only.
    pub server: Option<String>,
    /// Asks the router to let the port through. With `public` only.
    pub open_port: bool,
}

/// How far a host can be reached ([`Net::reach`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    /// The router lets the port through: the public address, or why not. `None`: not asked, or no answer yet.
    pub router: Option<Result<String, String>>,
    /// The meeting server knows this host: the code guests can type, or why not.
    pub server: Option<Result<String, String>>,
    /// An answer is still missing.
    pub asking: bool,
}

/// To whom [`Net::send`] sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Host: every client. Client: the host.
    All,
    Peer(u32),
}

/// How a client reaches its host again, and what it needs to become a host itself.
pub trait Links: Send {
    /// A new transport to the host, and the host's id on it.
    fn dial(&mut self) -> Result<(Box<dyn Transport>, PeerId), String>;
    /// From now on [`Links::dial`] goes to this address.
    fn aim(&mut self, addr: &str, key: Option<&str>) -> Result<(), String>;
    /// A transport that accepts up to `players` players, with `web` also those in browsers, and its port.
    fn listen(&mut self, players: u32, web: bool) -> Result<(Box<dyn Transport>, u16), String>;
}

/// A client the session can go on with when the host is gone.
#[derive(Clone, Debug, PartialEq)]
struct Heir {
    id: u32,
    addr: String,
    key: Option<String>,
}

impl Heir {
    fn read(v: &Value) -> Option<Self> {
        Some(Self {
            id: u32::try_from(v.get(0)?.as_u64()?).ok()?,
            addr: v.get(1)?.as_str()?.to_string(),
            key: v.get(2).and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// What only the heirs know.
struct Will {
    /// Every player with its pass.
    players: Vec<(u32, u64)>,
    /// The next free player number.
    free: u32,
    max_players: u32,
}

/// What a client keeps for the day the host is gone.
#[derive(Default)]
struct Succession {
    /// Who hosts next, best first.
    heirs: Vec<Heir>,
    /// What this client shows to the next host.
    pass: Option<u64>,
    will: Option<Will>,
    /// Players in browsers can join, here and with the next host.
    web: bool,
    /// Waits for the others in case this client hosts next.
    door: Option<(Box<dyn Transport>, u16)>,
    /// The former number of the player this client is trying to reach as the new host.
    trying: Option<u32>,
}

/// Reliable messages accepted by the session but not yet by its transport.
#[derive(Default)]
struct Backlog {
    queue: VecDeque<Vec<u8>>,
    bytes: usize,
    blocked_since: Option<Instant>,
}

impl Backlog {
    fn enqueue(&mut self, body: &[u8]) -> Result<(), NetError> {
        if self.queue.len() >= MAX_QUEUED || body.len() > MAX_BACKLOG_BYTES - self.bytes {
            return Err(NetError::TooSlow { messages: self.queue.len(), bytes: self.bytes });
        }
        self.bytes += body.len();
        self.queue.push_back(body.to_vec());
        Ok(())
    }

    fn send(&mut self, transport: &mut dyn Transport, link: Option<PeerId>, channel: Channel, body: &[u8]) -> Result<(), NetError> {
        if let Some(peer) = link
            && (channel != Channel::Reliable || self.queue.is_empty())
        {
            match transport.send(peer, channel, body) {
                // The link may already be gone, just before poll reports the disconnect.
                Err(NetError::UnknownPeer(_) | NetError::Closed | NetError::Io(_)) => {}
                result => return result,
            }
        }
        // A new reliable message must not overtake the unsent tail of a reconnect.
        if channel == Channel::Reliable {
            self.enqueue(body)?;
        }
        Ok(())
    }

    /// Keep a refused packet at the head for the next poll. A permanently stalled
    /// transport ends the session explicitly rather than silently losing its tail.
    fn flush(&mut self, transport: &mut dyn Transport, peer: PeerId) -> Result<(), String> {
        for _ in 0..BACKLOG_BURST {
            let Some(body) = self.queue.front() else { break };
            if let Err(error) = transport.send(peer, Channel::Reliable, body) {
                if matches!(error, NetError::TooBig { .. }) {
                    return Err(error.to_string());
                }
                let now = transport.now();
                if now.duration_since(*self.blocked_since.get_or_insert(now)) >= RECONNECT {
                    return Err("too slow".into());
                }
                break;
            }
            self.blocked_since = None;
            self.bytes -= body.len();
            self.queue.pop_front();
        }
        Ok(())
    }
}

/// One player as the host sees it.
struct Player {
    /// The transport connection now; `None` while lost.
    link: Option<PeerId>,
    /// Negotiated once when the slot is created; a resumed link keeps the slot's protocol.
    owner_epochs: bool,
    token: u64,
    lost_since: Option<Instant>,
    /// Reliable messages sent while the link was lost.
    backlog: Backlog,
    /// Its token with the next host, when this one is gone.
    pass: u64,
    /// Where it would host.
    seat: Option<Heir>,
}

enum Side {
    Host {
        game: String,
        password: Option<String>,
        max_players: u32,
        /// Connections that have not said hello yet.
        pending: BTreeMap<PeerId, Instant>,
        players: BTreeMap<u32, Player>,
        /// The player of each connection.
        links: HashMap<PeerId, u32>,
        next_player: u32,
        last_clock: Option<Instant>,
        /// The session goes on without the host.
        migrate: bool,
        /// Players in browsers can join.
        web: bool,
        /// The players changed since the heirs were last told.
        news: bool,
    },
    Client {
        server: PeerId,
        hello: Value,
        state: ClientState,
        started: Instant,
        token: Option<u64>,
        dial: Option<Box<dyn Links>>,
        lost_since: Option<Instant>,
        backlog: Backlog,
        clock: Option<ClientClock>,
        next: Succession,
    },
}

/// Clock samples estimate host time at receipt. Varying delivery delay and RTT can
/// move that estimate either way; the time presented to interpolation must not rewind.
struct ClientClock {
    /// Last raw host tick, independent of both latency and extrapolation.
    sample: u64,
    at: Instant,
    rate: f64,
    start: f64,
    correction: f64,
}

impl ClientClock {
    fn observe(clock: &mut Option<Self>, v: &Value, now: Instant, rtt: Duration) {
        let (Some(sample), Some(rate)) = (v.get("tick").and_then(Value::as_u64), v.get("rate").and_then(Value::as_f64)) else {
            return;
        };
        if rate < 0.0 {
            return;
        }
        let target = sample as f64 + rtt.as_secs_f64() * 0.5 * rate;
        // Samples are sequenced. Only a decrease of the host's raw tick (not
        // a slow packet) starts a new timeline, e.g. after a scene reset.
        let start = match clock {
            Some(old) if sample >= old.sample => old.tick(now),
            _ => target,
        };
        *clock = Some(Self { sample, at: now, rate, start, correction: target - start });
    }

    fn tick(&self, now: Instant) -> f64 {
        // Pay off the phase error over one update interval. For a larger delay,
        // hold until the new estimate catches up, then continue at the host rate.
        let elapsed = now.duration_since(self.at).as_secs_f64();
        let phase = (elapsed / CLOCK_EVERY.as_secs_f64()).min(1.0);
        self.start + (elapsed * self.rate + phase * self.correction).max(0.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClientState {
    /// Waiting for the transport to connect, then for the welcome.
    Joining {
        said_hello: bool,
    },
    Joined,
    /// Do not consume any more events from the previous transport.
    Redial(Instant),
    /// The link was lost; waiting for the new one, then for the welcome.
    Resuming {
        said_hello: bool,
    },
}

/// A host or a client. Dropping it closes every connection.
pub struct Net {
    transport: Box<dyn Transport>,
    side: Side,
    id: u32,
    port: u16,
    closed: bool,
    /// Messages and bytes of each connection in the current poll.
    counted: BTreeMap<PeerId, (usize, usize)>,
    /// Players that left by this side's own call (kick), reported by the next poll.
    left: Vec<(u32, String)>,
    /// Players whose leaving the last poll reported.
    gone: Vec<u32>,
    /// Connections that were refused: closed a second later, when the refusal had time to arrive.
    refused: Vec<(PeerId, Instant)>,
    /// The host's tick (set by the game every fixed step) and its rate.
    tick: u64,
    tick_rate: f64,
    /// Added to the tick of the game: a client that became the host goes on with the tick of the session.
    tick_ahead: i64,
    /// The tick to go on with, until the game says its own.
    tick_from: Option<u64>,
    /// What an invite says besides the key: password and meeting server.
    invite: Option<Invite>,
    /// The port of the router, given back at the end.
    #[cfg(not(target_arch = "wasm32"))]
    router: Option<upnp::OpenPort>,
}

/// Validates a message name: 1 to 64 characters, letters, digits, `_`, `-`, `.`, `:`.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok =
        !name.is_empty() && name.len() <= MAX_NAME && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'));
    if ok { Ok(()) } else { Err(format!("message name '{name}': 1 to {MAX_NAME} letters, digits, '_', '-', '.' or ':'")) }
}

fn encode(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

/// Connections a transport takes for this many players. More than the game: a full game can still answer "full", players
/// coming back after a lost link need their slot, and somebody who only connects must not fill it.
#[cfg(not(target_arch = "wasm32"))]
fn room_for(players: u32) -> usize {
    players as usize * 2 + 4 + 2 * MAX_PENDING_FROM_ONE
}

/// A new [`HostConfig::secret`].
pub fn new_secret() -> String {
    keys::HostKey(keys::random()).to_string()
}

/// A token a player shows to come back after a lost link. Nobody else can guess it.
fn token() -> u64 {
    u64::from_le_bytes(keys::random()) | 1
}

impl Net {
    /// A page cannot listen: nobody can reach it.
    #[cfg(target_arch = "wasm32")]
    pub fn host(_: HostConfig) -> Result<Self, String> {
        Err("a game in a browser cannot be the host; host on a computer with web = true and join it from here".into())
    }

    /// Starts joining the host at `addr` over a WebSocket: `"192.168.1.5:7777"` of a host with [`HostConfig::web`], or the
    /// `"wss://..."` URL of a proxy in front of it. The certificate of the proxy says who the host is, not the `key`.
    #[cfg(target_arch = "wasm32")]
    pub fn join(addr: &str, game: &str, password: Option<&str>, key: Option<&str>) -> Result<Self, String> {
        if key.is_some() && !web::url_of(addr).starts_with("wss://") {
            log::warn!("net.join: a browser cannot check the key of a host; a wss:// address is safe");
        }
        let client = web::WebClient::connect(addr).map_err(|e| e.to_string())?;
        let links = web::Links { addr: addr.to_string() };
        Ok(Self::join_on(Box::new(client), 1, game, password, 0, Some(Box::new(links))))
    }

    /// Starts hosting on UDP. The host is player [`HOST`]; clients get 2, 3, ...
    #[cfg(not(target_arch = "wasm32"))]
    pub fn host(cfg: HostConfig) -> Result<Self, String> {
        if cfg.max_players == 0 || cfg.max_players > MAX_PLAYERS {
            return Err(format!("max_players must be 1 to {MAX_PLAYERS}, got {}", cfg.max_players));
        }
        let ip = if cfg.public { "0.0.0.0" } else { "127.0.0.1" };
        let secret = match &cfg.secret {
            Some(text) => Some(secure::hex(text).ok_or("the secret of a host is 64 hexadecimal digits (net.new_secret() makes one)")?),
            None => None,
        };
        let room = room_for(cfg.max_players);
        let server = cfg.server.as_deref().filter(|_| cfg.public).map(str::parse::<meet::ServerAddress>).transpose()?;
        let mut udp = udp::Udp::host_as(&format!("{ip}:{}", cfg.port), room, secret).map_err(|e| e.to_string())?;
        let port = udp.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
        if let Some(server) = &server {
            udp.meet_at(server.clone());
        }
        let own = if cfg.public { udp::local_ips() } else { Vec::new() };
        let router = (cfg.public && cfg.open_port).then(|| upnp::OpenPort::ask(&own, port));
        let mut own = own.into_iter().map(|ip| format!("{ip}:{port}"));
        let invite = Invite {
            address: own.next().unwrap_or_else(|| format!("127.0.0.1:{port}")),
            key: udp.host_key().map(|k| k.to_string()),
            password: cfg.password.clone(),
            more: own.collect(),
            // Without the password of the server: guests need none.
            server: server.map(|s| s.at),
        };
        let mut net = if cfg.web {
            let both = web::Both::new(udp, room).map_err(|e| e.to_string())?;
            Self::host_on(Box::new(both), cfg, port)?
        } else {
            Self::host_on(Box::new(udp), cfg, port)?
        };
        (net.invite, net.router) = (Some(invite), router);
        Ok(net)
    }

    /// Hosting on any transport (tests: a [`transport::Loopback`]).
    pub fn host_on(transport: Box<dyn Transport>, cfg: HostConfig, port: u16) -> Result<Self, String> {
        if cfg.max_players == 0 || cfg.max_players > MAX_PLAYERS {
            return Err(format!("max_players must be 1 to {MAX_PLAYERS}, got {}", cfg.max_players));
        }
        Ok(Self {
            transport,
            side: Side::Host {
                game: cfg.game,
                password: cfg.password,
                max_players: cfg.max_players,
                pending: BTreeMap::new(),
                players: BTreeMap::new(),
                links: HashMap::new(),
                next_player: HOST + 1,
                last_clock: None,
                migrate: cfg.migrate,
                web: cfg.web,
                news: false,
            },
            id: HOST,
            port,
            closed: false,
            counted: BTreeMap::new(),
            left: Vec::new(),
            gone: Vec::new(),
            refused: Vec::new(),
            tick: 0,
            tick_rate: 60.0,
            tick_ahead: 0,
            tick_from: None,
            invite: None,
            #[cfg(not(target_arch = "wasm32"))]
            router: None,
        })
    }

    /// Starts joining the host at `addr` (`"192.168.1.5:7777"`) over UDP. Returns at once; [`Net::poll`] reports
    /// `Join(HOST)` when the host welcomed this client, or `Leave(HOST, reason)` when it refused or did not answer
    /// within 5 s. A link that times out later is dialed again for [`RECONNECT`]. With `key` only the host that has this
    /// key ([`Net::host_key`]) is accepted.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn join(addr: &str, game: &str, password: Option<&str>, key: Option<&str>) -> Result<Self, String> {
        let pin = udp::Pin::default();
        if let Some(key) = key {
            *pin.lock().unwrap_or_else(|e| e.into_inner()) = Some(key.parse()?);
        }
        Self::join_by(udp::Route::to(addr), pin, game, password)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn join_by(route: udp::Route, pin: udp::Pin, game: &str, password: Option<&str>) -> Result<Self, String> {
        let udp = udp::Udp::connect_by(&route, pin.clone()).map_err(|e| e.to_string())?;
        let port = route.addresses.first().and_then(|a| a.rsplit(':').next()?.parse().ok()).unwrap_or(0);
        let links = udp::Links { route, pin };
        Ok(Self::join_on(Box::new(udp), udp::SERVER, game, password, port, Some(Box::new(links))))
    }

    /// Joins by an invite ([`Net::invite`]): at every address in it and through its meeting server, whichever answers
    /// first. `password` = instead of the one in the invite.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn join_invite(invite: &Invite, game: &str, password: Option<&str>) -> Result<Self, String> {
        let pin = udp::Pin::default();
        let key = invite.key.as_deref().map(str::parse::<secure::HostKey>).transpose()?;
        *pin.lock().unwrap_or_else(|e| e.into_inner()) = key;
        // Only the key names a host on a server.
        let meeting = match (&invite.server, key) {
            (Some(server), Some(key)) => Some((server.parse()?, meet::Room::Key(key))),
            _ => None,
        };
        let addresses = std::iter::once(&invite.address).chain(&invite.more).cloned().collect();
        Self::join_by(udp::Route { addresses, meeting }, pin, game, password.or(invite.password.as_deref()))
    }

    /// Joins the host with this code ([`Reach::server`]) on a meeting server.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn join_code(code: &str, server: &str, game: &str, password: Option<&str>) -> Result<Self, String> {
        let code = code.parse().map_err(|()| format!("'{code}' is not a code of six letters and digits"))?;
        let route = udp::Route { addresses: Vec::new(), meeting: Some((server.parse()?, meet::Room::Code(code))) };
        Self::join_by(route, udp::Pin::default(), game, password)
    }

    /// Joins by an invite. A page only has the addresses in it.
    #[cfg(target_arch = "wasm32")]
    pub fn join_invite(invite: &Invite, game: &str, password: Option<&str>) -> Result<Self, String> {
        Self::join(&invite.address, game, password.or(invite.password.as_deref()), invite.key.as_deref())
    }

    #[cfg(target_arch = "wasm32")]
    pub fn join_code(_: &str, _: &str, _: &str, _: Option<&str>) -> Result<Self, String> {
        Err("a game in a browser cannot join by a code: it needs the address of a host with web = true".into())
    }

    /// Everything somebody needs to join this host; `None` on a client and on a host of [`Net::host_on`]. It gets better
    /// when the router has answered ([`Net::reach`]).
    pub fn invite(&self) -> Option<Invite> {
        let mut invite = self.invite.clone().filter(|_| self.is_host() && !self.closed)?;
        invite.more.extend(self.reach().router.and_then(Result::ok));
        Some(invite)
    }

    /// Who can reach this host.
    pub fn reach(&self) -> Reach {
        #[cfg(target_arch = "wasm32")]
        return Reach::default();
        #[cfg(not(target_arch = "wasm32"))]
        {
            use meet::ServerState;
            use upnp::PortState;
            let port = self.router.as_ref().map(upnp::OpenPort::state);
            let server = self.transport.meeting();
            Reach {
                asking: matches!(port, Some(PortState::Asking)) || matches!(server, Some(ServerState::Asking)),
                router: match port {
                    Some(PortState::Open(at)) => Some(Ok(at.to_string())),
                    Some(PortState::Failed(why)) => Some(Err(why)),
                    _ => None,
                },
                server: match server {
                    Some(ServerState::Ready { code }) => Some(Ok(code)),
                    Some(ServerState::Failed(why)) => Some(Err(why)),
                    _ => None,
                },
            }
        }
    }

    /// Whether the meeting server carries what goes to a player, because no direct way was found.
    pub fn is_relayed(&self, player: u32) -> bool {
        let link = match &self.side {
            Side::Host { players, .. } => players.get(&player).and_then(|p| p.link),
            Side::Client { server, .. } => (player == HOST).then_some(*server),
        };
        link.is_some_and(|link| self.transport.is_relayed(link))
    }

    /// Joining over any transport; `server` is the host's id on that transport, `dial` makes a new link after a loss
    /// (`None`: a lost link ends the session).
    pub fn join_on(
        transport: Box<dyn Transport>,
        server: PeerId,
        game: &str,
        password: Option<&str>,
        port: u16,
        dial: Option<Box<dyn Links>>,
    ) -> Self {
        let hello = json!({ "t": "hello", "magic": MAGIC, "v": PROTOCOL, "game": game, "pw": password, "owner_epochs": true });
        let started = transport.now();
        Self {
            transport,
            side: Side::Client {
                server,
                hello,
                state: ClientState::Joining { said_hello: false },
                started,
                token: None,
                dial,
                lost_since: None,
                backlog: Backlog::default(),
                clock: None,
                next: Succession::default(),
            },
            id: 0,
            port,
            closed: false,
            counted: BTreeMap::new(),
            left: Vec::new(),
            gone: Vec::new(),
            refused: Vec::new(),
            tick: 0,
            tick_rate: 60.0,
            tick_ahead: 0,
            tick_from: None,
            invite: None,
            #[cfg(not(target_arch = "wasm32"))]
            router: None,
        }
    }

    /// This side's player number ([`HOST`] for the host, 0 for a client not welcomed yet).
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn is_host(&self) -> bool {
        matches!(self.side, Side::Host { .. })
    }

    /// A client that is still waiting for the host's first answer.
    pub fn is_joining(&self) -> bool {
        !self.closed && matches!(self.side, Side::Client { state: ClientState::Joining { .. }, .. })
    }

    /// A client whose link was lost and that is dialing the host again (messages wait meanwhile).
    pub fn is_reconnecting(&self) -> bool {
        !self.closed && matches!(self.side, Side::Client { state: ClientState::Redial(_) | ClientState::Resuming { .. }, .. })
    }

    /// What tells this host from any other, as text: a client that got it from a lobby or a friend can ask for exactly
    /// this host. A client: the key of its host. `None` in a [`NetLab`] and before the host answered.
    pub fn host_key(&self) -> Option<String> {
        #[cfg(not(target_arch = "wasm32"))]
        return self.transport.host_key().map(|k| k.to_string());
        #[cfg(target_arch = "wasm32")]
        None
    }

    /// Port the host listens on (a client: the port of the host).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Players connected now (the host: its clients, also those coming back from a lost link; a client: `[HOST]`).
    pub fn peers(&self) -> Vec<u32> {
        match &self.side {
            Side::Host { players, .. } => players.keys().copied().collect(),
            Side::Client { state, .. } if !self.closed && !matches!(state, ClientState::Joining { .. }) => vec![HOST],
            Side::Client { .. } => Vec::new(),
        }
    }

    /// Whether this client understands a fresh move epoch on a reliable owner correction.
    /// Protocol-5 clients that did not advertise the extension keep their original wire semantics.
    pub fn supports_owner_epochs(&self, player: u32) -> bool {
        matches!(&self.side, Side::Host { players, .. } if players.get(&player).is_some_and(|p| p.owner_epochs))
    }

    /// Quality of the link to a player.
    pub fn stats(&self, player: u32) -> Option<LinkStats> {
        let link = match &self.side {
            Side::Host { players, .. } => players.get(&player)?.link?,
            Side::Client { server, .. } if player == HOST => *server,
            Side::Client { .. } => return None,
        };
        self.transport.stats(link)
    }

    /// The host: its tick, set by the game every fixed step ([`Net::set_tick`]). A client: the host's tick now,
    /// estimated from the last clock message and half the round trip.
    pub fn tick(&self) -> f64 {
        match &self.side {
            Side::Host { .. } => self.tick as f64,
            Side::Client { clock: Some(clock), .. } => clock.tick(self.transport.now()),
            Side::Client { .. } => 0.0,
        }
    }

    /// Ticks per second of the host (a client: as the host said; 60 until it did).
    pub fn tick_rate(&self) -> f64 {
        match &self.side {
            Side::Host { .. } => self.tick_rate,
            Side::Client { clock: Some(clock), .. } => clock.rate,
            Side::Client { .. } => 60.0,
        }
    }

    /// The host's tick and how many ticks a second it runs (the game's fixed step).
    pub fn set_tick(&mut self, tick: u64, rate: f64) {
        if let Some(from) = self.tick_from.take() {
            self.tick_ahead = from as i64 - tick as i64;
        }
        self.tick = (tick as i64).saturating_add(self.tick_ahead).max(0) as u64;
        self.tick_rate = rate;
    }

    /// Sends a message. Errors: a bad name, data over [`MAX_MESSAGE`], an unknown player, a client sending to another
    /// client (clients talk to the host only). To a player whose link is lost, reliable messages wait for it.
    pub fn send(&mut self, to: Target, name: &str, data: &Value, channel: Channel) -> Result<(), String> {
        if self.closed {
            return Err("not connected".into());
        }
        check_name(name)?;
        let size = encode(data).len();
        if size > MAX_MESSAGE {
            return Err(format!("message '{name}' is {} KiB; at most {} KiB", size.div_ceil(1024), MAX_MESSAGE / 1024));
        }
        let body = encode(&json!({ "t": "msg", "n": name, "d": data }));
        let known = |p: &u32| match &self.side {
            Side::Host { players, .. } => players.contains_key(p),
            Side::Client { .. } => self.peers().contains(p),
        };
        let ids: Vec<u32> = match to {
            Target::All => self.peers(),
            Target::Peer(p) if !self.is_host() && p != HOST => {
                return Err(format!("a client sends to the host only (player {HOST}), not to player {p}; the host can pass it on"));
            }
            Target::Peer(p) if known(&p) => vec![p],
            Target::Peer(p) if self.is_gone(p) => return Ok(()),
            Target::Peer(p) => return Err(format!("no player {p} (players: {:?})", self.peers())),
        };
        if self.is_joining() {
            return Err("not connected yet: wait for net.on(\"join\")".into());
        }
        let is_host = self.is_host();
        let mut slow = Vec::new();
        for id in ids {
            let (link, backlog) = match &mut self.side {
                Side::Host { players, .. } => {
                    let Some(p) = players.get_mut(&id) else { continue };
                    (p.link, &mut p.backlog)
                }
                Side::Client { server, state, backlog, .. } => ((*state == ClientState::Joined).then_some(*server), backlog),
            };
            match backlog.send(self.transport.as_mut(), link, channel, &body) {
                Ok(()) => {}
                Err(NetError::TooSlow { .. }) if is_host => slow.push(id),
                Err(NetError::TooSlow { .. }) if !backlog.queue.is_empty() => {
                    return Err("the link to the host is lost and too much is waiting".into());
                }
                Err(NetError::TooSlow { messages, bytes }) => {
                    return Err(format!("the link to the host is too slow: {messages} messages ({bytes} bytes) are waiting; send less"));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        for id in slow {
            self.drop_player(id, "too slow");
        }
        Ok(())
    }

    /// Sends engine binary data. A lost link drops replaceable state updates, not
    /// reliable owner corrections: they wait in the same FIFO as spawns, despawns and RPCs.
    pub fn send_raw(&mut self, to: u32, bytes: &[u8], channel: Channel) -> Result<(), String> {
        if self.closed || self.is_joining() {
            return Err("not connected".into());
        }
        if bytes.len() > MAX_MESSAGE {
            return Err(format!("{} bytes of engine data; at most {MAX_MESSAGE}", bytes.len()));
        }
        let (link, backlog) = match &mut self.side {
            Side::Host { players, .. } => {
                let player = players.get_mut(&to).ok_or_else(|| format!("no player {to}"))?;
                (player.link, &mut player.backlog)
            }
            Side::Client { server, state, backlog, .. } if to == HOST => ((*state == ClientState::Joined).then_some(*server), backlog),
            Side::Client { .. } => return Ok(()),
        };
        if link.is_none() && channel != Channel::Reliable {
            return Ok(());
        }
        let mut packet = Vec::with_capacity(bytes.len() + 1);
        packet.push(RAW);
        packet.extend_from_slice(bytes);
        backlog.send(self.transport.as_mut(), link, channel, &packet).map_err(|e| e.to_string())
    }

    /// [`Net::send_raw`] for a host that goes on whatever happens to one player: who has just left is passed over, and who
    /// does not keep up with what must arrive is dropped.
    pub fn post(&mut self, to: u32, bytes: &[u8], channel: Channel) {
        if !self.is_gone(to) && self.send_raw(to, bytes, channel).is_err() && channel == Channel::Reliable {
            self.drop_player(to, "too slow");
        }
    }

    /// Disconnects one client (host only); it hears `"kicked"`.
    pub fn kick(&mut self, player: u32) -> Result<(), String> {
        if !self.is_host() {
            return Err("only the host can kick".into());
        }
        if self.is_gone(player) {
            return Ok(());
        }
        if !self.peers().contains(&player) {
            return Err(format!("no player {player}"));
        }
        self.drop_player(player, "kicked");
        Ok(())
    }

    /// Host: removes a player, closes its link and reports `Leave` from the next poll.
    fn drop_player(&mut self, player: u32, reason: &str) {
        let Side::Host { players, links, news, .. } = &mut self.side else { return };
        if let Some(p) = players.remove(&player) {
            *news = true;
            if let Some(link) = p.link {
                links.remove(&link);
                self.transport.disconnect(link, reason);
            }
            self.left.push((player, reason.to_string()));
        }
    }

    /// The player of a connection (host).
    fn player_of(&self, link: PeerId) -> Option<u32> {
        match &self.side {
            Side::Host { links, .. } => links.get(&link).copied(),
            Side::Client { .. } => None,
        }
    }

    /// Everything that happened since the last call, in order.
    pub fn poll(&mut self) -> Vec<Event> {
        let events = self.happened();
        let left = events.iter().filter_map(|e| if let Event::Leave(id, _) = e { Some(*id) } else { None });
        self.gone = left.collect();
        events
    }

    /// Whether a player has just left, so that the game may not know it yet. What is sent to it is dropped: it is no mistake
    /// of the game.
    pub fn is_gone(&self, player: u32) -> bool {
        self.gone.contains(&player) || self.left.iter().any(|(id, _)| *id == player)
    }

    /// Bytes of reliable messages that wait for a player. Whoever has much to send waits until there are few.
    pub fn queued(&self, player: u32) -> usize {
        match &self.side {
            Side::Host { players, .. } => {
                players.get(&player).map_or(0, |p| p.backlog.bytes + p.link.map_or(0, |link| self.transport.queued(link)))
            }
            Side::Client { server, backlog, .. } => backlog.bytes + self.transport.queued(*server),
        }
    }

    fn happened(&mut self) -> Vec<Event> {
        let mut out: Vec<Event> = self.left.drain(..).map(|(p, r)| Event::Leave(p, r)).collect();
        if self.closed {
            return out;
        }
        // A delayed welcome must not revive an expired session just because polling
        // was paused. Retrying an overlapping connection never extends this deadline.
        if let Side::Client { lost_since: Some(since), next, .. } = &self.side
            && self.transport.now().duration_since(*since) > next.patience(self.transport.patience() > HANDSHAKE)
        {
            self.end_or_migrate("timeout".into(), &mut out);
            if self.closed || self.is_host() {
                return out;
            }
        }
        if let Side::Client { next: Succession { door: Some((door, _)), .. }, .. } = &mut self.side {
            door.tend();
        }
        // The server tells guests about the port the router has opened, which may have another number.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(upnp::PortState::Open(at)) = self.router.as_ref().map(upnp::OpenPort::state) {
            self.transport.offer(at);
        }
        let mut events = Vec::new();
        self.transport.poll(&mut events);
        self.counted.clear();
        for e in events {
            if self.is_host() {
                self.host_event(e, &mut out);
                continue;
            }
            if matches!(self.side, Side::Client { state: ClientState::Redial(_), .. }) {
                break;
            } else {
                self.client_event(e, &mut out);
            }
            // This client may have become the host: the rest came over the old link.
            if self.closed || self.is_host() {
                return out;
            }
        }
        if self.is_host() {
            self.host_timers(&mut out);
        } else {
            self.client_timers(&mut out);
        }
        if !self.closed {
            self.flush_backlogs(&mut out);
        }
        out
    }

    fn flush_backlogs(&mut self, out: &mut Vec<Event>) {
        match &mut self.side {
            Side::Host { players, .. } => {
                let mut failed = Vec::new();
                for (&id, player) in players {
                    if let Some(link) = player.link
                        && let Err(reason) = player.backlog.flush(self.transport.as_mut(), link)
                    {
                        failed.push((id, reason));
                    }
                }
                for (id, reason) in failed {
                    self.drop_player(id, &reason);
                }
                out.extend(self.left.drain(..).map(|(id, reason)| Event::Leave(id, reason)));
            }
            Side::Client { server, state: ClientState::Joined, backlog, .. } => {
                if let Err(reason) = backlog.flush(self.transport.as_mut(), *server) {
                    self.end(reason, out);
                }
            }
            Side::Client { .. } => {}
        }
    }

    /// Counts a packet of a connection; true when it went over the flood limit.
    fn flooded(&mut self, link: PeerId, bytes: usize) -> bool {
        let c = self.counted.entry(link).or_default();
        c.0 += 1;
        c.1 += bytes;
        c.0 > MAX_QUEUED || c.1 > MAX_QUEUED_BYTES
    }

    fn host_event(&mut self, e: TransportEvent, out: &mut Vec<Event>) {
        match e {
            TransportEvent::Connected(link) => {
                let Side::Host { pending, .. } = &mut self.side else { return };
                pending.insert(link, self.transport.now());
                let Some(ip) = self.transport.address(link) else { return };
                let same = || pending.keys().filter(|l| self.transport.address(**l) == Some(ip));
                if same().count() > MAX_PENDING_FROM_ONE
                    && let Some(oldest) = same().min_by_key(|l| pending[l]).copied()
                {
                    pending.remove(&oldest);
                    self.transport.disconnect(oldest, "no hello");
                }
            }
            TransportEvent::Disconnected(link, reason) => {
                let Side::Host { pending, links, news, .. } = &mut self.side else { return };
                pending.remove(&link);
                let Some(player) = links.remove(&link) else { return };
                *news = true;
                if reason == "timeout" {
                    // It may come back with its token: keep the number and the reliable messages for a while.
                    if let Side::Host { players, .. } = &mut self.side
                        && let Some(p) = players.get_mut(&player)
                    {
                        p.link = None;
                        p.lost_since = Some(self.transport.now());
                    }
                } else {
                    if let Side::Host { players, .. } = &mut self.side {
                        players.remove(&player);
                    }
                    out.push(Event::Leave(player, reason));
                }
            }
            TransportEvent::Packet(link, channel, bytes) => {
                let Some(player) = self.player_of(link) else {
                    self.handshake(link, &bytes, out);
                    return;
                };
                if self.flooded(link, bytes.len()) {
                    self.drop_player(player, "flood");
                    out.extend(self.left.drain(..).map(|(p, r)| Event::Leave(p, r)));
                    return;
                }
                if bytes.first() == Some(&RAW) {
                    out.push(Event::Raw { from: player, bytes: bytes[1..].to_vec(), channel });
                    return;
                }
                match parse_message(&bytes) {
                    Some((name, data)) => out.push(Event::Message { from: player, name, data, channel }),
                    None if self.seated(player, link, &bytes) => {}
                    None => {
                        self.drop_player(player, "error: a message that is not one");
                        out.extend(self.left.drain(..).map(|(p, r)| Event::Leave(p, r)));
                    }
                }
            }
        }
    }

    fn host_timers(&mut self, out: &mut Vec<Event>) {
        let now = self.transport.now();
        let Side::Host { pending, players, last_clock, migrate, news, .. } = &mut self.side else { return };
        // A connection that never says hello is dropped.
        let late: Vec<PeerId> = pending.iter().filter(|(_, t)| now.duration_since(**t) > HANDSHAKE).map(|(p, _)| *p).collect();
        for p in &late {
            pending.remove(p);
        }
        // A player gone longer than RECONNECT has left.
        let gone: Vec<u32> =
            players.iter().filter(|(_, p)| p.lost_since.is_some_and(|t| now.duration_since(t) > RECONNECT)).map(|(id, _)| *id).collect();
        for id in gone {
            players.remove(&id);
            *news = true;
            out.push(Event::Leave(id, "timeout".into()));
        }
        // The clock.
        let clock_due = last_clock.is_none_or(|t| now.duration_since(t) >= CLOCK_EVERY);
        let links: Vec<PeerId> = if clock_due { players.values().filter_map(|p| p.link).collect() } else { Vec::new() };
        if clock_due {
            *last_clock = Some(now);
        }
        for p in late {
            self.transport.disconnect(p, "no hello");
        }
        let tell = clock_due && *migrate && std::mem::take(news);
        let clock = encode(&json!({ "t": "clock", "tick": self.tick, "rate": self.tick_rate }));
        for link in links {
            let _ = self.transport.send(link, Channel::Sequenced, &clock);
        }
        if tell {
            self.tell_heirs();
        }
        let done: Vec<PeerId> =
            self.refused.iter().filter(|(_, t)| now.duration_since(*t) > Duration::from_secs(1)).map(|(p, _)| *p).collect();
        self.refused.retain(|(_, t)| now.duration_since(*t) <= Duration::from_secs(1));
        for p in done {
            self.transport.disconnect(p, "refused");
        }
    }

    /// The host's answer to a `hello` (a new player, or one coming back with its token).
    fn handshake(&mut self, link: PeerId, bytes: &[u8], out: &mut Vec<Event>) {
        let (tick, rate) = (self.tick, self.tick_rate);
        let Side::Host { game, password, max_players, pending, players, links, next_player, migrate, web, news, .. } = &mut self.side
        else {
            return;
        };
        if pending.remove(&link).is_none() {
            return;
        }
        let hello: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
        let field = |k: &str| hello.get(k).and_then(Value::as_str);
        let resume = hello.get("resume").and_then(Value::as_u64);
        let peer_protocol = hello.get("v").and_then(Value::as_u64);
        let mut reply = json!({ "t": "refuse" });
        let refusal = if hello.get("t").and_then(Value::as_str) != Some("hello") || field("magic") != Some(MAGIC) {
            Some("not a Spark game".to_string())
        } else if peer_protocol != Some(u64::from(PROTOCOL)) {
            reply["diagnostic"] = json!({ "code": "protocol_mismatch", "expected": PROTOCOL, "received": peer_protocol });
            let v = peer_protocol.unwrap_or(0);
            Some(format!("network protocol {v}, the host speaks {PROTOCOL} (use the same Spark version)"))
        } else if field("game") != Some(game.as_str()) {
            Some(format!("this host runs the game '{game}', not '{}'", field("game").unwrap_or("")))
        } else if password.as_deref() != field("pw") {
            Some("wrong password".into())
        } else if let Some(t) = resume {
            // One direction can die first: the new connection may reach us before
            // the old one's timeout. Never evict a live link or add a second player.
            let now = self.transport.now();
            match players.values().find(|p| p.token == t) {
                Some(p) if p.link.is_some() => {
                    self.transport.disconnect(link, "timeout");
                    return;
                }
                Some(p) if p.lost_since.is_some_and(|at| now.duration_since(at) <= RECONNECT) => None,
                _ => Some("the session expired".into()),
            }
        } else if players.len() as u32 >= *max_players {
            Some(format!("the game is full ({max_players} players)"))
        } else {
            None
        };
        if let Some(reason) = refusal {
            reply["reason"] = json!(reason);
            let _ = self.transport.send(link, Channel::Reliable, &encode(&reply));
            // The refusal must arrive before the disconnect; the client closes when it reads it.
            self.refused.push((link, self.transport.now()));
            return;
        }
        let (id, token) = match resume {
            Some(t) => {
                let Some((&id, _)) = players.iter().find(|(_, p)| p.token == t) else {
                    return;
                };
                (id, t)
            }
            None => (*next_player, token()),
        };
        let mut welcome = json!({ "t": "welcome", "id": id, "token": token, "tick": tick, "rate": rate });
        if *migrate {
            welcome["migrate"] = json!(*max_players);
            welcome["web"] = json!(*web);
        }
        // Never announce a join or release queued messages ahead of a refused welcome.
        if self.transport.send(link, Channel::Reliable, &encode(&welcome)).is_err() {
            self.transport.disconnect(link, "timeout");
            return;
        }
        links.insert(link, id);
        *news = true;
        match players.entry(id) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                let player = entry.into_mut();
                player.link = Some(link);
                player.lost_since = None;
                player.backlog.blocked_since = None;
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                *next_player += 1;
                let owner_epochs = hello.get("owner_epochs").and_then(Value::as_bool).unwrap_or(false);
                entry.insert(Player {
                    link: Some(link),
                    owner_epochs,
                    token,
                    lost_since: None,
                    backlog: Backlog::default(),
                    pass: self::token(),
                    seat: None,
                });
                out.push(Event::Join(id));
            }
        }
    }

    fn client_event(&mut self, e: TransportEvent, out: &mut Vec<Event>) {
        let Side::Client { server, hello, state, token, clock, .. } = &mut self.side else { return };
        match e {
            TransportEvent::Connected(p) if p == *server => {
                if let ClientState::Joining { said_hello } | ClientState::Resuming { said_hello } = state
                    && !*said_hello
                {
                    *said_hello = true;
                    let mut h = hello.clone();
                    if let (ClientState::Resuming { .. }, Some(t)) = (*state, *token) {
                        h["resume"] = json!(t);
                    }
                    if let Err(error) = self.transport.send(p, Channel::Reliable, &encode(&h)) {
                        if matches!(state, ClientState::Resuming { .. }) {
                            self.transport.disconnect(p, "timeout");
                            *state = ClientState::Redial(self.transport.now() + REDIAL_DELAY);
                        } else {
                            self.end(error.to_string(), out);
                        }
                    }
                }
            }
            TransportEvent::Disconnected(p, reason) if p == *server => match *state {
                ClientState::Joined if reason == "timeout" => self.lose_link(),
                ClientState::Resuming { .. } => self.lose_link(),
                ClientState::Redial(_) => {}
                ClientState::Joined if reason == "closed" => self.end_or_migrate(reason, out),
                // The host said that there is nothing to go on with.
                ClientState::Joined if reason == ENDED => self.end("closed".into(), out),
                ClientState::Joined => self.end(reason, out),
                ClientState::Joining { .. } => {
                    let reason = reason.strip_prefix("refused: ").map(|r| format!("the host refused: {r}")).unwrap_or(reason);
                    self.end(reason, out);
                }
            },
            TransportEvent::Packet(p, channel, bytes) if p == *server && bytes.first() == Some(&RAW) => {
                if matches!(state, ClientState::Joined) {
                    out.push(Event::Raw { from: HOST, bytes: bytes[1..].to_vec(), channel });
                }
            }
            TransportEvent::Packet(p, channel, bytes) if p == *server => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                match v.get("t").and_then(Value::as_str) {
                    Some("welcome") if channel == Channel::Reliable && !matches!(state, ClientState::Joined) => self.welcomed(&v, out),
                    Some("refuse") => {
                        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("no reason");
                        let why =
                            if reason == "the session expired" { "timeout".to_string() } else { format!("the host refused: {reason}") };
                        self.end(why, out);
                    }
                    Some("clock") if channel == Channel::Sequenced && matches!(state, ClientState::Joined) => {
                        let rtt = self.transport.stats(p).map(|s| s.rtt).unwrap_or_default();
                        ClientClock::observe(clock, &v, self.transport.now(), rtt);
                    }
                    Some("heirs") if channel == Channel::Reliable => self.told_heirs(&v),
                    Some("msg") if matches!(state, ClientState::Joined) => {
                        if self.flooded(p, bytes.len()) {
                            self.end("flood".into(), out);
                            return;
                        }
                        if let Some((name, data)) = parse_message(&bytes) {
                            out.push(Event::Message { from: HOST, name, data, channel });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn welcomed(&mut self, v: &Value, out: &mut Vec<Event>) {
        let id = v.get("id").and_then(Value::as_u64).filter(|i| *i > u64::from(HOST));
        let Some(id) = id else {
            self.end("a welcome without an id".into(), out);
            return;
        };
        let Side::Client { server, state, token, lost_since, backlog, clock, next, dial, .. } = &mut self.side else { return };
        let first = matches!(state, ClientState::Joining { .. });
        *state = ClientState::Joined;
        *token = v.get("token").and_then(Value::as_u64);
        *lost_since = None;
        let rtt = self.transport.stats(*server).map(|s| s.rtt).unwrap_or_default();
        ClientClock::observe(clock, v, self.transport.now(), rtt);
        self.id = id as u32;
        backlog.blocked_since = None;
        if first {
            out.push(Event::Join(HOST));
        }
        if let Some(player) = next.trying.take() {
            // Whatever the old host said about its successors is over.
            next.heirs.clear();
            next.will = None;
            next.pass = None;
            out.push(Event::Migrate(player));
        }
        // Where this client would host, should the host be gone.
        let Some(players) = v.get("migrate").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) else { return };
        next.web = v.get("web").and_then(Value::as_bool).unwrap_or(false);
        if next.door.is_none()
            && let Some(links) = dial
        {
            match links.listen(players.clamp(1, MAX_PLAYERS), next.web) {
                Ok(door) => next.door = Some(door),
                Err(e) => log::warn!("net: this player cannot take the session over from the host: {e}"),
            }
        }
        if let Some((door, port)) = &next.door {
            let seat = encode(&json!({ "t": "seat", "port": port, "key": key_of(door.as_ref()) }));
            let _ = backlog.send(self.transport.as_mut(), Some(*server), Channel::Reliable, &seat);
        }
    }

    /// The link to the host timed out: dial again until [`RECONNECT`] is over.
    fn lose_link(&mut self) {
        let Side::Client { state, lost_since, .. } = &mut self.side else { return };
        let now = self.transport.now();
        // The first attempt is immediate. A failed resume waits just like a
        // failed dial, measured against the original loss, not the last attempt.
        let delay = if lost_since.is_some() { REDIAL_DELAY } else { Duration::ZERO };
        lost_since.get_or_insert(now);
        *state = ClientState::Redial(now + delay);
    }

    fn redial(&mut self, out: &mut Vec<Event>) {
        let Side::Client { state, dial, server, token, .. } = &mut self.side else { return };
        let (Some(dial), Some(_)) = (dial, token) else {
            self.end("timeout".into(), out);
            return;
        };
        match dial.dial() {
            Ok((t, s)) => {
                self.transport = t;
                *server = s;
                *state = ClientState::Resuming { said_hello: false };
            }
            Err(_) => *state = ClientState::Redial(self.transport.now() + REDIAL_DELAY),
        }
    }

    fn client_timers(&mut self, out: &mut Vec<Event>) {
        let Side::Client { state, started, .. } = &self.side else { return };
        let now = self.transport.now();
        match state {
            // The transport itself may use up all of its time.
            ClientState::Joining { .. } if now.duration_since(*started) > HANDSHAKE.max(self.transport.patience()) => {
                self.end("the host did not answer (is a Spark game hosting there?)".into(), out);
            }
            ClientState::Redial(at) if *at <= now => self.redial(out),
            _ => {}
        }
    }

    /// Host: a client says where it would host. False: the packet is something else.
    fn seated(&mut self, player: u32, link: PeerId, bytes: &[u8]) -> bool {
        let Ok(v) = serde_json::from_slice::<Value>(bytes) else { return false };
        if v.get("t").and_then(Value::as_str) != Some("seat") {
            return false;
        }
        let Side::Host { players, news, .. } = &mut self.side else { return false };
        let port = v.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0);
        // The address the host sees, not one the client claims.
        if let (Some(player_), Some(ip), Some(port)) = (players.get_mut(&player), self.transport.address(link), port) {
            let key = v.get("key").and_then(Value::as_str).filter(|k| k.len() <= 128).map(str::to_string);
            player_.seat = Some(Heir { id: player, addr: std::net::SocketAddr::new(ip, port).to_string(), key });
            *news = true;
        }
        true
    }

    /// Host: every player hears who hosts next, and those also what they need for it.
    fn tell_heirs(&mut self) {
        let Side::Host { players, next_player, max_players, .. } = &mut self.side else { return };
        let here = |h: &Heir| h.addr.starts_with("127.") || h.addr.starts_with("[::1]");
        // Who is relayed can hardly be reached directly by the others: last, and nobody who came without a meeting server
        // finds such a host.
        let relayed: Vec<u32> =
            players.iter().filter(|(_, p)| p.link.is_some_and(|l| self.transport.is_relayed(l))).map(|(id, _)| *id).collect();
        // A player on the host's own machine is of no use to the others.
        let afar = players.values().filter_map(|p| p.seat.as_ref()).any(|h| !here(h));
        let mut heirs: Vec<Heir> =
            players.values().filter(|p| p.link.is_some()).filter_map(|p| p.seat.clone()).filter(|h| !(afar && here(h))).collect();
        heirs.sort_by_key(|h| relayed.contains(&h.id));
        heirs.truncate(HEIRS);
        let list: Vec<Value> = heirs.iter().map(|h| json!([h.id, h.addr, h.key])).collect();
        let passes: Vec<Value> = players.iter().map(|(id, p)| json!([id, p.pass])).collect();
        for (id, p) in players {
            let mut m = json!({ "t": "heirs", "list": list, "pass": p.pass });
            if heirs.iter().any(|h| h.id == *id) {
                m["players"] = json!(passes);
                m["free"] = json!(next_player);
                m["max"] = json!(max_players);
            }
            let _ = p.backlog.send(self.transport.as_mut(), p.link, Channel::Reliable, &encode(&m));
        }
    }

    fn told_heirs(&mut self, v: &Value) {
        let Side::Client { next, .. } = &mut self.side else { return };
        let list = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let number = |v: Option<&Value>| v.and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
        next.heirs = list("list").iter().filter_map(Heir::read).collect();
        next.pass = v.get("pass").and_then(Value::as_u64);
        next.will = (|| {
            let players = list("players").iter().map(|p| Some((number(p.get(0))?, p.get(1)?.as_u64()?))).collect::<Option<Vec<_>>>()?;
            Some(Will { players, free: number(v.get("free"))?, max_players: number(v.get("max"))? })
        })();
    }

    /// The host is gone. The session goes on with the first successor that can be reached, or ends.
    fn end_or_migrate(&mut self, reason: String, out: &mut Vec<Event>) {
        let now = self.transport.now();
        let (me, tick) = (self.id, self.tick());
        loop {
            let Side::Client { hello, state, token, dial, lost_since, next, clock, .. } = &mut self.side else { return };
            if next.heirs.is_empty() {
                break;
            }
            let heir = next.heirs.remove(0);
            if heir.id != me {
                let (Some(links), Some(pass)) = (dial, next.pass) else { break };
                if let Err(e) = links.aim(&heir.addr, heir.key.as_deref()) {
                    log::warn!("net: player {} cannot take over at {}: {e}", heir.id, heir.addr);
                    continue;
                }
                next.trying = Some(heir.id);
                *token = Some(pass);
                *lost_since = Some(now);
                *state = ClientState::Redial(now);
                return;
            }
            let (Some(will), Some((door, port))) = (next.will.take(), next.door.take()) else { continue };
            let web = next.web;
            let text = |k: &str| hello.get(k).and_then(Value::as_str).map(str::to_string);
            // Some of them may knock at another door first.
            let since = now + (HEIR_WAIT - RECONNECT);
            let players = will
                .players
                .into_iter()
                .filter(|(id, _)| *id != me && *id != HOST)
                .map(|(id, pass)| {
                    let player = Player {
                        link: None,
                        owner_epochs: true,
                        token: pass,
                        lost_since: Some(since),
                        backlog: Backlog::default(),
                        pass: self::token(),
                        seat: None,
                    };
                    (id, player)
                })
                .collect();
            self.tick_rate = clock.as_ref().map_or(60.0, |c| c.rate);
            self.tick = tick.max(0.0) as u64;
            self.tick_from = Some(self.tick);
            self.side = Side::Host {
                game: text("game").unwrap_or_default(),
                password: text("pw"),
                max_players: will.max_players,
                pending: BTreeMap::new(),
                players,
                links: HashMap::new(),
                next_player: will.free,
                last_clock: None,
                migrate: true,
                web,
                news: true,
            };
            self.transport = door;
            self.port = port;
            self.id = HOST;
            log::info!("net: the host is gone ({reason}); player {me} hosts the session now, on port {port}");
            out.push(Event::Migrate(me));
            return;
        }
        self.end(reason, out);
    }

    /// Whether the link to a player works now (one that lost it may come back).
    pub fn is_linked(&self, player: u32) -> bool {
        match &self.side {
            Side::Host { players, .. } => players.get(&player).is_some_and(|p| p.link.is_some()),
            Side::Client { state, .. } => player == HOST && *state == ClientState::Joined,
        }
    }

    /// A client's session is over: `Leave(HOST, reason)`, and the connection is closed.
    fn end(&mut self, reason: String, out: &mut Vec<Event>) {
        out.push(Event::Leave(HOST, reason));
        self.close();
    }

    /// Closes every connection (also done on drop). Peers see `Leave(.., "closed")`.
    pub fn close(&mut self) {
        self.close_as("closed");
    }

    /// [`Net::close`] of a host whose session must not go on with another player.
    pub fn finish(&mut self) {
        self.close_as(if self.is_host() { ENDED } else { "closed" });
    }

    fn close_as(&mut self, reason: &str) {
        if self.closed {
            return;
        }
        self.closed = true;
        for p in self.transport.peers() {
            self.transport.disconnect(p, reason);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(router) = self.router.take() {
            router.close(ROUTER_GOODBYE);
        }
        match &mut self.side {
            Side::Host { players, links, .. } => {
                players.clear();
                links.clear();
            }
            Side::Client { backlog, .. } => *backlog = Backlog::default(),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

impl Succession {
    /// How long a client looks for the host it lost.
    fn patience(&self, meeting: bool) -> Duration {
        match self.trying {
            Some(_) => HEIR_WAIT,
            None if self.heirs.is_empty() => RECONNECT,
            None if meeting => GIVE_UP_MEETING,
            None => GIVE_UP,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn key_of(t: &dyn Transport) -> Option<String> {
    t.host_key().map(|k| k.to_string())
}

#[cfg(target_arch = "wasm32")]
fn key_of(_: &dyn Transport) -> Option<String> {
    None
}

/// `(name, data)` of a `msg` packet.
fn parse_message(bytes: &[u8]) -> Option<(String, Value)> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let name = v.get("n")?.as_str().filter(|n| check_name(n).is_ok())?.to_string();
    (v.get("t")?.as_str()? == "msg").then(|| (name, v.get("d").cloned().unwrap_or(Value::Null)))
}

impl std::fmt::Debug for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Net").field("id", &self.id).field("is_host", &self.is_host()).field("port", &self.port).finish()
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        self.close();
    }
}
