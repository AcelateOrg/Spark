//! The UDP transport (ADR 0009, step G2): three channels over datagrams of at most [`MTU`] bytes.
//!
//! Runs on the thread that calls [`Transport::poll`] (no threads of its own): `poll` reads what arrived, resends what
//! was not acknowledged and sends heartbeats. The game polls once per frame, which is often enough (resend timers are
//! 50 ms and longer).
//!
//! Datagram kinds (first byte), little-endian fields:
//! - `CONNECT` magic "SPKUDP", protocol `u32`, nonce `u64`, the client's fresh key (32), cookie (16), zeros up to
//!   [`GREETING`] bytes - sent every 100 ms until answered
//! - `CHALLENGE` nonce `u64`, cookie (16): the client sends `CONNECT` again with it, which proves its address
//! - `ACCEPT` nonce `u64`, the client's peer id `u32`, the host's fresh key (32), the host's own key (32), signature (64)
//! - `REFUSE` nonce `u64`, reason (UTF-8)
//! - `SEALED` number `u64`, one of the kinds below encrypted, tag (16) - see [`crate::secure`]
//!
//! Inside `SEALED`:
//! - `DATA` channel `u8`, message `u32`, fragment `u16`, fragments `u16`, payload
//! - `ACK` count `u16`, then (message `u32`, fragment `u16`) per entry
//! - `PING` nothing (keeps the link alive)
//! - `BYE` reason (UTF-8)

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use web_time::Instant;

use crate::secure::{COOKIE, Exchange, Greeting, HostKey, Identity, OVERHEAD, PUBLIC, SIGNATURE, Seal, random, same};
use crate::transport::{Channel, LinkConditioner, LinkStats, MAX_PAYLOAD, NetError, PeerId, Transport, TransportEvent};

/// Largest datagram: fits every path MTU of the internet.
pub const MTU: usize = 1200;
const HEADER: usize = 1 + 1 + 4 + 2 + 2;
/// Payload bytes of one fragment.
const FRAGMENT: usize = MTU - HEADER - OVERHEAD;
const MAGIC: &[u8; 6] = b"SPKUDP";
/// Version of the datagram format.
pub const UDP_PROTOCOL: u32 = 2;
/// Size of a `CONNECT`. No answer to it is longer, so a host cannot be used to flood a forged address.
const GREETING: usize = 200;

const CONNECT: u8 = 1;
const ACCEPT: u8 = 2;
const REFUSE: u8 = 3;
const DATA: u8 = 4;
const ACK: u8 = 5;
const PING: u8 = 6;
const BYE: u8 = 7;
const CHALLENGE: u8 = 8;
const SEALED: u8 = 9;

/// Peer id of the host on a client.
pub const SERVER: PeerId = 1;
const HEARTBEAT: Duration = Duration::from_millis(250);
/// No datagram for this long: the peer is gone (`"timeout"`).
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// A cookie is good for one to two of these.
const COOKIE_SLOT: Duration = Duration::from_secs(10);
const CONNECT_EVERY: Duration = Duration::from_millis(100);
const MIN_RTO: Duration = Duration::from_millis(50);
const MAX_RTO: Duration = Duration::from_secs(2);
/// An unreliable message whose fragments do not all arrive within this is dropped.
const PARTIAL_TTL: Duration = Duration::from_secs(1);
/// Reliable bytes in flight at the start; grows on acknowledgements, halves on loss (AIMD).
const START_WINDOW: usize = 64 * 1024;
const MIN_WINDOW: usize = 4 * MTU;
const MAX_WINDOW: usize = 4 * 1024 * 1024;
/// Reliable messages received out of order that wait for the missing ones; more is a misbehaving peer.
const MAX_REORDER: usize = 4096;
/// Bytes held for one peer in `early`, `reliable_parts` and `other_parts`. The message count above alone allowed about
/// 260 MiB per peer (4096 partial messages of `MAX_PAYLOAD`); this is the real limit and the count is a second guard.
const MAX_REASSEMBLY_BYTES: usize = 4 * 1024 * 1024;
/// Datagrams read in one [`Udp::poll`], and as many more for each connection: far above what a host receives in a frame.
const MAX_DATAGRAMS_PER_POLL: usize = 4096;
const DATAGRAMS_PER_PEER: usize = 64;
/// What the system keeps between two polls. Its own 64 KiB hold one frame of a hundred players.
const SOCKET_BUFFER: usize = 4 * 1024 * 1024;
/// Reliable messages waiting for the window: at most this many (the documented "too slow" disconnect)...
const MAX_QUEUE_MESSAGES: usize = 4096;
/// ... and at most this many bytes, counted as they are kept on the wire (fragments with their headers).
const MAX_QUEUE_BYTES: usize = 4 * 1024 * 1024;
/// `CONNECT` datagrams one source may send per [`CONNECT_WINDOW`]; the rest are ignored without an answer (no
/// amplification) and counted in [`Udp::dropped`].
const CONNECT_BURST: u32 = 32;
const CONNECT_WINDOW: Duration = Duration::from_secs(1);
/// Sources the connect limiter remembers. It is capped so that spoofed addresses cannot grow it without bound.
const MAX_CONNECT_SOURCES: usize = 1024;
/// A reliable fragment resent this many times without an acknowledgement: the link is dead.
const MAX_RESENDS: u32 = 30;

