//! The UDP transport (ADR 0009, step G2): three channels over datagrams of at most [`MTU`] bytes.
//!
//! Runs on the thread that calls [`Transport::poll`] (no threads of its own): `poll` reads what arrived, resends what
//! was not acknowledged and sends heartbeats. The game polls once per frame, which is often enough (resend timers are
//! 50 ms and longer).
//!
//! Datagram kinds (first byte), little-endian fields:
//! - `CONNECT` magic "SPKUDP", protocol `u32`, nonce `u64` - sent every 100 ms until answered
//! - `ACCEPT` nonce `u64`, the client's peer id `u32`
//! - `REFUSE` nonce `u64`, reason (UTF-8)
//! - `DATA` channel `u8`, message `u32`, fragment `u16`, fragments `u16`, payload
//! - `ACK` count `u16`, then (message `u32`, fragment `u16`) per entry
//! - `PING` nothing (keeps the link alive)
//! - `BYE` reason (UTF-8)

use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::transport::{Channel, LinkConditioner, LinkStats, MAX_PAYLOAD, NetError, PeerId, Transport, TransportEvent};

/// Largest datagram: fits every path MTU of the internet.
pub const MTU: usize = 1200;
const HEADER: usize = 1 + 1 + 4 + 2 + 2;
/// Payload bytes of one fragment.
const FRAGMENT: usize = MTU - HEADER;
const MAGIC: &[u8; 6] = b"SPKUDP";
/// Version of the datagram format.
pub const UDP_PROTOCOL: u32 = 1;

const CONNECT: u8 = 1;
const ACCEPT: u8 = 2;
const REFUSE: u8 = 3;
const DATA: u8 = 4;
const ACK: u8 = 5;
const PING: u8 = 6;
const BYE: u8 = 7;

/// Peer id of the host on a client.
pub const SERVER: PeerId = 1;
const HEARTBEAT: Duration = Duration::from_millis(250);
/// No datagram for this long: the peer is gone (`"timeout"`).
pub const TIMEOUT: Duration = Duration::from_secs(10);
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
    fn new(addr: SocketAddr, nonce: u64, now: Instant) -> Self {
        Self {
            addr,
            nonce,
            last_heard: now,
            last_sent: now,
            next_msg: [0; 3],
            unacked: BTreeMap::new(),
            queue: VecDeque::new(),
            queue_bytes: 0,
            in_flight: 0,
            window: START_WINDOW,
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
    Host { max_peers: usize, next_id: PeerId },
    Client { server: SocketAddr, nonce: u64, accepted: bool, last_try: Instant, started: Instant },
}

/// A delayed outgoing datagram of the link conditioner.
struct Delayed {
    due: Instant,
    to: SocketAddr,
    bytes: Vec<u8>,
}

/// The UDP transport, host or client.
pub struct Udp {
    socket: UdpSocket,
    role: Role,
    conns: BTreeMap<PeerId, Conn>,
    events: Vec<TransportEvent>,
    conditioner: Option<(LinkConditioner, u64, Vec<Delayed>)>,
    /// CONNECT datagrams a source has sent in the current window: the cheap flood limiter of [`Udp::on_connect`].
    connect_tries: BTreeMap<SocketAddr, (Instant, u32)>,
    /// What a limit threw away; see [`Udp::dropped`].
    dropped: u64,
}

/// How long a client tries to connect before it gives up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos() ^ u128::from(std::process::id()));
    h.finish() | 1
}

impl Udp {
    /// Listens on `addr` (`"0.0.0.0:7777"`, `"127.0.0.1:0"`). Clients get peer ids 2, 3, ...
    pub fn host(addr: &str, max_peers: usize) -> Result<Self, NetError> {
        let socket = UdpSocket::bind(addr).map_err(|e| NetError::Io(format!("cannot listen on {addr}: {e}")))?;
        socket.set_nonblocking(true).map_err(|e| NetError::Io(e.to_string()))?;
        Ok(Self {
            socket,
            role: Role::Host { max_peers, next_id: SERVER + 1 },
            conns: BTreeMap::new(),
            events: Vec::new(),
            conditioner: None,
            connect_tries: BTreeMap::new(),
            dropped: 0,
        })
    }

