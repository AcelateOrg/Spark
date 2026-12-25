//! Layer 1 of ADR 0009: the transport. It moves packets between peers on channels; everything above it (session,
//! messages, replication) is the same whatever the transport is (UDP, WebSocket, loopback, Steam sockets).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use web_time::Instant;

/// A peer as the transport sees it (the session gives out player numbers on top).
pub type PeerId = u32;

/// How a packet travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    /// Arrives, once, in order (resent until acknowledged).
    Reliable,
    /// May be lost, duplicated or reordered never: at most once, in any order.
    Unreliable,
    /// May be lost; an older packet arriving after a newer one is dropped (the newest state wins).
    Sequenced,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Reliable, Channel::Unreliable, Channel::Sequenced];

    pub fn name(self) -> &'static str {
        match self {
            Channel::Reliable => "reliable",
            Channel::Unreliable => "unreliable",
            Channel::Sequenced => "sequenced",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

/// What a transport reports from [`Transport::poll`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportEvent {
    Connected(PeerId),
    Disconnected(PeerId, String),
    Packet(PeerId, Channel, Vec<u8>),
}

/// Measured quality of the link to a peer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LinkStats {
    /// Round-trip time, smoothed.
    pub rtt: Duration,
    /// Share of packets lost lately, 0..1.
    pub loss: f32,
    pub bytes_sent: u64,
    pub bytes_received: u64,
}

/// Errors of a transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    UnknownPeer(PeerId),
    TooBig {
        bytes: usize,
        max: usize,
    },
    /// The peer is not reading what it is sent: its queue is full (`messages`, `bytes` are waiting). A reliable send
    /// that returns this was refused, not buffered.
    TooSlow {
        messages: usize,
        bytes: usize,
    },
    Closed,
    Io(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::UnknownPeer(p) => write!(f, "no peer {p}"),
            NetError::TooBig { bytes, max } => write!(f, "a packet of {bytes} bytes (at most {max})"),
            NetError::TooSlow { messages, bytes } => {
                write!(f, "the peer is too slow: {messages} messages ({bytes} bytes) are waiting")
            }
            NetError::Closed => write!(f, "the connection is closed"),
            NetError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Largest payload one `send` takes; bigger messages are split by the layer above or refused.
pub const MAX_PAYLOAD: usize = 64 * 1024 + 1024;

/// Moves packets. Implementations: [`Loopback`] (tests, one process), UDP (default), WebSocket (web), Steam (optional crate).
pub trait Transport: Send {
    /// Monotonic time for both packet delivery and the session using this transport.
    /// A redial must stay in the same time domain. Real transports use wall time.
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError>;
    /// Everything that happened since the last call, in order.
    fn poll(&mut self, out: &mut Vec<TransportEvent>);
    fn disconnect(&mut self, peer: PeerId, reason: &str);
    fn stats(&self, peer: PeerId) -> Option<LinkStats>;
    /// Bytes of reliable messages that wait for this peer. More than a few megabytes, and it is too slow.
    fn queued(&self, _peer: PeerId) -> usize {
        0
    }
    /// The key that tells this host from others, on an encrypted transport ([`crate::udp::Udp`]). A client: of the host it
    /// is connected to.
    #[cfg(not(target_arch = "wasm32"))]
    fn host_key(&self) -> Option<crate::secure::HostKey> {
        None
    }
    /// The address packets of a peer come from.
    fn address(&self, _peer: PeerId) -> Option<std::net::IpAddr> {
        None
    }
    /// The peers connected now.
    fn peers(&self) -> Vec<PeerId>;
    /// How long a client may need to reach its host.
    fn patience(&self) -> Duration {
        Duration::from_secs(5)
    }
    /// Keeps a host that takes nobody in yet known to its meeting server.
    fn tend(&mut self) {}
    /// Whether a meeting server carries the packets of a peer.
    fn is_relayed(&self, _peer: PeerId) -> bool {
        false
    }
    /// What the meeting server said to this host; `None` without one.
    #[cfg(not(target_arch = "wasm32"))]
    fn meeting(&self) -> Option<crate::meet::ServerState> {
        None
    }
    /// One more address the meeting server may tell to guests.
    #[cfg(not(target_arch = "wasm32"))]
    fn offer(&mut self, _address: std::net::SocketAddrV4) {}
}

/// Bad network on purpose: latency, jitter, loss, duplication and reordering, deterministic from a seed. Applied by
/// [`Loopback`] (and by the UDP transport in tests) so lag and loss are reproducible in `cargo test` and `spark test`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkConditioner {
    pub latency: Duration,
    pub jitter: Duration,
    /// 0..1
    pub loss: f32,
    /// 0..1: a packet is delivered twice.
    pub duplicate: f32,
    pub seed: u64,
}