/// `a` comes after `b` in wrapping message numbers.
fn newer(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < u32::MAX / 2
}

fn channel_byte(c: Channel) -> u8 {
    match c {
        Channel::Reliable => 0,
        Channel::Unreliable => 1,
        Channel::Sequenced => 2,
    }
}

fn read_u16_le(buf: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(at..at + 2)?.try_into().ok()?))
}
fn read_u32_le(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}
fn read_u64_le(buf: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(buf.get(at..at + 8)?.try_into().ok()?))
}

fn byte_channel(b: u8) -> Option<Channel> {
    match b {
        0 => Some(Channel::Reliable),
        1 => Some(Channel::Unreliable),
        2 => Some(Channel::Sequenced),
        _ => None,
    }
}

struct Unacked {
    datagram: Vec<u8>,
    first_sent: Instant,
    last_sent: Instant,
    resends: u32,
}

/// A message being put together from its fragments.
struct Partial {
    parts: Vec<Option<Vec<u8>>>,
    have: usize,
    /// Bytes of the fragments held here; the reassembly budget counts them.
    bytes: usize,
    since: Instant,
}

impl Partial {
    fn new(count: usize, now: Instant) -> Self {
        Self { parts: vec![None; count], have: 0, bytes: 0, since: now }
    }

    /// Adds a fragment; the whole message when it was the last one. A finished partial holds nothing (`bytes` is 0).
    fn add(&mut self, frag: usize, bytes: &[u8]) -> Option<Vec<u8>> {
        if frag < self.parts.len() && self.parts[frag].is_none() {
            self.parts[frag] = Some(bytes.to_vec());
            self.have += 1;
            self.bytes += bytes.len();
        }
        if self.have == self.parts.len() {
            self.bytes = 0;
            Some(self.parts.iter_mut().flat_map(|p| p.take().unwrap_or_default()).collect())
        } else {
            None
        }
    }
}

struct Conn {
    addr: SocketAddr,
    nonce: u64,
    seal: Seal,
    /// Host: the answer to a repeated `CONNECT`.
    accept: Vec<u8>,
    last_heard: Instant,
    last_sent: Instant,
    /// Next message number per channel.
    next_msg: [u32; 3],
    /// Reliable fragments sent and not acknowledged, by (message, fragment).
    unacked: BTreeMap<(u32, u16), Unacked>,
    /// Reliable messages waiting for the window.
    queue: VecDeque<(u32, Vec<Vec<u8>>)>,
    /// Bytes in `queue`, counted with fragment headers.
    queue_bytes: usize,
    in_flight: usize,
    window: usize,
    /// No further cut of `window` before this: the losses of one round trip are one sign of congestion.
    window_cut_until: Option<Instant>,
    /// Acknowledgements to send.
    acks: Vec<(u32, u16)>,
    /// Next reliable message to hand out, and those that came early.
    next_deliver: u32,
    early: BTreeMap<u32, Vec<u8>>,
    reliable_parts: BTreeMap<u32, Partial>,
    other_parts: BTreeMap<(u8, u32), Partial>,
    /// Bytes held in `early`, `reliable_parts` and `other_parts`.
    reassembly_bytes: usize,
    /// Newest sequenced message handed out.
    newest_sequenced: Option<u32>,
    srtt: Option<Duration>,
    rttvar: Duration,
    sent_packets: u64,
    lost_packets: u64,
    stats: LinkStats,
}

impl Conn {
    fn new(addr: SocketAddr, nonce: u64, seal: Seal, accept: Vec<u8>, now: Instant) -> Self {
        Self {
            addr,
            nonce,
            seal,
            accept,
            last_heard: now,
            last_sent: now,
            next_msg: [0; 3],
            unacked: BTreeMap::new(),
            queue: VecDeque::new(),
            queue_bytes: 0,
            in_flight: 0,
            window: START_WINDOW,
            window_cut_until: None,
            acks: Vec::new(),
            next_deliver: 0,
            early: BTreeMap::new(),
            reliable_parts: BTreeMap::new(),
            other_parts: BTreeMap::new(),
            reassembly_bytes: 0,
            newest_sequenced: None,
            srtt: None,
            rttvar: Duration::ZERO,
            sent_packets: 0,
            lost_packets: 0,
            stats: LinkStats::default(),
        }
    }

    fn rto(&self) -> Duration {
        match self.srtt {
            Some(s) => (s + self.rttvar * 4).clamp(MIN_RTO, MAX_RTO),
            None => Duration::from_millis(250),
        }
    }

    fn sample_rtt(&mut self, rtt: Duration) {
        match self.srtt {
            None => {
                self.srtt = Some(rtt);
                self.rttvar = rtt / 2;
            }
            Some(s) => {
                let diff = s.abs_diff(rtt);
                self.rttvar = (self.rttvar * 3 + diff) / 4;
                self.srtt = Some((s * 7 + rtt) / 8);
            }
        }
        self.stats.rtt = self.srtt.unwrap_or_default();
    }
}

enum Role {
    Host {
        max_peers: usize,
        next_id: PeerId,
        identity: Identity,
        started: Instant,
    },
    Client {
        server: SocketAddr,
        nonce: u64,
        accepted: bool,
        last_try: Instant,
        started: Instant,
        /// Used up by the connection.
        own: Option<Exchange>,
        cookie: [u8; COOKIE],
        pin: Pin,
    },
}

