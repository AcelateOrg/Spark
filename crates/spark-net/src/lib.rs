//! Named messages between a host and its clients (ADR 0008), on a swappable transport (ADR 0009).
//!
//! One game hosts ([`Net::host`]), others join ([`Net::join`]). Every message has a name and JSON data and travels on a
//! [`Channel`]. Nothing runs in the background: the game calls [`Net::poll`] once per frame, which reads the network,
//! resends what was lost and returns what happened, so handlers run on the game thread in arrival order.
//!
//! Layers: [`transport`] moves packets ([`udp::Udp`] by default, [`transport::Loopback`] in tests); this module is the
//! session: handshake (game name, protocol, password), player numbers that survive a reconnect, the host's tick clock,
//! limits, and the messages.
#![forbid(unsafe_code)]

mod lab;
pub mod transport;
pub mod udp;

pub use lab::NetLab;

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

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
/// Reliable messages kept for a peer whose link is lost, until it is back (more: it leaves with `"too slow"`).
const MAX_BACKLOG_BYTES: usize = 1 << 20;
/// Limit catch-up work per peer and poll, leaving room for new traffic.
const BACKLOG_BURST: usize = 64;
/// How often the host tells its clients its tick.
const CLOCK_EVERY: Duration = Duration::from_millis(250);
/// Most players a host accepts.
pub const MAX_PLAYERS: u32 = 64;
/// Player number of the host.
pub const HOST: u32 = 1;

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
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// 0 = any free port (see [`Net::port`]).
    pub port: u16,
    pub max_players: u32,
    /// Listen on every address (other machines can join); otherwise 127.0.0.1 only.
    pub public: bool,
    /// Name of the game: a client of another game is refused.
    pub game: String,
    pub password: Option<String>,
}

/// To whom [`Net::send`] sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Host: every client. Client: the host.
    All,
    Peer(u32),
}

/// A new transport to the host, for a client that reconnects.
pub type Dial = Box<dyn FnMut() -> Result<(Box<dyn Transport>, PeerId), String> + Send>;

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
}