impl Default for LinkConditioner {
    fn default() -> Self {
        Self { latency: Duration::ZERO, jitter: Duration::ZERO, loss: 0.0, duplicate: 0.0, seed: 1 }
    }
}

/// xorshift64*: small, deterministic.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        // A zero state stays zero in xorshift, which would make every roll 0.0: an endpoint would then lose (or
        // duplicate) every unreliable packet forever. The state is reachable: `endpoint` seeds it with `seed ^ id`, so
        // a lab with `seed: 1` has exactly that in its first endpoint (the host), and `seed: 2` in the second.
        if self.0 == 0 {
            self.0 = 0x9E37_79B9_7F4A_7C15;
        }
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
}

struct InFlight {
    /// When the packet may be read, measured from the start of the network (see [`Hub::now`]).
    due: Duration,
    order: u64,
    from: PeerId,
    channel: Channel,
    bytes: Vec<u8>,
}

struct Hub {
    /// Mailbox of every endpoint.
    boxes: BTreeMap<PeerId, Vec<InFlight>>,
    /// Connection events waiting for an endpoint.
    events: BTreeMap<PeerId, VecDeque<TransportEvent>>,
    /// Who is connected to whom.
    links: BTreeMap<PeerId, Vec<PeerId>>,
    next: PeerId,
    order: u64,
    /// Unreliable packets, per (sender, receiver): (lost, sent). The receiver reads it back in `stats`, so
    /// `net.stats(peer).loss` reflects the link even though the loss is decided on the sender's side.
    loss: BTreeMap<(PeerId, PeerId), (u64, u64)>,
    /// When the network was made: the origin of every time in it.
    started: Instant,
    /// The virtual clock: `Some` once it is driven by hand (`pause_clock`), `None` for real time. It starts at the
    /// real time elapsed when it was paused.
    clock: Option<Duration>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            boxes: BTreeMap::new(),
            events: BTreeMap::new(),
            links: BTreeMap::new(),
            next: 0,
            order: 0,
            loss: BTreeMap::new(),
            started: Instant::now(),
            clock: None,
        }
    }
}

impl Hub {
    /// Time since the network started: real time, or how far the virtual clock was moved when it is paused.
    fn now(&self) -> Duration {
        self.clock.unwrap_or_else(|| self.started.elapsed())
    }
}

/// In-process transport: endpoints made by one [`LoopbackNet`] talk to each other with the [`LinkConditioner`]. Reliable
/// packets are never lost and keep their order (as the real reliable channel guarantees); the others are lost,
/// delayed, duplicated and reordered as configured.
///
/// Time is real by default. [`LoopbackNet::pause_clock`] makes it virtual instead: from then on nothing is delivered
/// until [`LoopbackNet::advance`] moves the clock, so latency counts in frames rather than in wall-clock time and the
/// same run delivers on the same frame (a 100 ms link is 6 frames at 60 Hz) in `cargo test` and in `spark test`.
#[derive(Clone)]
pub struct LoopbackNet {
    hub: Arc<Mutex<Hub>>,
    conditioner: LinkConditioner,
}