/// A delayed outgoing datagram of the link conditioner.
struct Delayed {
    due: Instant,
    to: SocketAddr,
    bytes: Vec<u8>,
}

/// The key of the host a client accepts. Empty: the first one that answers, which then stays the only one, so a client
/// that lost its link comes back to the same host.
pub type Pin = Arc<Mutex<Option<HostKey>>>;

/// The UDP transport, host or client.
pub struct Udp {
    socket: UdpSocket,
    role: Role,
    conns: BTreeMap<PeerId, Conn>,
    /// The connection of each address.
    addrs: HashMap<SocketAddr, PeerId>,
    events: Vec<TransportEvent>,
    conditioner: Option<(LinkConditioner, u64, Vec<Delayed>)>,
    /// CONNECT datagrams a source has sent in the current window: the cheap flood limiter of [`Udp::on_connect`].
    connect_tries: BTreeMap<SocketAddr, (Instant, u32)>,
    /// What a limit threw away; see [`Udp::dropped`].
    dropped: u64,
}

/// How long a client tries to connect before it gives up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

impl Udp {
    /// Listens on `addr` (`"0.0.0.0:7777"`, `"127.0.0.1:0"`). Clients get peer ids 2, 3, ...
    pub fn host(addr: &str, max_peers: usize) -> Result<Self, NetError> {
        Self::host_as(addr, max_peers, None)
    }

    /// [`Udp::host`] with the secret of the host's key, so clients know the host again after a restart.
    pub fn host_as(addr: &str, max_peers: usize, secret: Option<[u8; 32]>) -> Result<Self, NetError> {
        let socket = UdpSocket::bind(addr).map_err(|e| NetError::Io(format!("cannot listen on {addr}: {e}")))?;
        socket.set_nonblocking(true).map_err(|e| NetError::Io(e.to_string()))?;
        // The system may give less.
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(SOCKET_BUFFER);
        let _ = socket2::SockRef::from(&socket).set_send_buffer_size(SOCKET_BUFFER);
        Ok(Self {
            socket,
            role: Role::Host { max_peers, next_id: SERVER + 1, identity: Identity::new(secret), started: Instant::now() },
            conns: BTreeMap::new(),
            addrs: HashMap::new(),
            events: Vec::new(),
            conditioner: None,
            connect_tries: BTreeMap::new(),
            dropped: 0,
        })
    }

    /// Starts connecting to a host; `Connected(SERVER)` comes from `poll` when it answered, `Disconnected` when it
    /// refused or did not answer within [`CONNECT_TIMEOUT`].
    pub fn connect(addr: &str) -> Result<Self, NetError> {
        Self::connect_to(addr, Pin::default())
    }

    /// [`Udp::connect`] to the host with the key in `pin` only.
    pub fn connect_to(addr: &str, pin: Pin) -> Result<Self, NetError> {
        let server = addr
            .to_socket_addrs()
            .map_err(|e| NetError::Io(format!("'{addr}': {e} (expected host:port)")))?
            .next()
            .ok_or_else(|| NetError::Io(format!("'{addr}' has no address")))?;
        // A local match should not expose the client's ephemeral port on other interfaces.
        let local = match (server.is_ipv4(), server.ip().is_loopback()) {
            (true, true) => "127.0.0.1:0",
            (false, true) => "[::1]:0",
            (true, false) => "0.0.0.0:0",
            (false, false) => "[::]:0",
        };
        let socket = UdpSocket::bind(local).map_err(|e| NetError::Io(e.to_string()))?;
        socket.set_nonblocking(true).map_err(|e| NetError::Io(e.to_string()))?;
        let now = Instant::now();
        let mut udp = Self {
            socket,
            role: Role::Client {
                server,
                nonce: u64::from_le_bytes(random()),
                accepted: false,
                last_try: now.checked_sub(CONNECT_EVERY).unwrap_or(now),
                started: now,
                own: Some(Exchange::start()),
                cookie: [0; COOKIE],
                pin,
            },
            conns: BTreeMap::new(),
            addrs: HashMap::new(),
            events: Vec::new(),
            conditioner: None,
            connect_tries: BTreeMap::new(),
            dropped: 0,
        };
        udp.try_connect(now);
        Ok(udp)
    }

    /// Makes the outgoing datagrams suffer (tests): every datagram, also acknowledgements and handshakes, is lost,
    /// delayed or duplicated as configured. The reliable channel must still deliver everything in order.
    pub fn with_conditioner(mut self, c: LinkConditioner) -> Self {
        self.conditioner = Some((c, c.seed.max(1), Vec::new()));
        self
    }