    /// Starts connecting to a host; `Connected(SERVER)` comes from `poll` when it answered, `Disconnected` when it
    /// refused or did not answer within [`CONNECT_TIMEOUT`].
    pub fn connect(addr: &str) -> Result<Self, NetError> {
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
            role: Role::Client { server, nonce: nonce(), accepted: false, last_try: now - CONNECT_EVERY, started: now },
            conns: BTreeMap::new(),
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
        let Role::Client { server, nonce, accepted: false, last_try, .. } = &mut self.role else { return };
        if now.duration_since(*last_try) < CONNECT_EVERY {
            return;
        }
        *last_try = now;
        let mut d = vec![CONNECT];
        d.extend_from_slice(MAGIC);
        d.extend_from_slice(&UDP_PROTOCOL.to_le_bytes());
        d.extend_from_slice(&nonce.to_le_bytes());
        let to = *server;
        self.raw_send(to, &d);
    }

    fn peer_of(&self, addr: SocketAddr) -> Option<PeerId> {
        self.conns.iter().find(|(_, c)| c.addr == addr).map(|(id, _)| *id)
    }

    fn send_datagram(&mut self, peer: PeerId, d: &[u8], now: Instant) {
        let Some(c) = self.conns.get_mut(&peer) else { return };
        c.last_sent = now;
        c.stats.bytes_sent += d.len() as u64;
        let addr = c.addr;
        self.raw_send(addr, d);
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
            ACCEPT | REFUSE => self.on_answer(kind, from, rest, now),
            _ => {
                let Some(peer) = self.peer_of(from) else { return };
                if let Some(c) = self.conns.get_mut(&peer) {
                    c.last_heard = now;
                    c.stats.bytes_received += d.len() as u64;
                }
                match kind {
                    DATA => self.on_data(peer, rest, now),
                    ACK => self.on_ack(peer, rest, now),
                    BYE => {
                        let reason = String::from_utf8_lossy(rest).into_owned();
                        self.conns.remove(&peer);
                        self.events.push(TransportEvent::Disconnected(peer, if reason.is_empty() { "closed".into() } else { reason }));
                    }
                    _ => {} // PING, unknown
                }
            }
        }
    }

    fn on_connect(&mut self, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Host { max_peers, .. } = &self.role else { return };
        let max_peers = *max_peers;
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
        // A repeated CONNECT (the ACCEPT was lost) gets the same answer.
        if let Some((id, _)) = self.conns.iter().find(|(_, c)| c.addr == from && c.nonce == nonce) {
            let d = answer(ACCEPT, &id.to_le_bytes());
            self.raw_send(from, &d);
            return;
        }
        if proto != UDP_PROTOCOL {
            let d = answer(REFUSE, format!("datagram protocol {proto}, the host speaks {UDP_PROTOCOL}").as_bytes());
            self.raw_send(from, &d);
            return;
        }
        if self.conns.len() >= max_peers {
            let d = answer(REFUSE, b"full");
            self.raw_send(from, &d);
            return;
        }
        // The same address with a new nonce: the old connection is a client that restarted.
        if let Some(old) = self.peer_of(from) {
            self.conns.remove(&old);
            self.events.push(TransportEvent::Disconnected(old, "reconnected".into()));
        }
        let Role::Host { next_id, .. } = &mut self.role else { return };
        let id = *next_id;
        *next_id += 1;
        self.conns.insert(id, Conn::new(from, nonce, now));
        self.events.push(TransportEvent::Connected(id));
        let d = answer(ACCEPT, &id.to_le_bytes());
        self.raw_send(from, &d);
    }

    fn on_answer(&mut self, kind: u8, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Client { server, nonce, accepted, .. } = &mut self.role else { return };
        if from != *server || *accepted || read_u64_le(rest, 0) != Some(*nonce) {
            return;
        }
        if kind == REFUSE {
            let reason = String::from_utf8_lossy(&rest[8..]).into_owned();
            *accepted = true; // no more tries
            self.events.push(TransportEvent::Disconnected(SERVER, format!("refused: {reason}")));
            return;
        }
        *accepted = true;
        let (addr, n) = (*server, *nonce);
        self.conns.insert(SERVER, Conn::new(addr, n, now));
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
        if self.conns.remove(&peer).is_some() {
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
                        c.window = (c.window / 2).max(MIN_WINDOW);
                        c.lost_packets += out.len() as u64;
                    }
                    c.stats.loss = if c.sent_packets == 0 { 0.0 } else { (c.lost_packets as f32 / c.sent_packets as f32).min(1.0) };
                    for chunk in std::mem::take(&mut c.acks).chunks((MTU - 3) / 6) {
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
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) => self.handle(from, &buf[..n], now),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                // Windows reports an ICMP "port unreachable" of an earlier send as an error here; it is not fatal.
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                Err(_) => break,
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
            self.conns.remove(&peer);
            // Closing a conditioned link must not fast-forward other players.
            self.flush_delayed(now, Some(address));
        }
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        self.conns.get(&peer).map(|c| c.stats)
    }

    fn peers(&self) -> Vec<PeerId> {
        self.conns.keys().copied().collect()
    }
}