impl LoopbackNet {
    pub fn new(conditioner: LinkConditioner) -> Self {
        Self { hub: Arc::new(Mutex::new(Hub { next: 1, ..Default::default() })), conditioner }
    }

    /// A new endpoint, not connected to anyone yet.
    pub fn endpoint(&self) -> Loopback {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let id = h.next;
        h.next += 1;
        h.boxes.insert(id, Vec::new());
        Loopback {
            id,
            hub: self.hub.clone(),
            cond: self.conditioner,
            rng: Rng(self.conditioner.seed.max(1) ^ u64::from(id)),
            last_seq: BTreeMap::new(),
            stats: BTreeMap::new(),
        }
    }

    /// Makes time virtual: from now on the network moves only when [`LoopbackNet::advance`] is called, and packets
    /// are due at that virtual time instead of in wall-clock time. The virtual time continues where real time was, so
    /// calling this late never strands packets that are already in flight.
    ///
    /// This is what makes lag reproducible in a test that steps frames faster than real time: at 60 Hz a 100 ms link
    /// delivers exactly 6 frames later, run after run.
    pub fn pause_clock(&self) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        if h.clock.is_none() {
            h.clock = Some(h.started.elapsed());
        }
    }

    /// Moves the paused clock forward by `d`; packets whose due time has passed arrive on the next [`Transport::poll`].
    /// While the clock is real time (no [`LoopbackNet::pause_clock`]) this does nothing.
    pub fn advance(&self, d: Duration) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(clock) = h.clock.as_mut() {
            *clock += d;
        }
    }

    /// Whether the endpoint `id` still exists (it was not dropped).
    pub fn is_open(&self, id: PeerId) -> bool {
        self.hub.lock().unwrap_or_else(|e| e.into_inner()).boxes.contains_key(&id)
    }

    /// Connects two endpoints: both get `Connected`.
    pub fn connect(&self, a: &Loopback, b: &Loopback) {
        self.connect_ids(a.id, b.id);
    }

    /// [`LoopbackNet::connect`] by endpoint ids (one of them may be owned by someone else, e.g. a host).
    pub fn connect_ids(&self, a: PeerId, b: PeerId) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        h.links.entry(a).or_default().push(b);
        h.links.entry(b).or_default().push(a);
        h.events.entry(a).or_default().push_back(TransportEvent::Connected(b));
        h.events.entry(b).or_default().push_back(TransportEvent::Connected(a));
    }

    /// Breaks the link between two endpoints as the network would: both get `Disconnected(reason)` (`"timeout"` for a
    /// link that died), what was in flight between them is lost.
    pub fn cut(&self, a: PeerId, b: PeerId, reason: &str) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        for (x, y) in [(a, b), (b, a)] {
            if let Some(l) = h.links.get_mut(&x) {
                l.retain(|p| *p != y);
            }
            if let Some(m) = h.boxes.get_mut(&x) {
                m.retain(|p| p.from != y);
            }
            h.events.entry(x).or_default().push_back(TransportEvent::Disconnected(y, reason.to_string()));
        }
    }
}

/// One endpoint of a [`LoopbackNet`]. Its own id is [`Loopback::id`]; it addresses others by theirs.
pub struct Loopback {
    id: PeerId,
    hub: Arc<Mutex<Hub>>,
    cond: LinkConditioner,
    rng: Rng,
    /// Newest sequenced packet number seen from each peer.
    last_seq: BTreeMap<PeerId, u64>,
    stats: BTreeMap<PeerId, LinkStats>,
}

impl Loopback {
    pub fn id(&self) -> PeerId {
        self.id
    }
}

impl Transport for Loopback {
    fn address(&self, _: PeerId) -> Option<std::net::IpAddr> {
        Some(std::net::Ipv4Addr::LOCALHOST.into())
    }