    /// The address the socket is bound to (the port of a host started on port 0).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.socket.local_addr().ok()
    }

    /// The key of this host, or of the host this client is connected to.
    pub fn host_key(&self) -> Option<HostKey> {
        match &self.role {
            Role::Host { identity, .. } => Some(identity.key()),
            Role::Client { pin, .. } => *pin.lock().unwrap_or_else(|e| e.into_inner()),
        }
    }

    /// Datagrams, messages and peers this transport threw away because of a limit: an ignored `CONNECT` flood, a
    /// fragment over the reassembly budget, or a game sending reliable messages faster than the peer reads them.
    /// Monotonic for the life of the transport; log it or report it next to [`LinkStats`].
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The cheap per-source `CONNECT` limiter: [`CONNECT_BURST`] datagrams per [`CONNECT_WINDOW`]. The table is capped
    /// at [`MAX_CONNECT_SOURCES`], so spoofed source addresses cannot grow it; when it is full the oldest source is
    /// forgotten (its next `CONNECT` starts a fresh window).
    fn connect_allowed(&mut self, from: SocketAddr, now: Instant) -> bool {
        if let Some((since, count)) = self.connect_tries.get_mut(&from) {
            if now.duration_since(*since) >= CONNECT_WINDOW {
                *since = now;
                *count = 0;
            }
            if *count >= CONNECT_BURST {
                return false;
            }
            *count += 1;
            return true;
        }
        if self.connect_tries.len() >= MAX_CONNECT_SOURCES {
            self.connect_tries.retain(|_, (since, _)| now.duration_since(*since) < CONNECT_WINDOW);
            if self.connect_tries.len() >= MAX_CONNECT_SOURCES
                && let Some(oldest) = self.connect_tries.iter().min_by_key(|(_, (since, _))| *since).map(|(addr, _)| *addr)
            {
                self.connect_tries.remove(&oldest);
            }
        }
        self.connect_tries.insert(from, (now, 1));
        true
    }

    fn raw_send(&mut self, to: SocketAddr, bytes: &[u8]) {
        if let Some((c, rng, delayed)) = &mut self.conditioner {
            let mut next = || {
                *rng ^= *rng >> 12;
                *rng ^= *rng << 25;
                *rng ^= *rng >> 27;
                ((rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
            };
            if next() < c.loss {
                return;
            }
            let copies = if next() < c.duplicate { 2 } else { 1 };
            for _ in 0..copies {
                let due = Instant::now() + c.latency + c.jitter.mul_f32(next());
                delayed.push(Delayed { due, to, bytes: bytes.to_vec() });
            }
            return;
        }
        let _ = self.socket.send_to(bytes, to);
    }

    fn flush_delayed(&mut self, now: Instant, closing: Option<SocketAddr>) {
        let Some((_, _, delayed)) = &mut self.conditioner else { return };
        let mut due = Vec::new();
        let mut i = 0;
        while i < delayed.len() {
            if delayed[i].due <= now || Some(delayed[i].to) == closing {
                due.push(delayed.swap_remove(i));
            } else {
                i += 1;
            }
        }
        due.sort_by_key(|d| d.due);
        for d in due {
            let _ = self.socket.send_to(&d.bytes, d.to);
        }
    }

    fn try_connect(&mut self, now: Instant) {
        let Role::Client { server, nonce, accepted: false, last_try, own: Some(own), cookie, .. } = &mut self.role else { return };
        if now.duration_since(*last_try) < CONNECT_EVERY {
            return;
        }
        *last_try = now;
        let mut d = vec![CONNECT];
        d.extend_from_slice(MAGIC);
        d.extend_from_slice(&UDP_PROTOCOL.to_le_bytes());
        d.extend_from_slice(&nonce.to_le_bytes());
        d.extend_from_slice(&own.public);
        d.extend_from_slice(cookie);
        d.resize(GREETING, 0);
        let to = *server;
        self.raw_send(to, &d);
    }

    /// Drops a connection; false when there was none.
    fn forget(&mut self, peer: PeerId) -> bool {
        let Some(c) = self.conns.remove(&peer) else { return false };
        self.addrs.remove(&c.addr);
        true
    }

    fn peer_of(&self, addr: SocketAddr) -> Option<PeerId> {
        self.addrs.get(&addr).copied()
    }

    fn send_datagram(&mut self, peer: PeerId, d: &[u8], now: Instant) {
        let Some(c) = self.conns.get_mut(&peer) else { return };
        let d = c.seal.seal(SEALED, d);
        c.last_sent = now;
        c.stats.bytes_sent += d.len() as u64;
        let addr = c.addr;
        self.raw_send(addr, &d);
    }

    fn fragments(channel: Channel, msg: u32, bytes: &[u8]) -> Vec<Vec<u8>> {
        let count = bytes.len().div_ceil(FRAGMENT).max(1);
        (0..count)
            .map(|i| {
                let part = &bytes[(i * FRAGMENT).min(bytes.len())..((i + 1) * FRAGMENT).min(bytes.len())];
                let mut d = Vec::with_capacity(HEADER + part.len());
                d.push(DATA);
                d.push(channel_byte(channel));
                d.extend_from_slice(&msg.to_le_bytes());
                d.extend_from_slice(&(i as u16).to_le_bytes());
                d.extend_from_slice(&(count as u16).to_le_bytes());
                d.extend_from_slice(part);
                d
            })
            .collect()
    }

    /// Sends queued reliable messages while the window has room.
    fn pump_window(&mut self, peer: PeerId, now: Instant) {
        let mut out = Vec::new();
        if let Some(c) = self.conns.get_mut(&peer) {
            while let Some((_, frags)) = c.queue.front() {
                let size: usize = frags.iter().map(Vec::len).sum();
                if c.in_flight > 0 && c.in_flight + size > c.window {
                    break;
                }
                let Some((msg, frags)) = c.queue.pop_front() else { break };
                c.queue_bytes = c.queue_bytes.saturating_sub(size);
                c.in_flight += size;
                for (i, d) in frags.into_iter().enumerate() {
                    c.unacked.insert((msg, i as u16), Unacked { datagram: d.clone(), first_sent: now, last_sent: now, resends: 0 });
                    c.sent_packets += 1;
                    out.push(d);
                }
            }
        }
        for d in out {
            self.send_datagram(peer, &d, now);
        }
    }

    fn handle(&mut self, from: SocketAddr, d: &[u8], now: Instant) {
        let Some((&kind, rest)) = d.split_first() else { return };
        match kind {
            CONNECT => self.on_connect(from, rest, now),
            CHALLENGE => self.on_challenge(from, rest, now),
            ACCEPT | REFUSE => self.on_answer(kind, from, rest, now),
            SEALED => {
                let Some(peer) = self.peer_of(from) else { return };
                let Some(c) = self.conns.get_mut(&peer) else { return };
                // Only the peer itself can keep its connection alive, send in it or end it.
                let Some(plain) = c.seal.open(d) else { return };
                c.last_heard = now;
                c.stats.bytes_received += d.len() as u64;
                let Some((&kind, rest)) = plain.split_first() else { return };
                match kind {
                    DATA => self.on_data(peer, rest, now),
                    ACK => self.on_ack(peer, rest, now),
                    BYE => {
                        let reason = String::from_utf8_lossy(rest).into_owned();
                        self.forget(peer);
                        self.events.push(TransportEvent::Disconnected(peer, if reason.is_empty() { "closed".into() } else { reason }));
                    }
                    _ => {} // PING, unknown
                }
            }
            _ => {}
        }
    }

    fn on_connect(&mut self, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Host { max_peers, started, .. } = &self.role else { return };
        let (max_peers, slot) = (*max_peers, now.duration_since(*started).as_secs() / COOKIE_SLOT.as_secs());
        if rest.len() < 6 + 4 + 8 || &rest[..6] != MAGIC {
            return;
        }
        let (Some(proto), Some(nonce)) = (read_u32_le(rest, 6), read_u64_le(rest, 10)) else {
            return;
        };
        // A scanner reconnecting every 100 ms is normal; a flood of CONNECTs is not. Ignored without an answer, so the
        // host cannot be used for amplification.
        if !self.connect_allowed(from, now) {
            self.dropped += 1;
            return;
        }
        let answer = |kind: u8, tail: &[u8]| {
            let mut d = vec![kind];
            d.extend_from_slice(&nonce.to_le_bytes());
            d.extend_from_slice(tail);
            d
        };
        if proto != UDP_PROTOCOL {
            let d = answer(REFUSE, format!("protocol {proto}, not {UDP_PROTOCOL}").as_bytes());
            self.raw_send(from, &d);
            return;
        }
        let key: Option<[u8; PUBLIC]> = rest.get(18..18 + PUBLIC).and_then(|b| b.try_into().ok());
        let (Some(client), Some(cookie)) = (key, rest.get(18 + PUBLIC..18 + PUBLIC + COOKIE)) else { return };
        if rest.len() + 1 < GREETING {
            return;
        }
        // Nothing is kept about a client, and no key is made for it, before it showed that it reads what is sent to this
        // address: a forged sender costs one cookie.
        let Role::Host { identity, .. } = &self.role else { return };
        let good = [Some(slot), slot.checked_sub(1)].into_iter().flatten();
        if !good.into_iter().any(|slot| same(&identity.cookie(from, nonce, &client, slot), cookie)) {
            let d = answer(CHALLENGE, &identity.cookie(from, nonce, &client, slot));
            self.raw_send(from, &d);
            return;
        }
        // A repeated CONNECT (the ACCEPT was lost) gets the same answer.
        let known = self.peer_of(from).and_then(|p| self.conns.get(&p));
        if let Some(d) = known.filter(|c| c.nonce == nonce).map(|c| c.accept.clone()) {
            self.raw_send(from, &d);
            return;
        }
        // A restarted client takes over its own old place, so a full host still has room for it.
        if self.conns.len() >= max_peers && self.peer_of(from).is_none() {
            let d = answer(REFUSE, b"full");
            self.raw_send(from, &d);
            return;
        }
        // The same address with a new nonce: the old connection is a client that restarted.
        if let Some(old) = self.peer_of(from) {
            self.forget(old);
            self.events.push(TransportEvent::Disconnected(old, "reconnected".into()));
        }
        let Role::Host { next_id, identity, .. } = &mut self.role else { return };
        let id = *next_id;
        let greeting = Greeting { protocol: UDP_PROTOCOL, nonce, peer: id, client, host: identity.key() };
        let Some((fresh, sign, seal)) = identity.accept(&greeting) else { return };
        *next_id += 1;
        let mut tail = id.to_le_bytes().to_vec();
        tail.extend_from_slice(&fresh);
        tail.extend_from_slice(&greeting.host.0);
        tail.extend_from_slice(&sign);
        let d = answer(ACCEPT, &tail);
        self.addrs.insert(from, id);
        self.conns.insert(id, Conn::new(from, nonce, seal, d.clone(), now));
        self.events.push(TransportEvent::Connected(id));
        self.raw_send(from, &d);
    }

    fn on_challenge(&mut self, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Client { server, nonce, accepted: false, last_try, cookie, .. } = &mut self.role else { return };
        let Some(new) = rest.get(8..8 + COOKIE) else { return };
        // The same cookie again answers an older CONNECT: the next one is on its way.
        if from != *server || read_u64_le(rest, 0) != Some(*nonce) || new == cookie {
            return;
        }
        cookie.copy_from_slice(new);
        *last_try = now.checked_sub(CONNECT_EVERY).unwrap_or(now);
        self.try_connect(now);
    }

    fn on_answer(&mut self, kind: u8, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Client { server, nonce, accepted, own, pin, .. } = &mut self.role else { return };
        if from != *server || *accepted || read_u64_le(rest, 0) != Some(*nonce) {
            return;
        }
        if kind == REFUSE {
            let reason = String::from_utf8_lossy(&rest[8..]).into_owned();
            *accepted = true; // no more tries
            self.events.push(TransportEvent::Disconnected(SERVER, format!("refused: {reason}")));
            return;
        }
        let part = |at: usize| -> Option<[u8; PUBLIC]> { rest.get(at..at + PUBLIC)?.try_into().ok() };
        let (Some(peer), Some(fresh), Some(host)) = (read_u32_le(rest, 8), part(12), part(12 + PUBLIC)) else { return };
        let Some(sign) = rest.get(12 + 2 * PUBLIC..12 + 2 * PUBLIC + SIGNATURE) else { return };
        let Some(client) = own.as_ref().map(|own| own.public) else { return };
        let greeting = Greeting { protocol: UDP_PROTOCOL, nonce: *nonce, peer, client, host: HostKey(host) };
        if !greeting.verify(&fresh, sign) {
            return;
        }
        {
            let mut pin = pin.lock().unwrap_or_else(|e| e.into_inner());
            if *pin.get_or_insert(greeting.host) != greeting.host {
                *accepted = true; // no more tries
                self.events.push(TransportEvent::Disconnected(SERVER, "another host answers at this address (its key differs)".into()));
                return;
            }
        }
        let Some(seal) = own.take().and_then(|own| greeting.finish(own, &fresh)) else { return };
        *accepted = true;
        let (addr, n) = (*server, *nonce);
        self.addrs.insert(addr, SERVER);
        self.conns.insert(SERVER, Conn::new(addr, n, seal, Vec::new(), now));
        self.events.push(TransportEvent::Connected(SERVER));
    }

    fn on_data(&mut self, peer: PeerId, rest: &[u8], now: Instant) {
        if rest.len() < HEADER - 1 {
            return;
        }
        let Some(channel) = byte_channel(rest[0]) else { return };
        let (Some(msg), Some(frag), Some(count)) = (read_u32_le(rest, 1), read_u16_le(rest, 5), read_u16_le(rest, 7)) else {
            return;
        };
        let (frag, count) = (frag as usize, count as usize);
        let payload = &rest[9..];
        if count == 0
            || frag >= count
            || count > MAX_PAYLOAD.div_ceil(FRAGMENT)
            || payload.len() > FRAGMENT
            || (frag + 1 < count && payload.len() != FRAGMENT)
            || frag * FRAGMENT + payload.len() > MAX_PAYLOAD
        {
            return;
        }
        // The reassembly budget: one fragment more than this peer may hold drops the peer instead of growing memory.
        if self.conns.get(&peer).is_some_and(|c| c.reassembly_bytes + payload.len() > MAX_REASSEMBLY_BYTES) {
            self.dropped += 1;
            self.drop_peer(peer, "error: too much data out of order", now);
            return;
        }
        let mut deliver = Vec::new();
        let mut bad = false;
        if let Some(c) = self.conns.get_mut(&peer) {
            match channel {
                Channel::Reliable => {
                    if c.reliable_parts.get(&msg).is_some_and(|partial| partial.parts.len() != count) {
                        return;
                    }
                    c.acks.push((msg, frag as u16));
                    // Already handed out (a resend whose acknowledgement was lost): acknowledged again, nothing else.
                    let behind = msg != c.next_deliver && !newer(msg, c.next_deliver);
                    if !behind && !c.early.contains_key(&msg) {
                        let whole = {
                            let partial = c.reliable_parts.entry(msg).or_insert_with(|| Partial::new(count, now));
                            let before = partial.bytes;
                            let whole = partial.add(frag, payload);
                            // A finished message moves to `early`: those bytes stay held.
                            c.reassembly_bytes += if whole.is_some() { payload.len() } else { partial.bytes - before };
                            whole
                        };
                        if let Some(whole) = whole {
                            c.reliable_parts.remove(&msg);
                            c.early.insert(msg, whole);
                        }
                        if c.early.len() + c.reliable_parts.len() > MAX_REORDER {
                            bad = true;
                        }
                        while let Some(m) = c.early.remove(&c.next_deliver) {
                            c.reassembly_bytes = c.reassembly_bytes.saturating_sub(m.len());
                            deliver.push((Channel::Reliable, m));
                            c.next_deliver = c.next_deliver.wrapping_add(1);
                        }
                    }
                }
                Channel::Unreliable | Channel::Sequenced => {
                    let key = (channel_byte(channel), msg);
                    if c.other_parts.get(&key).is_some_and(|partial| partial.parts.len() != count) {
                        return;
                    }
                    let stale = channel == Channel::Sequenced && c.newest_sequenced.is_some_and(|n| !newer(msg, n));
                    if !stale && !c.other_parts.contains_key(&key) && c.other_parts.len() >= MAX_REORDER {
                        bad = true;
                    }
                    if !bad && !stale {
                        let (whole, before) = {
                            let partial = c.other_parts.entry(key).or_insert_with(|| Partial::new(count, now));
                            let before = partial.bytes;
                            let whole = partial.add(frag, payload);
                            if whole.is_none() {
                                c.reassembly_bytes += partial.bytes - before;
                            }
                            (whole, before)
                        };
                        if let Some(whole) = whole {
                            c.other_parts.remove(&key);
                            // The message is handed out at once: the bytes it used are gone from the budget.
                            c.reassembly_bytes = c.reassembly_bytes.saturating_sub(before);
                            if channel == Channel::Sequenced {
                                // Only newer than what was handed out (an older one finished late is dropped).
                                if c.newest_sequenced.is_none_or(|n| newer(msg, n)) {
                                    c.newest_sequenced = Some(msg);
                                    deliver.push((channel, whole));
                                }
                            } else {
                                deliver.push((channel, whole));
                            }
                        }
                    }
                }
            }
        }
        if bad {
            self.dropped += 1;
            self.drop_peer(peer, "error: too many messages out of order", now);
            return;
        }
        for (ch, m) in deliver {
            self.events.push(TransportEvent::Packet(peer, ch, m));
        }
    }

    fn on_ack(&mut self, peer: PeerId, rest: &[u8], now: Instant) {
        if rest.len() < 2 {
            return;
        }
        let Some(n) = read_u16_le(rest, 0).map(usize::from) else { return };
        let Some(c) = self.conns.get_mut(&peer) else { return };
        for e in rest[2..].as_chunks::<6>().0.iter().take(n) {
            let (Some(k_msg), Some(k_frag)) = (read_u32_le(e, 0), read_u16_le(e, 4)) else { continue };
            let key = (k_msg, k_frag);
            if let Some(u) = c.unacked.remove(&key) {
                c.in_flight = c.in_flight.saturating_sub(u.datagram.len());
                if u.resends == 0 {
                    c.sample_rtt(now.duration_since(u.first_sent));
                }
                // Additive increase: one datagram per window's worth acknowledged.
                c.window = (c.window + MTU * u.datagram.len() / c.window.max(1) + 1).min(MAX_WINDOW);
            }
        }
        self.pump_window(peer, now);
    }

    fn drop_peer(&mut self, peer: PeerId, reason: &str, now: Instant) {
        let mut d = vec![BYE];
        d.extend_from_slice(reason.as_bytes());
        self.send_datagram(peer, &d, now);
        if self.forget(peer) {
            self.events.push(TransportEvent::Disconnected(peer, reason.to_string()));
        }
    }

    /// Resends, acknowledgements, heartbeats, timeouts.
    fn tick(&mut self, now: Instant) {
        self.try_connect(now);
        let gave_up = matches!(&self.role, Role::Client { accepted: false, started, .. } if now.duration_since(*started) > CONNECT_TIMEOUT);
        if gave_up {
            if let Role::Client { accepted, .. } = &mut self.role {
                *accepted = true; // no more tries
            }
            self.events.push(TransportEvent::Disconnected(SERVER, "the host did not answer".into()));
        }
        let peers: Vec<PeerId> = self.conns.keys().copied().collect();
        for peer in peers {
            let mut out: Vec<Vec<u8>> = Vec::new();
            let mut dead = None;
            if let Some(c) = self.conns.get_mut(&peer) {
                if now.duration_since(c.last_heard) > TIMEOUT {
                    dead = Some("timeout");
                } else {
                    let rto = c.rto();
                    let mut lost = false;
                    for u in c.unacked.values_mut() {
                        if now.duration_since(u.last_sent) >= rto * (1 << u.resends.min(4)) {
                            u.last_sent = now;
                            u.resends += 1;
                            lost = true;
                            if u.resends > MAX_RESENDS {
                                dead = Some("timeout");
                            }
                            out.push(u.datagram.clone());
                        }
                    }
                    if lost {
                        // Multiplicative decrease, once per round of resends.
                        if c.window_cut_until.is_none_or(|until| now >= until) {
                            c.window = (c.window / 2).max(MIN_WINDOW);
                            c.window_cut_until = Some(now + rto);
                        }
                        c.lost_packets += out.len() as u64;
                    }
                    c.stats.loss = if c.sent_packets == 0 { 0.0 } else { (c.lost_packets as f32 / c.sent_packets as f32).min(1.0) };
                    for chunk in std::mem::take(&mut c.acks).chunks((MTU - OVERHEAD - 3) / 6) {
                        let mut d = vec![ACK];
                        d.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
                        for (m, f) in chunk {
                            d.extend_from_slice(&m.to_le_bytes());
                            d.extend_from_slice(&f.to_le_bytes());
                        }
                        out.push(d);
                    }
                    let mut expired = 0;
                    c.other_parts.retain(|_, p| {
                        let keep = now.duration_since(p.since) < PARTIAL_TTL;
                        if !keep {
                            expired += p.bytes;
                        }
                        keep
                    });
                    c.reassembly_bytes = c.reassembly_bytes.saturating_sub(expired);
                    if out.is_empty() && now.duration_since(c.last_sent) >= HEARTBEAT {
                        out.push(vec![PING]);
                    }
                }
            }
            if let Some(reason) = dead {
                // The reverse direction can still work. Tell the other side to
                // start its reconnect window rather than waiting another TIMEOUT.
                self.disconnect(peer, reason);
                self.events.push(TransportEvent::Disconnected(peer, reason.into()));
                continue;
            }
            for d in out {
                self.send_datagram(peer, &d, now);
            }
        }
        self.flush_delayed(now, None);
    }
}

impl Transport for Udp {
    fn host_key(&self) -> Option<HostKey> {
        Udp::host_key(self)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        if bytes.len() > MAX_PAYLOAD {
            return Err(NetError::TooBig { bytes: bytes.len(), max: MAX_PAYLOAD });
        }
        let now = Instant::now();
        let c = self.conns.get_mut(&peer).ok_or(NetError::UnknownPeer(peer))?;
        let slot = channel_byte(channel) as usize;
        let msg = c.next_msg[slot];
        let frags = Self::fragments(channel, msg, bytes);
        if channel == Channel::Reliable {
            let size: usize = frags.iter().map(Vec::len).sum();
            // A peer that does not read (or never acknowledges) is refused instead of buffered without bound. The
            // message number is not consumed, so what is sent afterwards still arrives in order.
            if c.queue.len() >= MAX_QUEUE_MESSAGES || c.queue_bytes + size > MAX_QUEUE_BYTES {
                let (messages, queued) = (c.queue.len(), c.queue_bytes);
                self.dropped += 1;
                return Err(NetError::TooSlow { messages, bytes: queued });
            }
            c.next_msg[slot] = msg.wrapping_add(1);
            c.queue_bytes += size;
            c.queue.push_back((msg, frags));
            self.pump_window(peer, now);
        } else {
            c.next_msg[slot] = msg.wrapping_add(1);
            for d in frags {
                self.send_datagram(peer, &d, now);
            }
        }
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<TransportEvent>) {
        let now = Instant::now();
        let mut buf = [0u8; MTU + 64];
        // Bounded: a flood of datagrams must not keep the frame here. The rest waits in the socket's buffer.
        for _ in 0..MAX_DATAGRAMS_PER_POLL + self.conns.len() * DATAGRAMS_PER_PEER {
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) => self.handle(from, &buf[..n], now),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                // An error belongs to one datagram, not to the socket. Windows reports an ICMP "port unreachable" of an
                // earlier send and a datagram longer than the buffer this way: stopping there would let a stranger's
                // packet hold back everybody else's.
                Err(_) => continue,
            }
        }
        self.tick(now);
        out.append(&mut self.events);
    }

    fn disconnect(&mut self, peer: PeerId, reason: &str) {
        let now = Instant::now();
        if let Some(address) = self.conns.get(&peer).map(|c| c.addr) {
            let mut d = vec![BYE];
            d.extend_from_slice(reason.as_bytes());
            // A BYE may be lost: sent three times (the peer times out otherwise).
            for _ in 0..3 {
                self.send_datagram(peer, &d, now);
            }
            self.forget(peer);
            // Closing a conditioned link must not fast-forward other players.
            self.flush_delayed(now, Some(address));
        }
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        self.conns.get(&peer).map(|c| c.stats)
    }

    fn address(&self, peer: PeerId) -> Option<std::net::IpAddr> {
        self.conns.get(&peer).map(|c| c.addr.ip())
    }

    fn peers(&self) -> Vec<PeerId> {
        self.conns.keys().copied().collect()
    }
}