impl Drop for Udp {
    fn drop(&mut self) {
        for p in self.peers() {
            self.disconnect(p, "closed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pump(a: &mut Udp, b: &mut Udp, ea: &mut Vec<TransportEvent>, eb: &mut Vec<TransportEvent>) {
        a.poll(ea);
        b.poll(eb);
        std::thread::sleep(Duration::from_millis(1));
    }

    /// Runs both sides until `done` (at most 10 s).
    fn until(
        a: &mut Udp,
        b: &mut Udp,
        ea: &mut Vec<TransportEvent>,
        eb: &mut Vec<TransportEvent>,
        done: impl Fn(&[TransportEvent], &[TransportEvent]) -> bool,
    ) {
        let start = Instant::now();
        while !done(ea, eb) {
            pump(a, b, ea, eb);
            assert!(start.elapsed() < Duration::from_secs(10), "timed out: {:?} / {:?}", ea.len(), eb.len());
        }
    }

    fn pair(cond: Option<LinkConditioner>) -> (Udp, Udp, Vec<TransportEvent>, Vec<TransportEvent>) {
        let mut h = Udp::host("127.0.0.1:0", 4).unwrap();
        let addr = h.local_addr().unwrap().to_string();
        let mut c = Udp::connect(&addr).unwrap();
        assert!(c.local_addr().unwrap().ip().is_loopback());
        if let Some(k) = cond {
            h = h.with_conditioner(k);
            c = c.with_conditioner(LinkConditioner { seed: k.seed + 1, ..k });
        }
        let (mut eh, mut ec) = (Vec::new(), Vec::new());
        until(&mut h, &mut c, &mut eh, &mut ec, |h, c| {
            h.contains(&TransportEvent::Connected(2)) && c.contains(&TransportEvent::Connected(SERVER))
        });
        eh.clear();
        ec.clear();
        (h, c, eh, ec)
    }

    fn received(events: &[TransportEvent], ch: Channel) -> Vec<Vec<u8>> {
        events.iter().filter_map(|e| if let TransportEvent::Packet(_, c, b) = e { (*c == ch).then(|| b.clone()) } else { None }).collect()
    }

    #[test]
    fn reliable_messages_arrive_in_order_also_big_ones() {
        let (mut h, mut c, mut eh, mut ec) = pair(None);
        let big: Vec<u8> = (0..60_000u32).map(|i| (i % 251) as u8).collect();
        for i in 0..200u32 {
            c.send(SERVER, Channel::Reliable, &i.to_le_bytes()).unwrap();
        }
        c.send(SERVER, Channel::Reliable, &big).unwrap();
        until(&mut c, &mut h, &mut ec, &mut eh, |_, h| received(h, Channel::Reliable).len() == 201);
        let got = received(&eh, Channel::Reliable);
        for (i, m) in got[..200].iter().enumerate() {
            assert_eq!(m, &(i as u32).to_le_bytes());
        }
        assert_eq!(got[200], big);
        h.send(2, Channel::Reliable, b"back").unwrap();
        until(&mut c, &mut h, &mut ec, &mut eh, |c, _| received(c, Channel::Reliable).len() == 1);
        assert!(h.stats(2).is_some_and(|s| s.rtt > Duration::ZERO && s.bytes_received > 60_000));
        assert!(c.send(9, Channel::Reliable, b"x").is_err());
        assert!(c.send(SERVER, Channel::Reliable, &vec![0; MAX_PAYLOAD + 1]).is_err());
    }

    /// 15 % loss, 20-40 ms latency and duplicates on every datagram (also acknowledgements): reliable messages still all
    /// arrive, once, in order; sequenced ones never go backwards.
    #[test]
    fn a_bad_link_loses_nothing_reliable() {
        let cond =
            LinkConditioner { latency: Duration::from_millis(20), jitter: Duration::from_millis(20), loss: 0.15, duplicate: 0.05, seed: 3 };
        let (mut h, mut c, mut eh, mut ec) = pair(Some(cond));
        for i in 0..300u32 {
            c.send(SERVER, Channel::Reliable, &i.to_le_bytes()).unwrap();
            c.send(SERVER, Channel::Sequenced, &i.to_le_bytes()).unwrap();
            c.send(SERVER, Channel::Unreliable, &i.to_le_bytes()).unwrap();
        }
        until(&mut c, &mut h, &mut ec, &mut eh, |_, h| received(h, Channel::Reliable).len() >= 300);
        // Give late duplicates a moment to show up (they must not be delivered).
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(200) {
            pump(&mut c, &mut h, &mut ec, &mut eh);
        }
        let num = |m: &Vec<u8>| u32::from_le_bytes(m[..4].try_into().unwrap());
        assert_eq!(received(&eh, Channel::Reliable).iter().map(num).collect::<Vec<_>>(), (0..300).collect::<Vec<_>>());
        let seq: Vec<u32> = received(&eh, Channel::Sequenced).iter().map(num).collect();
        assert!(seq.windows(2).all(|w| w[0] < w[1]), "sequenced went backwards");
        let unreliable = received(&eh, Channel::Unreliable).len();
        assert!(unreliable < 300 + 30, "{unreliable}");
    }

    #[test]
    fn full_hosts_refuse_and_silent_hosts_time_out() {
        let mut h = Udp::host("127.0.0.1:0", 1).unwrap();
        let addr = h.local_addr().unwrap().to_string();
        let mut a = Udp::connect(&addr).unwrap();
        let (mut eh, mut ea) = (Vec::new(), Vec::new());
        until(&mut h, &mut a, &mut eh, &mut ea, |_, a| a.contains(&TransportEvent::Connected(SERVER)));
        let mut b = Udp::connect(&addr).unwrap();
        let mut eb = Vec::new();
        until(&mut h, &mut b, &mut eh, &mut eb, |_, b| {
            b.iter().any(|e| matches!(e, TransportEvent::Disconnected(SERVER, r) if r.contains("full")))
        });
        // Nobody listens on this port.
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        drop(silent);
        let mut lonely = Udp::connect(&format!("127.0.0.1:{port}")).unwrap();
        let mut el = Vec::new();
        let start = Instant::now();
        while !el.iter().any(|e| matches!(e, TransportEvent::Disconnected(SERVER, _))) {
            lonely.poll(&mut el);
            std::thread::sleep(Duration::from_millis(10));
            assert!(start.elapsed() < CONNECT_TIMEOUT + Duration::from_secs(2));
        }
    }

    #[test]
    fn a_closed_peer_is_reported() {
        let (mut h, c, mut eh, _) = pair(None);
        drop(c);
        let start = Instant::now();
        while !eh.iter().any(|e| matches!(e, TransportEvent::Disconnected(2, r) if r == "closed")) {
            h.poll(&mut eh);
            std::thread::sleep(Duration::from_millis(2));
            assert!(start.elapsed() < Duration::from_secs(3), "{eh:?}");
        }
        assert!(h.peers().is_empty());
    }

    /// Garbage and datagrams from strangers are ignored, never a panic.
    #[test]
    fn garbage_is_ignored() {
        let (mut h, mut c, mut eh, mut ec) = pair(None);
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = h.local_addr().unwrap();
        for d in [&[][..], &[DATA], &[DATA, 9, 0, 0, 0, 0, 0, 0, 0, 0], &[ACK, 255, 255], &[CONNECT, 1, 2], &[200; 1200][..]] {
            stranger.send_to(d, to).unwrap();
        }
        c.send(SERVER, Channel::Reliable, b"still fine").unwrap();
        until(&mut c, &mut h, &mut ec, &mut eh, |_, h| received(h, Channel::Reliable).len() == 1);
        assert_eq!(h.peers(), vec![2]);
    }

    /// `CONNECT` with a fresh nonce, as a client sends it.
    fn connect_frame(nonce: u64) -> Vec<u8> {
        let mut d = vec![CONNECT];
        d.extend_from_slice(MAGIC);
        d.extend_from_slice(&UDP_PROTOCOL.to_le_bytes());
        d.extend_from_slice(&nonce.to_le_bytes());
        d
    }

    /// One `DATA` fragment on the wire.
    fn data_frame(channel: u8, msg: u32, frag: u16, count: u16, payload: &[u8]) -> Vec<u8> {
        let mut d = vec![DATA, channel];
        d.extend_from_slice(&msg.to_le_bytes());
        d.extend_from_slice(&frag.to_le_bytes());
        d.extend_from_slice(&count.to_le_bytes());
        d.extend_from_slice(payload);
        d
    }

    /// A reliable sender whose peer never reads is refused (never buffered without bound), the refusal is counted, and
    /// once the peer reads again a normal message still arrives (PLAT-03).
    #[test]
    fn a_reliable_queue_is_bounded_by_messages_and_bytes() {
        // The byte cap: 60 KiB messages to a host that is not polled (so nothing is acknowledged).
        let (mut h, mut c, mut eh, mut ec) = pair(None);
        let big = vec![7u8; 60 * 1024];
        let mut refused = None;
        for _ in 0..400 {
            if let Err(e) = c.send(SERVER, Channel::Reliable, &big) {
                refused = Some(e);
                break;
            }
        }
        assert!(matches!(&refused, Some(NetError::TooSlow { .. })), "{refused:?}");
        assert!(c.dropped() > 0, "the refusal must be counted");
        let conn = &c.conns[&SERVER];
        assert!(conn.queue_bytes <= MAX_QUEUE_BYTES, "{}", conn.queue_bytes);
        assert!(conn.queue.len() <= MAX_QUEUE_MESSAGES, "{}", conn.queue.len());
        // Drain: the host reads and acknowledges until nothing is waiting, then a normal message goes through.
        let start = Instant::now();
        while !c.conns[&SERVER].queue.is_empty() || c.conns[&SERVER].in_flight > 0 || !c.conns[&SERVER].unacked.is_empty() {
            pump(&mut h, &mut c, &mut eh, &mut ec);
            assert!(start.elapsed() < Duration::from_secs(10), "the queue never drained");
        }
        eh.clear();
        ec.clear();
        c.send(SERVER, Channel::Reliable, b"still fine").unwrap();
        until(&mut c, &mut h, &mut ec, &mut eh, |_, h| received(h, Channel::Reliable).iter().any(|m| m == b"still fine"));

        // The message cap: 500-byte messages fill the queue by count before the byte budget.
        let (mut h, mut c, mut eh, mut ec) = pair(None);
        let small = vec![3u8; 500];
        let mut refused = 0;
        for _ in 0..(MAX_QUEUE_MESSAGES + 2000) {
            if c.send(SERVER, Channel::Reliable, &small).is_err() {
                refused += 1;
                break;
            }
        }
        assert_eq!(refused, 1, "the message cap must refuse");
        assert!(c.conns[&SERVER].queue.len() <= MAX_QUEUE_MESSAGES);
        assert!(c.conns[&SERVER].queue_bytes <= MAX_QUEUE_BYTES);
        // The refusal is not sticky: drain the queue, then a normal message goes through.
        let start = Instant::now();
        while !c.conns[&SERVER].queue.is_empty() || c.conns[&SERVER].in_flight > 0 || !c.conns[&SERVER].unacked.is_empty() {
            pump(&mut h, &mut c, &mut eh, &mut ec);
            assert!(start.elapsed() < Duration::from_secs(10), "the queue never drained");
        }
        eh.clear();
        ec.clear();
        c.send(SERVER, Channel::Reliable, b"still fine").unwrap();
        until(&mut c, &mut h, &mut ec, &mut eh, |_, h| received(h, Channel::Reliable).iter().any(|m| m == b"still fine"));
    }

    /// Many maximum-size partial messages (a peer that never sends the last fragment) hit the per-peer reassembly byte
    /// budget; the peer is dropped, the drop is counted, and a new connection still works (PLAT-05).
    #[test]
    fn reassembly_is_bounded_by_a_byte_budget() {
        let mut h = Udp::host("127.0.0.1:0", 4).unwrap();
        let from: SocketAddr = "198.51.100.9:1234".parse().unwrap();
        let now = Instant::now();
        h.handle(from, &connect_frame(1), now);
        assert_eq!(h.peers(), vec![2]);
        // Every message is one fragment of two: each stays in `reliable_parts` at full size.
        let mut sent = 0u32;
        loop {
            h.handle(from, &data_frame(0, sent, 0, 2, &[5u8; FRAGMENT]), now);
            sent += 1;
            if h.peers().is_empty() {
                break;
            }
            let held = h.conns.get(&2).map_or(0, |c| c.reassembly_bytes);
            assert!(held <= MAX_REASSEMBLY_BYTES, "{held} bytes held after {sent} fragments");
            assert!(sent < 10_000, "no drop after {sent} fragments");
        }
        assert!(sent > (MAX_REASSEMBLY_BYTES / FRAGMENT) as u32, "dropped after {sent} fragments");
        assert_eq!(h.dropped(), 1, "the drop must be counted");
        // A normal connection and a whole message still get through.
        h.handle(from, &connect_frame(2), now);
        assert_eq!(h.peers().len(), 1);
        h.handle(from, &data_frame(0, 0, 0, 1, b"still fine"), now);
        let mut events = Vec::new();
        h.poll(&mut events);
        assert!(events.iter().any(|e| matches!(e, TransportEvent::Packet(_, Channel::Reliable, b) if b == b"still fine")), "{events:?}");
    }

    /// A flood of `CONNECT` datagrams from one source is ignored without an answer; other sources are unaffected and
    /// the limiter table stays capped (PLAT-03, the cheap half of PLAT-06).
    #[test]
    fn connect_floods_from_one_source_are_ignored() {
        let mut h = Udp::host("127.0.0.1:0", 8).unwrap();
        let from: SocketAddr = "198.51.100.9:1234".parse().unwrap();
        let now = Instant::now();
        for i in 0..(CONNECT_BURST * 3) {
            h.handle(from, &connect_frame(u64::from(i) + 1), now);
        }
        assert_eq!(h.dropped(), u64::from(CONNECT_BURST * 2), "only the burst is answered");
        assert_eq!(h.peers().len(), 1, "the allowed CONNECTs made one connection");
        assert_eq!(h.connect_tries.len(), 1);
        // A different source is not punished for its neighbour.
        let other: SocketAddr = "203.0.113.5:5000".parse().unwrap();
        h.handle(other, &connect_frame(77), now);
        assert_eq!(h.peers().len(), 2);
        // Spoofed sources cannot grow the limiter table without bound.
        for i in 0..(MAX_CONNECT_SOURCES + 10) {
            let addr: SocketAddr = format!("203.0.{}.{}:9000", i / 256, i % 256).parse().unwrap();
            h.handle(addr, &connect_frame(i as u64 + 1), now);
        }
        assert!(h.connect_tries.len() <= MAX_CONNECT_SOURCES, "{}", h.connect_tries.len());
    }
}