enum Side {
    Host {
        game: String,
        password: Option<String>,
        max_players: u32,
        /// Connections that have not said hello yet.
        pending: BTreeMap<PeerId, Instant>,
        players: BTreeMap<u32, Player>,
        next_player: u32,
        last_clock: Option<Instant>,
    },
    Client {
        server: PeerId,
        hello: Value,
        state: ClientState,
        started: Instant,
        token: Option<u64>,
        dial: Option<Dial>,
        lost_since: Option<Instant>,
        backlog: Backlog,
        clock: Option<ClientClock>,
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
    /// Connections that were refused: closed a second later, when the refusal had time to arrive.
    refused: Vec<(PeerId, Instant)>,
    /// The host's tick (set by the game every fixed step) and its rate.
    tick: u64,
    tick_rate: f64,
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

/// A token a player shows to come back after a lost link.
fn token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.finish() | 1
}

impl Net {
    /// Starts hosting on UDP. The host is player [`HOST`]; clients get 2, 3, ...
    pub fn host(cfg: HostConfig) -> Result<Self, String> {
        if cfg.max_players == 0 || cfg.max_players > MAX_PLAYERS {
            return Err(format!("max_players must be 1 to {MAX_PLAYERS}, got {}", cfg.max_players));
        }
        let ip = if cfg.public { "0.0.0.0" } else { "127.0.0.1" };
        // The transport accepts more than the game: a full game can still answer "full", and players coming back
        // after a lost link need their slot.
        let udp = udp::Udp::host(&format!("{ip}:{}", cfg.port), cfg.max_players as usize * 2 + 4).map_err(|e| e.to_string())?;
        let port = udp.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
        Self::host_on(Box::new(udp), cfg, port)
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
                next_player: HOST + 1,
                last_clock: None,
            },
            id: HOST,
            port,
            closed: false,
            counted: BTreeMap::new(),
            left: Vec::new(),
            refused: Vec::new(),
            tick: 0,
            tick_rate: 60.0,
        })
    }

    /// Starts joining the host at `addr` (`"192.168.1.5:7777"`) over UDP. Returns at once; [`Net::poll`] reports
    /// `Join(HOST)` when the host welcomed this client, or `Leave(HOST, reason)` when it refused or did not answer
    /// within 5 s. A link that times out later is dialed again for [`RECONNECT`].
    pub fn join(addr: &str, game: &str, password: Option<&str>) -> Result<Self, String> {
        let udp = udp::Udp::connect(addr).map_err(|e| e.to_string())?;
        let port = addr.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(0);
        let again = addr.to_string();
        let dial: Dial = Box::new(move || {
            let t: Box<dyn Transport> = Box::new(udp::Udp::connect(&again).map_err(|e| e.to_string())?);
            Ok((t, udp::SERVER))
        });
        Ok(Self::join_on(Box::new(udp), udp::SERVER, game, password, port, Some(dial)))
    }

    /// Joining over any transport; `server` is the host's id on that transport, `dial` makes a new link after a loss
    /// (`None`: a lost link ends the session).
    pub fn join_on(
        transport: Box<dyn Transport>,
        server: PeerId,
        game: &str,
        password: Option<&str>,
        port: u16,
        dial: Option<Dial>,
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
            },
            id: 0,
            port,
            closed: false,
            counted: BTreeMap::new(),
            left: Vec::new(),
            refused: Vec::new(),
            tick: 0,
            tick_rate: 60.0,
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
        self.tick = tick;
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
        let peers = self.peers();
        let ids: Vec<u32> = match to {
            Target::All => peers,
            Target::Peer(p) if !self.is_host() && p != HOST => {
                return Err(format!("a client sends to the host only (player {HOST}), not to player {p}; the host can pass it on"));
            }
            Target::Peer(p) if peers.contains(&p) => vec![p],
            Target::Peer(p) => return Err(format!("no player {p} (players: {peers:?})")),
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

    /// Disconnects one client (host only); it hears `"kicked"`.
    pub fn kick(&mut self, player: u32) -> Result<(), String> {
        if !self.is_host() {
            return Err("only the host can kick".into());
        }
        if !self.peers().contains(&player) {
            return Err(format!("no player {player}"));
        }
        self.drop_player(player, "kicked");
        Ok(())
    }

    /// Host: removes a player, closes its link and reports `Leave` from the next poll.
    fn drop_player(&mut self, player: u32, reason: &str) {
        let Side::Host { players, .. } = &mut self.side else { return };
        if let Some(p) = players.remove(&player) {
            if let Some(link) = p.link {
                self.transport.disconnect(link, reason);
            }
            self.left.push((player, reason.to_string()));
        }
    }

    /// The player of a connection (host).
    fn player_of(&self, link: PeerId) -> Option<u32> {
        match &self.side {
            Side::Host { players, .. } => players.iter().find(|(_, p)| p.link == Some(link)).map(|(id, _)| *id),
            Side::Client { .. } => None,
        }
    }

    /// Everything that happened since the last call, in order.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out: Vec<Event> = self.left.drain(..).map(|(p, r)| Event::Leave(p, r)).collect();
        if self.closed {
            return out;
        }
        // A delayed welcome must not revive an expired session just because polling
        // was paused. Retrying an overlapping connection never extends this deadline.
        if let Side::Client { lost_since: Some(since), .. } = &self.side
            && self.transport.now().duration_since(*since) > RECONNECT
        {
            self.end("timeout".into(), &mut out);
            return out;
        }
        let mut events = Vec::new();
        self.transport.poll(&mut events);
        self.counted.clear();
        for e in events {
            if self.is_host() {
                self.host_event(e, &mut out);
            } else if matches!(self.side, Side::Client { state: ClientState::Redial(_), .. }) {
                break;
            } else {
                self.client_event(e, &mut out);
            }
            if self.closed {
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
                if let Side::Host { pending, .. } = &mut self.side {
                    pending.insert(link, self.transport.now());
                }
            }
            TransportEvent::Disconnected(link, reason) => {
                if let Side::Host { pending, .. } = &mut self.side {
                    pending.remove(&link);
                }
                let Some(player) = self.player_of(link) else { return };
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
        let Side::Host { pending, players, last_clock, .. } = &mut self.side else { return };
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
        let clock = encode(&json!({ "t": "clock", "tick": self.tick, "rate": self.tick_rate }));
        for link in links {
            let _ = self.transport.send(link, Channel::Sequenced, &clock);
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
        let Side::Host { game, password, max_players, pending, players, next_player, .. } = &mut self.side else { return };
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
        let welcome = json!({ "t": "welcome", "id": id, "token": token, "tick": tick, "rate": rate });
        // Never announce a join or release queued messages ahead of a refused welcome.
        if self.transport.send(link, Channel::Reliable, &encode(&welcome)).is_err() {
            self.transport.disconnect(link, "timeout");
            return;
        }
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
                entry.insert(Player { link: Some(link), owner_epochs, token, lost_since: None, backlog: Backlog::default() });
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
        let Side::Client { server, state, token, lost_since, backlog, clock, .. } = &mut self.side else { return };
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
        match dial() {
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
            ClientState::Joining { .. } if now.duration_since(*started) > HANDSHAKE => {
                self.end("the host did not answer (is a Spark game hosting there?)".into(), out);
            }
            ClientState::Redial(at) if *at <= now => self.redial(out),
            _ => {}
        }
    }

    /// A client's session is over: `Leave(HOST, reason)`, and the connection is closed.
    fn end(&mut self, reason: String, out: &mut Vec<Event>) {
        out.push(Event::Leave(HOST, reason));
        self.close();
    }

    /// Closes every connection (also done on drop). Peers see `Leave(.., "closed")`.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        for p in self.transport.peers() {
            self.transport.disconnect(p, "closed");
        }
        match &mut self.side {
            Side::Host { players, .. } => players.clear(),
            Side::Client { backlog, .. } => *backlog = Backlog::default(),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{Loopback, LoopbackNet};

    /// Simulate a transport that can accept just two reliable packets per poll.
    struct Limited {
        inner: Loopback,
        remaining: usize,
    }

    fn limited(inner: Loopback) -> Box<dyn Transport> {
        Box::new(Limited { inner, remaining: 2 })
    }

    impl Transport for Limited {
        fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
            if channel == Channel::Reliable {
                if self.remaining == 0 {
                    return Err(NetError::TooSlow { messages: 2, bytes: 0 });
                }
                self.remaining -= 1;
            }
            self.inner.send(peer, channel, bytes)
        }

        fn poll(&mut self, out: &mut Vec<TransportEvent>) {
            self.remaining = 2;
            self.inner.poll(out);
        }

        fn disconnect(&mut self, peer: PeerId, reason: &str) {
            self.inner.disconnect(peer, reason);
        }

        fn stats(&self, peer: PeerId) -> Option<LinkStats> {
            self.inner.stats(peer)
        }

        fn peers(&self) -> Vec<PeerId> {
            self.inner.peers()
        }
    }

    #[test]
    fn old_and_new_owners_can_share_a_session() {
        let lab = NetLab::new(LinkConditioner::default());
        let mut host = lab.host(HostConfig { port: 7777, max_players: 2, public: false, game: "test".into(), password: None }).unwrap();
        let mut current = lab.join("7777", "test", None).unwrap();
        let mut legacy = lab.join("7777", "test", None).unwrap();
        let Side::Client { hello, .. } = &mut legacy.side else { unreachable!() };
        hello.as_object_mut().unwrap().remove("owner_epochs");
        current.poll();
        assert_eq!(host.poll(), [Event::Join(2)]);
        legacy.poll();
        assert_eq!(host.poll(), [Event::Join(3)]);
        assert!(host.supports_owner_epochs(2));
        assert!(!host.supports_owner_epochs(3));
    }

    #[test]
    fn a_late_clock_corrects_the_client_without_rewinding_or_accumulating_drift() {
        let lab = NetLab::new(LinkConditioner::default());
        lab.pause_clock();
        let cfg = HostConfig { port: 7777, max_players: 1, public: false, game: "test".into(), password: None };
        let mut host = lab.host(cfg).unwrap();
        let mut client = lab.join("7777", "test", None).unwrap();
        host.set_tick(30, 60.0);
        assert!(client.poll().is_empty());
        assert_eq!(host.poll(), [Event::Join(2)]);
        assert_eq!(client.poll(), [Event::Join(HOST)]);

        lab.advance(CLOCK_EVERY);
        host.set_tick(45, 60.0);
        assert!(host.poll().is_empty());
        // Three extra ticks of delivery delay, not reflected in the RTT.
        lab.advance(Duration::from_millis(50));
        let before = client.tick();
        assert!((before - 48.0).abs() < 1e-6);
        assert!(client.poll().is_empty());
        assert!(client.tick() >= before);
        lab.advance(CLOCK_EVERY / 2);
        assert!((client.tick() - 54.0).abs() < 1e-6);
        lab.advance(CLOCK_EVERY / 2);
        assert!((client.tick() - 60.0).abs() < 1e-6);

        // A prompt sample is ahead again. Its correction also converges, without a jump.
        host.set_tick(63, 60.0);
        assert!(host.poll().is_empty() && client.poll().is_empty());
        assert!((client.tick() - 60.0).abs() < 1e-6);
        lab.advance(CLOCK_EVERY);
        assert!((client.tick() - 78.0).abs() < 1e-6);
    }

    #[test]
    fn lab_clock_drives_join_deadlines_sync_tick_reset_and_reconnect() {
        let lab = NetLab::new(LinkConditioner::default());
        lab.pause_clock();
        let mut missing = lab.join("7777", "test", None).unwrap();
        lab.advance(HANDSHAKE - Duration::from_millis(1));
        assert!(missing.poll().is_empty() && missing.is_joining());
        lab.advance(Duration::from_millis(2));
        assert!(matches!(missing.poll().as_slice(), [Event::Leave(HOST, why)] if why.contains("did not answer")));
        assert!(missing.is_closed() && missing.poll().is_empty());

        let cfg = HostConfig { port: 7777, max_players: 1, public: false, game: "test".into(), password: None };
        let mut host = lab.host(cfg).unwrap();
        let mut client = lab.join("7777", "test", None).unwrap();
        host.set_tick(42, 60.0);
        assert!(client.poll().is_empty());
        assert_eq!(host.poll(), [Event::Join(2)]);
        assert_eq!(client.poll(), [Event::Join(HOST)]);
        lab.advance(Duration::from_millis(100));
        lab.pause_clock(); // already virtual: must not rewind the session
        assert!((client.tick() - 48.0).abs() < 1e-6);
        host.set_tick(0, 30.0);
        lab.advance(CLOCK_EVERY);
        assert!(host.poll().is_empty() && client.poll().is_empty());
        assert!(client.tick().abs() < 1e-6);
        lab.advance(Duration::from_millis(100));
        assert!((client.tick() - 3.0).abs() < 1e-6);

        let cut = |host: &mut Net, client: &mut Net| {
            lab.loopback().cut(client.transport.peers()[0], host.transport.peers()[0], "timeout");
            assert!(host.poll().is_empty() && client.poll().is_empty());
            assert!(client.is_reconnecting());
        };
        cut(&mut host, &mut client);
        lab.advance(Duration::from_secs(1));
        assert!(client.poll().is_empty() && host.poll().is_empty() && client.poll().is_empty());
        assert!(!client.is_reconnecting());
        assert_eq!(client.id(), 2);

        cut(&mut host, &mut client);
        assert!(client.poll().is_empty()); // resume queued, but not processed before the deadline
        lab.advance(RECONNECT + Duration::from_millis(1));
        assert_eq!(host.poll(), [Event::Leave(2, "timeout".into())]);
        assert_eq!(client.poll(), [Event::Leave(HOST, "timeout".into())]);
        assert!(host.peers().is_empty() && client.is_closed());
    }

    #[test]
    fn an_early_resume_waits_for_the_old_link_and_keeps_one_player_and_one_queue() {
        let lab = NetLab::new(LinkConditioner::default());
        lab.pause_clock();
        let cfg = HostConfig { port: 7777, max_players: 1, public: false, game: "test".into(), password: None };
        let mut host = lab.host(cfg).unwrap();
        let mut client = lab.join("7777", "test", None).unwrap();
        assert!(client.poll().is_empty());
        assert_eq!(host.poll(), [Event::Join(2)]);
        assert_eq!(client.poll(), [Event::Join(HOST)]);

        // Delay just the host's normal loss notification. Its session still sees
        // the first link while the client is already trying to reconnect.
        let old = host.transport.peers()[0];
        lab.loopback().cut(client.transport.peers()[0], old, "timeout");
        let mut delayed = Vec::new();
        host.transport.poll(&mut delayed);
        assert_eq!(delayed, [TransportEvent::Disconnected(old, "timeout".into())]);
        assert!(client.poll().is_empty());
        client.send(Target::All, "score", &json!(5), Channel::Reliable).unwrap();
        assert!(client.poll().is_empty()); // resume request
        assert!(host.poll().is_empty()); // temporary overlap, not a second join
        assert!(client.poll().is_empty()); // back off, keep the same session
        assert!(client.is_reconnecting() && host.transport.peers().is_empty());
        assert_eq!(host.peers(), [2]);

        let mut events = Vec::new();
        host.host_event(delayed.remove(0), &mut events);
        assert!(events.is_empty());
        host.send(Target::All, "level", &json!(3), Channel::Reliable).unwrap();
        lab.advance(REDIAL_DELAY);
        assert!(client.poll().is_empty()); // dial again
        assert!(client.poll().is_empty()); // resume request
        assert!(host.poll().is_empty()); // accepted, no Join event
        let message = |from, name: &str, data| Event::Message { from, name: name.into(), data, channel: Channel::Reliable };
        assert_eq!(client.poll(), [message(HOST, "level", json!(3))]);
        assert_eq!(host.poll(), [message(2, "score", json!(5))]);
        assert!(!client.is_reconnecting() && client.id() == 2);
        assert_eq!(host.peers(), [2]);
        assert!(host.poll().is_empty() && client.poll().is_empty());
    }

    #[test]
    fn rejected_reliable_sends_do_not_consume_backlog_space() {
        let lab = LoopbackNet::new(LinkConditioner::default());
        let data = Value::String("x".repeat(MAX_MESSAGE - 128));
        for state in [ClientState::Joined, ClientState::Redial(Instant::now()), ClientState::Resuming { said_hello: true }] {
            let mut client = Net::join_on(Box::new(lab.endpoint()), PeerId::MAX, "test", None, 0, None);
            let Side::Client { state: current, .. } = &mut client.side else { unreachable!() };
            *current = state;
            let queued = |net: &Net| {
                let Side::Client { backlog, .. } = &net.side else { unreachable!() };
                (backlog.queue.len(), backlog.bytes)
            };
            for _ in 0..MAX_BACKLOG_BYTES / MAX_MESSAGE {
                client.send(Target::All, "save", &data, Channel::Reliable).unwrap();
            }
            let accepted = queued(&client);
            assert!(accepted.1 <= MAX_BACKLOG_BYTES);
            for _ in 0..3 {
                assert!(client.send(Target::All, "save", &data, Channel::Reliable).is_err());
                assert_eq!(queued(&client), accepted);
            }
            client.close();
            assert_eq!(queued(&client), (0, 0));
        }
    }

    #[test]
    fn reconnect_retries_only_the_unsent_tail_in_order_on_both_sides() {
        let lab = LoopbackNet::new(LinkConditioner::default());
        lab.pause_clock();
        let server = lab.endpoint();
        let server_id = server.id();
        let cfg = HostConfig { port: 0, max_players: 1, public: false, game: "test".into(), password: None };
        let mut host = Net::host_on(limited(server), cfg, 0).unwrap();
        let network = lab.clone();
        let mut attempts = 0;
        let mut dial: Dial = Box::new(move || {
            attempts += 1;
            if attempts == 2 {
                return Err("temporary transport failure".into());
            }
            let endpoint = network.endpoint();
            network.connect_ids(server_id, endpoint.id());
            Ok((limited(endpoint), server_id))
        });
        let (first, server) = dial().unwrap();
        let mut client = Net::join_on(first, server, "test", None, 0, Some(dial));
        assert!(client.poll().is_empty());
        assert_eq!(host.poll(), [Event::Join(2)]);
        assert_eq!(client.poll(), [Event::Join(HOST)]);
        lab.cut(server, host.transport.peers()[0], "timeout");

        let send = |net: &mut Net, value: u32| net.send(Target::All, "step", &json!(value), Channel::Reliable).unwrap();
        // The link is gone before either poll reports it.
        // A reliable correction can be the first message after the link fails.
        host.send_raw(2, b"before poll", Channel::Reliable).unwrap();
        send(&mut host, 0);
        send(&mut client, 0);
        assert!(host.poll().is_empty());
        assert!(client.poll().is_empty());
        assert!(client.is_reconnecting());
        for i in 1..4 {
            send(&mut host, i);
            send(&mut client, i);
        }
        host.send_raw(2, b"correction", Channel::Reliable).unwrap();
        host.send_raw(2, b"stale state", Channel::Unreliable).unwrap();
        client.send_raw(HOST, b"waiting", Channel::Reliable).unwrap();
        // Make the scheduled retry due without sleeping or making a real connection.
        let Side::Client { state: ClientState::Redial(at), .. } = &mut client.side else { panic!("failed dial must schedule a retry") };
        *at = Instant::now();
        assert!(client.poll().is_empty());
        assert!(client.poll().is_empty()); // new link sends hello
        assert!(host.poll().is_empty()); // welcome takes one of the two slots
        let mut to_client = client.poll();
        assert_eq!(to_client.len(), 1);
        assert!(!client.is_reconnecting());
        // New traffic must wait behind the partially drained queues too.
        send(&mut host, 4);
        send(&mut client, 4);
        client.send_raw(HOST, b"last", Channel::Reliable).unwrap();
        let mut to_host = Vec::new();
        for _ in 0..5 {
            to_host.extend(host.poll());
            to_client.extend(client.poll());
        }
        let expected = |from| {
            (0..5).map(|i| Event::Message { from, name: "step".into(), data: json!(i), channel: Channel::Reliable }).collect::<Vec<_>>()
        };
        let mut received = expected(HOST);
        received.insert(0, Event::Raw { from: HOST, bytes: b"before poll".to_vec(), channel: Channel::Reliable });
        received.insert(5, Event::Raw { from: HOST, bytes: b"correction".to_vec(), channel: Channel::Reliable });
        assert_eq!(to_client, received);
        let mut sent = expected(2);
        sent.insert(4, Event::Raw { from: 2, bytes: b"waiting".to_vec(), channel: Channel::Reliable });
        sent.push(Event::Raw { from: 2, bytes: b"last".to_vec(), channel: Channel::Reliable });
        assert_eq!(to_host, sent);
    }
}