/// [`crate::Links`] over UDP.
pub(crate) struct Links {
    pub addr: String,
    pub pin: Pin,
}

impl crate::Links for Links {
    fn dial(&mut self) -> Result<(Box<dyn Transport>, PeerId), String> {
        let udp = Udp::connect_to(&self.addr, self.pin.clone()).map_err(|e| e.to_string())?;
        Ok((Box::new(udp), SERVER))
    }

    fn aim(&mut self, addr: &str, key: Option<&str>) -> Result<(), String> {
        let key = key.ok_or("no key")?.parse()?;
        self.addr = addr.to_string();
        self.pin = Arc::new(Mutex::new(Some(key)));
        Ok(())
    }

    fn listen(&mut self, players: u32, web: bool) -> Result<(Box<dyn Transport>, u16), String> {
        // A match on one machine stays on it.
        let local = self.addr.to_socket_addrs().ok().and_then(|mut a| a.next()).is_some_and(|a| a.ip().is_loopback());
        let room = players as usize * 2 + 4;
        // The TCP port of the same number may be taken: another number is as good.
        let mut tries = 0;
        loop {
            let udp = Udp::host(if local { "127.0.0.1:0" } else { "0.0.0.0:0" }, room).map_err(|e| e.to_string())?;
            let port = udp.local_addr().ok_or("no port")?.port();
            if !web {
                return Ok((Box::new(udp), port));
            }
            tries += 1;
            match crate::web::Both::new(udp, room) {
                Ok(both) => return Ok((Box::new(both), port)),
                Err(e) if tries >= 8 => return Err(e.to_string()),
                Err(_) => {}
            }
        }
    }
}

impl Drop for Udp {
    fn drop(&mut self) {
        for p in self.peers() {
            self.disconnect(p, "closed");
        }
    }
}