    fn now(&self) -> Instant {
        let h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        h.started + h.now()
    }

    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        if bytes.len() > MAX_PAYLOAD {
            return Err(NetError::TooBig { bytes: bytes.len(), max: MAX_PAYLOAD });
        }
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let now = h.now();
        if !h.links.get(&self.id).is_some_and(|l| l.contains(&peer)) {
            return Err(NetError::UnknownPeer(peer));
        }
        let s = self.stats.entry(peer).or_default();
        s.bytes_sent += bytes.len() as u64;
        s.rtt = self.cond.latency * 2;
        let reliable = channel == Channel::Reliable;
        let lost = !reliable && self.rng.next() < self.cond.loss;
        let copies = if lost {
            0
        } else if !reliable && self.rng.next() < self.cond.duplicate {
            2
        } else {
            1
        };
        if !reliable {
            let tally = h.loss.entry((self.id, peer)).or_default();
            tally.1 += 1;
            if lost {
                tally.0 += 1;
            }
        }
        // Duplication delays another copy of the same sequence, not a new update.
        // Otherwise a delayed clock can be sampled twice, unlike on UDP.
        h.order += 1;
        let order = h.order;
        for _ in 0..copies {
            // Reliable packets keep their order: they share the latency without jitter.
            let jitter = if reliable { Duration::ZERO } else { self.cond.jitter.mul_f32(self.rng.next()) };
            let packet = InFlight { due: now + self.cond.latency + jitter, order, from: self.id, channel, bytes: bytes.to_vec() };
            h.boxes.entry(peer).or_default().push(packet);
        }
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<TransportEvent>) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let now = h.now();
        if let Some(events) = h.events.get_mut(&self.id) {
            out.extend(events.drain(..));
        }
        let Some(mailbox) = h.boxes.get_mut(&self.id) else { return };
        let mut due: Vec<InFlight> = Vec::new();
        let mut i = 0;
        while i < mailbox.len() {
            if mailbox[i].due <= now { due.push(mailbox.swap_remove(i)) } else { i += 1 }
        }
        due.sort_by_key(|p| (p.due, p.order));
        for p in due {
            if p.channel == Channel::Sequenced {
                let last = self.last_seq.entry(p.from).or_insert(0);
                if p.order <= *last {
                    continue;
                }
                *last = p.order;
            }
            self.stats.entry(p.from).or_default().bytes_received += p.bytes.len() as u64;
            out.push(TransportEvent::Packet(p.from, p.channel, p.bytes));
        }
    }

    fn disconnect(&mut self, peer: PeerId, reason: &str) {
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        let me = self.id;
        if let Some(l) = h.links.get_mut(&me) {
            l.retain(|p| *p != peer);
        }
        if let Some(l) = h.links.get_mut(&peer) {
            l.retain(|p| *p != me);
        }
        h.events.entry(peer).or_default().push_back(TransportEvent::Disconnected(me, reason.to_string()));
        h.events.entry(me).or_default().push_back(TransportEvent::Disconnected(peer, reason.to_string()));
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        let mut stats = self.stats.get(&peer).copied();
        let h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(lost, sent)) = h.loss.get(&(peer, self.id)) {
            let stats = stats.get_or_insert_with(LinkStats::default);
            if sent > 0 {
                stats.loss = lost as f32 / sent as f32;
            }
        }
        stats
    }

    fn peers(&self) -> Vec<PeerId> {
        self.hub.lock().unwrap_or_else(|e| e.into_inner()).links.get(&self.id).cloned().unwrap_or_default()
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        for p in self.peers() {
            self.disconnect(p, "closed");
        }
        // The endpoint is gone: nothing more arrives for it ([`LoopbackNet::is_open`] says so).
        let mut h = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        h.boxes.remove(&self.id);
        h.events.remove(&self.id);
        h.links.remove(&self.id);
    }
}
