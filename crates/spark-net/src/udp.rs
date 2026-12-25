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
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use web_time::Instant;

use crate::meet::{self, Datagrams, Heard, Party, Room, ServerAddress, ServerState};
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
    /// Something sealed arrived: the other side uses this way.
    proven: bool,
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
            proven: false,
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
        ways: Vec<Way>,
        /// The way that answered first, and when it last did: the others are quiet unless it falls silent.
        chosen: Option<(SocketAddr, Instant)>,
        nonce: u64,
        accepted: bool,
        last_try: Instant,
        started: Instant,
        /// Used up by the connection.
        own: Option<Exchange>,
        pin: Pin,
        /// Addresses of the host that are names, until all of them are looked up.
        names: Option<Names>,
        /// Why a way did not lead to the host.
        trouble: Option<String>,
        /// What a host said that does not want this client, and when.
        refused: Option<(String, Instant)>,
    },
}

/// Names that are being looked up, which can take seconds and must not hold up a frame.
struct Names {
    answers: Receiver<Result<SocketAddr, String>>,
    left: usize,
}

impl Names {
    fn look_up(names: Vec<String>) -> Option<Self> {
        let (tell, answers) = channel();
        let left = names.len();
        for name in names {
            let tell = tell.clone();
            let look = move || {
                let found = name.to_socket_addrs().map(|all| all.collect::<Vec<_>>());
                let _ = tell.send(match found {
                    // Hosts listen on IPv4.
                    Ok(all) => {
                        let best = all.iter().find(|a| a.is_ipv4()).or(all.first()).copied();
                        best.ok_or_else(|| format!("'{name}' has no address"))
                    }
                    Err(e) => Err(format!("'{name}' was not found: {e}")),
                });
            };
            // Without a thread the answer is missing, and `answers` says so when it is closed.
            let _ = std::thread::Builder::new().name("spark lookup".into()).spawn(look);
        }
        (left > 0).then_some(Self { answers, left })
    }
}

/// A socket for datagrams to `to`.
fn socket_for(to: Option<SocketAddr>, only_here: bool) -> Result<UdpSocket, NetError> {
    let local = match (to.is_none_or(|a| a.is_ipv4()), only_here) {
        (true, true) => "127.0.0.1:0",
        (false, true) => "[::1]:0",
        (true, false) => "0.0.0.0:0",
        (false, false) => "[::]:0",
    };
    let socket = UdpSocket::bind(local).map_err(|e| NetError::Io(e.to_string()))?;
    socket.set_nonblocking(true).map_err(|e| NetError::Io(e.to_string()))?;
    Ok(socket)
}

/// The address in a text without asking anybody; `None` = a name. `Err` = neither.
fn address_of(text: &str) -> Result<Option<SocketAddr>, String> {
    if let Ok(at) = text.parse() {
        return Ok(Some(at));
    }
    let port = text.rsplit_once(':').filter(|(host, _)| !host.is_empty()).and_then(|(host, port)| Some((host, port.parse::<u16>().ok()?)));
    match port {
        Some(("localhost", port)) => Ok(Some((Ipv4Addr::LOCALHOST, port).into())),
        Some(_) => Ok(None),
        None => Err(format!("'{text}' is no address (expected host:port)")),
    }
}

/// An address the host may answer at.
struct Way {
    to: SocketAddr,
    /// Of the host, for this address.
    cookie: [u8; COOKIE],
    /// Not before this.
    from: Instant,
}

impl Way {
    fn new(to: SocketAddr, from: Instant) -> Self {
        Self { to, cookie: [0; COOKIE], from }
    }
}

/// Every way to a host (ADR 0020); they are tried together.
#[derive(Clone, Debug, Default)]
pub struct Route {
    /// `host:port`, the most likely first.
    pub addresses: Vec<String>,
    /// The meeting server, and the name of the host there.
    pub meeting: Option<(ServerAddress, Room)>,
}

impl Route {
    pub fn to(address: &str) -> Self {
        Self { addresses: vec![address.to_owned()], meeting: None }
    }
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
    socket: Box<dyn Datagrams>,
    /// The way to the meeting server.
    party: Option<Party>,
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
/// ... when a meeting server has to introduce it first.
const MEETING_TIMEOUT: Duration = Duration::from_secs(12);
/// The other ways have this long to answer before the server carries everything.
const RELAY_AFTER: Duration = Duration::from_millis(1200);
const MAX_WAYS: usize = 24;
/// One host refused: the others have this long, for it may not be the right one.
const REFUSED: Duration = Duration::from_secs(3);
/// A way that answered and then says nothing for this long is not the only one any more.
const CHOICE: Duration = Duration::from_secs(1);

/// More networks than this are not worth trying.
const MAX_PLACES: usize = 5;

/// The addresses of this computer in its networks, a VPN between players among them, the most likely first.
pub fn local_ips() -> Vec<Ipv4Addr> {
    #[cfg(unix)]
    let all = nix::ifaddrs::getifaddrs().into_iter().flatten().filter_map(|i| Some(i.address?.as_sockaddr_in()?.ip()));
    // Windows answers for its own name with every address it has.
    #[cfg(windows)]
    let all =
        std::env::var("COMPUTERNAME").ok().and_then(|name| (name, 0).to_socket_addrs().ok()).into_iter().flatten().filter_map(|a| match a
            .ip()
        {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        });
    let mut ips: Vec<Ipv4Addr> = all.chain(routed_ip()).filter(|ip| !ip.is_loopback() && !ip.is_link_local()).collect();
    // Home routers use the first range; the last one is mostly that of virtual machines and tunnels.
    ips.sort_by_key(|ip| (![192, 10].contains(&ip.octets()[0]), ip.octets()[0] == 172, *ip));
    ips.dedup();
    ips.truncate(MAX_PLACES);
    ips
}

/// The address the way to the internet starts at, which may be a VPN. Nothing is sent to find it out.
fn routed_ip() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // A documentation address: only the route is looked up.
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Where others in the same networks reach this socket.
fn places_of(socket: &dyn Datagrams) -> Vec<SocketAddrV4> {
    let Ok(SocketAddr::V4(bound)) = socket.local_addr() else { return Vec::new() };
    let ips = if bound.ip().is_unspecified() { local_ips() } else { vec![*bound.ip()] };
    ips.into_iter().filter(|ip| !ip.is_loopback()).map(|ip| SocketAddrV4::new(ip, bound.port())).collect()
}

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
        Ok(Self::host_over(Box::new(socket), max_peers, secret))
    }

    /// [`Udp::host_as`] on a socket that is there already.
    pub fn host_over(socket: Box<dyn Datagrams>, max_peers: usize, secret: Option<[u8; 32]>) -> Self {
        Self {
            socket,
            party: None,
            role: Role::Host { max_peers, next_id: SERVER + 1, identity: Identity::new(secret), started: Instant::now() },
            conns: BTreeMap::new(),
            addrs: HashMap::new(),
            events: Vec::new(),
            conditioner: None,
            connect_tries: BTreeMap::new(),
            dropped: 0,
        }
    }

    /// Tells a meeting server about this host, so that guests behind routers find it.
    pub fn meet_at(&mut self, server: ServerAddress) {
        let own = places_of(self.socket.as_ref());
        self.party = Some(Party::host(server, own, Instant::now()));
    }

    /// Starts connecting to a host; `Connected(SERVER)` comes from `poll` when it answered, `Disconnected` when it
    /// refused or did not answer within [`CONNECT_TIMEOUT`].
    pub fn connect(addr: &str) -> Result<Self, NetError> {
        Self::connect_to(addr, Pin::default())
    }

    /// [`Udp::connect`] to the host with the key in `pin` only.
    pub fn connect_to(addr: &str, pin: Pin) -> Result<Self, NetError> {
        Self::connect_by(&Route::to(addr), pin)
    }

    /// Connects by whichever way answers first.
    pub fn connect_by(route: &Route, pin: Pin) -> Result<Self, NetError> {
        let (mut found, mut names) = (Vec::new(), Vec::new());
        let mut why = None;
        for addr in &route.addresses {
            match address_of(addr) {
                Ok(Some(at)) if meet::channel_of(at).is_none() => found.push(at),
                Ok(Some(_)) => why = Some(format!("'{addr}' is no address of a host")),
                Ok(None) => names.push(addr.clone()),
                Err(e) => why = Some(e),
            }
        }
        // One bad address does not matter while there is another way.
        if let Some(why) = why.filter(|_| found.is_empty() && names.is_empty() && route.meeting.is_none()) {
            return Err(NetError::Io(why));
        }
        // A local match should not expose the client's ephemeral port on other interfaces.
        let here = !found.is_empty() && found.iter().all(|a| a.ip().is_loopback()) && route.meeting.is_none();
        let here = here && names.is_empty();
        let socket = socket_for(found.first().copied().filter(|_| route.meeting.is_none()), here)?;
        let mut udp = Self::connect_over(Box::new(socket), found, route.meeting.clone(), pin);
        if let Role::Client { names: waiting, .. } = &mut udp.role {
            *waiting = Names::look_up(names);
        }
        Ok(udp)
    }

    /// Adds the ways that needed a look at the name.
    fn hear_names(&mut self, now: Instant) {
        let Role::Client { ways, names, trouble, accepted: false, .. } = &mut self.role else { return };
        let Some(waiting) = names else { return };
        loop {
            let answer = match waiting.answers.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    waiting.left = 0;
                    Err("the address of the host cannot be looked up".into())
                }
            };
            waiting.left = waiting.left.saturating_sub(1);
            let old = self.socket.local_addr().is_ok_and(|a| a.is_ipv4());
            match answer {
                Ok(to) if ways.iter().any(|w| w.to == to) => {}
                Ok(to) if to.is_ipv4() == old => ways.push(Way::new(to, now)),
                // Nothing was sent from this socket yet: it may be one for IPv6 as well.
                Ok(to) if ways.is_empty() && self.party.is_none() => match socket_for(Some(to), false) {
                    Ok(socket) => {
                        self.socket = Box::new(socket);
                        ways.push(Way::new(to, now));
                    }
                    Err(e) => *trouble = Some(e.to_string()),
                },
                Ok(_) => {}
                Err(why) => *trouble = Some(why),
            }
            if waiting.left == 0 {
                *names = None;
                break;
            }
        }
        if ways.is_empty() && self.party.is_none() {
            let why = trouble.take().unwrap_or_else(|| "the host has no address".into());
            self.give_up(why);
        }
    }

    /// The end of an attempt to connect.
    fn give_up(&mut self, why: String) {
        let Role::Client { accepted, .. } = &mut self.role else { return };
        if !std::mem::replace(accepted, true) {
            self.events.push(TransportEvent::Disconnected(SERVER, why));
        }
    }

    /// [`Udp::connect_by`] on a socket that is there already.
    pub fn connect_over(socket: Box<dyn Datagrams>, to: Vec<SocketAddr>, meeting: Option<(ServerAddress, Room)>, pin: Pin) -> Self {
        let now = Instant::now();
        let old = socket.local_addr().is_ok_and(|a| a.is_ipv4());
        let party = meeting.map(|(server, room)| Party::guest(server, room, places_of(socket.as_ref()), now));
        let mut ways: Vec<Way> = Vec::new();
        for to in to {
            if to.is_ipv4() == old && ways.iter().all(|w| w.to != to) {
                ways.push(Way::new(to, now));
            }
        }
        let mut udp = Self {
            socket,
            party,
            role: Role::Client {
                ways,
                chosen: None,
                nonce: u64::from_le_bytes(random()),
                accepted: false,
                last_try: now.checked_sub(CONNECT_EVERY).unwrap_or(now),
                started: now,
                own: Some(Exchange::start()),
                pin,
                names: None,
                trouble: None,
                refused: None,
            },
            conns: BTreeMap::new(),
            addrs: HashMap::new(),
            events: Vec::new(),
            conditioner: None,
            connect_tries: BTreeMap::new(),
            dropped: 0,
        };
        udp.try_connect(now);
        udp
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
        self.emit(to, bytes);
    }

    /// Puts a datagram on its way, a relayed one by the meeting server.
    fn emit(&self, to: SocketAddr, bytes: &[u8]) {
        let Some(channel) = meet::channel_of(to) else {
            let _ = self.socket.send_to(bytes, to);
            return;
        };
        if let Some(server) = self.party.as_ref().and_then(Party::server) {
            let _ = self.socket.send_to(&meet::wrap(channel, bytes), server);
        }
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
            self.emit(d.to, &d.bytes);
        }
    }

    fn try_connect(&mut self, now: Instant) {
        let Role::Client { ways, chosen, nonce, accepted: false, last_try, own: Some(own), .. } = &mut self.role else { return };
        if now.duration_since(*last_try) < CONNECT_EVERY {
            return;
        }
        *last_try = now;
        *chosen = chosen.filter(|(_, answered)| now.duration_since(*answered) < CHOICE);
        let mut out = Vec::new();
        for way in ways.iter().filter(|w| w.from <= now && chosen.is_none_or(|(to, _)| to == w.to)) {
            let mut d = vec![CONNECT];
            d.extend_from_slice(MAGIC);
            d.extend_from_slice(&UDP_PROTOCOL.to_le_bytes());
            d.extend_from_slice(&nonce.to_le_bytes());
            d.extend_from_slice(&own.public);
            d.extend_from_slice(&way.cookie);
            d.resize(GREETING, 0);
            out.push((way.to, d));
        }
        for (to, d) in out {
            self.raw_send(to, &d);
        }
    }

    /// Sends what the meeting server has to hear, and what opens the own router.
    fn tend_party(&mut self, now: Instant) {
        let identity = match &self.role {
            Role::Host { identity, .. } => Some(identity),
            // Only until the guest is there; the relay needs no more than the traffic itself.
            Role::Client { accepted: true, .. } if !self.party.as_ref().is_some_and(Party::is_lost) => return,
            Role::Client { .. } => None,
        };
        let Some(party) = &mut self.party else { return };
        let (out, trouble) = party.poll(identity, now);
        for (to, d) in out {
            self.raw_send(to, &d);
        }
        if let Some(why) = trouble {
            self.no_meeting(why);
        }
    }

    fn no_meeting(&mut self, why: String) {
        log::warn!("net: {why}");
        let Role::Client { ways, accepted, names, trouble, .. } = &mut self.role else { return };
        // Without another way there is nothing to wait for.
        if ways.is_empty() && names.is_none() && !std::mem::replace(accepted, true) {
            self.events.push(TransportEvent::Disconnected(SERVER, why));
        } else {
            *trouble = Some(why);
        }
    }

    /// A datagram of the meeting server.
    fn on_meeting(&mut self, d: &[u8], now: Instant) {
        let Some(party) = &mut self.party else { return };
        match party.hear(d, now) {
            Heard::Nothing => {}
            Heard::Relayed(peer) => self.handle(peer, &d[9..], now),
            Heard::Refused(why) => self.no_meeting(why),
            Heard::Met { channel, key, addresses } => {
                let Role::Client { ways, accepted: false, pin, .. } = &mut self.role else { return };
                // Who came by a code has the key only from the server; an invite brought its own.
                pin.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(key);
                for to in addresses {
                    if ways.iter().all(|w| w.to != to) {
                        ways.push(Way::new(to, now));
                    }
                }
                ways.push(Way::new(meet::relayed(channel), now + RELAY_AFTER));
            }
        }
    }

    /// What the meeting server said to this host; `None` without one.
    pub fn meeting(&self) -> Option<&ServerState> {
        self.party.as_ref()?.state()
    }

    /// Names one more address of this host to the meeting server.
    pub fn offer(&mut self, address: SocketAddrV4) {
        if let Some(party) = &mut self.party {
            party.offer(address);
        }
    }

    /// Whether the meeting server carries what goes to a peer.
    pub fn is_relayed(&self, peer: PeerId) -> bool {
        self.conns.get(&peer).is_some_and(|c| meet::channel_of(c.addr).is_some())
    }

    /// A datagram, from wherever it came.
    fn arrived(&mut self, from: SocketAddr, d: &[u8], now: Instant) {
        if self.party.as_ref().and_then(Party::server) == Some(from) {
            self.on_meeting(d, now);
        } else if let Role::Client { ways, accepted: false, .. } = &mut self.role
            && self.party.as_ref().is_some_and(|p| p.is_punch(d))
        {
            // The router of the host used another port for this guest than for the server: here it is.
            if ways.len() < MAX_WAYS && ways.iter().all(|w| w.to != from) {
                ways.push(Way::new(from, now));
            }
        } else {
            self.handle(from, d, now);
        }
    }

    /// Drops a connection; false when there was none.
    fn forget(&mut self, peer: PeerId) -> bool {
        let Some(c) = self.conns.remove(&peer) else { return false };
        if c.proven {
            self.addrs.remove(&c.addr);
        } else {
            self.addrs.retain(|_, p| *p != peer);
        }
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
                if !std::mem::replace(&mut c.proven, true) {
                    c.addr = from;
                    self.addrs.retain(|at, p| *p != peer || *at == from);
                }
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
        // The same client by another way. The one it speaks on first stays: nobody who saw the greeting can pull the
        // connection away.
        if let Some((peer, c)) = self.conns.iter_mut().find(|(_, c)| c.nonce == nonce) {
            if !c.proven {
                let (peer, d) = (*peer, c.accept.clone());
                self.addrs.insert(from, peer);
                self.raw_send(from, &d);
            }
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
        let Role::Client { ways, chosen, nonce, accepted: false, last_try, .. } = &mut self.role else { return };
        let Some(new) = rest.get(8..8 + COOKIE) else { return };
        let Some(way) = ways.iter_mut().find(|w| w.to == from) else { return };
        // The same cookie again answers an older CONNECT: the next one is on its way.
        if read_u64_le(rest, 0) != Some(*nonce) || new == way.cookie {
            return;
        }
        way.cookie.copy_from_slice(new);
        if chosen.get_or_insert((from, now)).0 != from {
            return;
        }
        *last_try = now.checked_sub(CONNECT_EVERY).unwrap_or(now);
        self.try_connect(now);
    }

    fn on_answer(&mut self, kind: u8, from: SocketAddr, rest: &[u8], now: Instant) {
        let Role::Client { ways, chosen, nonce, accepted, own, pin, names, refused, .. } = &mut self.role else { return };
        if ways.iter().all(|w| w.to != from) || *accepted || read_u64_le(rest, 0) != Some(*nonce) {
            return;
        }
        if kind == REFUSE {
            let reason: String = String::from_utf8_lossy(&rest[8..]).chars().filter(|c| !c.is_control()).take(200).collect();
            // Not signed: it may be the game of somebody else at an address the host has in its own network.
            ways.retain(|w| w.to != from);
            *chosen = chosen.filter(|(to, _)| *to != from);
            refused.get_or_insert_with(|| (format!("refused: {reason}"), now));
            if ways.is_empty() && names.is_none() && self.party.as_ref().is_none_or(Party::is_met) {
                self.give_up(format!("refused: {reason}"));
            }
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
                // Another computer may have the address the host has in its own network: the right one is elsewhere.
                if ways.len() > 1 || self.party.is_some() {
                    ways.retain(|w| w.to != from);
                    *chosen = chosen.filter(|(to, _)| *to != from);
                    return;
                }
                drop(pin);
                self.give_up("another host answers at this address (its key differs)".into());
                return;
            }
        }
        let Some(seal) = own.take().and_then(|own| greeting.finish(own, &fresh)) else { return };
        *accepted = true;
        let (addr, n) = (from, *nonce);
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
        self.hear_names(now);
        self.tend_party(now);
        self.try_connect(now);
        let patience = Transport::patience(self);
        if let Role::Client { started, names, trouble, refused, .. } = &mut self.role
            && (now.duration_since(*started) > patience || refused.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > REFUSED))
        {
            if names.is_some() {
                *trouble = Some("its name is still being looked up".into());
            }
            let silent =
                || trouble.take().map_or_else(|| "the host did not answer".into(), |why| format!("the host did not answer, and {why}"));
            let why = refused.take().map(|(why, _)| why).unwrap_or_else(silent);
            self.give_up(why);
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

    fn queued(&self, peer: PeerId) -> usize {
        self.conns.get(&peer).map_or(0, |c| c.queue_bytes)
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
                Ok((n, from)) => self.arrived(from, &buf[..n], now),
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

    fn patience(&self) -> Duration {
        if self.party.is_some() { MEETING_TIMEOUT } else { CONNECT_TIMEOUT }
    }

    fn tend(&mut self) {
        if self.party.is_none() {
            return;
        }
        let now = Instant::now();
        let mut buf = [0u8; MTU + 64];
        for _ in 0..MAX_DATAGRAMS_PER_POLL {
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) if self.party.as_ref().and_then(Party::server) == Some(from) => {
                    // Guests knock again when this host is ready for them.
                    if !meet::is_relay(&buf[..n]) {
                        self.on_meeting(&buf[..n], now);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                _ => {}
            }
        }
        self.tend_party(now);
    }

    fn is_relayed(&self, peer: PeerId) -> bool {
        Udp::is_relayed(self, peer)
    }

    fn meeting(&self) -> Option<ServerState> {
        Udp::meeting(self).cloned()
    }

    fn offer(&mut self, address: SocketAddrV4) {
        Udp::offer(self, address);
    }

    fn peers(&self) -> Vec<PeerId> {
        self.conns.keys().copied().collect()
    }
}

/// [`crate::Links`] over UDP.
pub struct Links {
    pub route: Route,
    pub pin: Pin,
}

impl crate::Links for Links {
    fn dial(&mut self) -> Result<(Box<dyn Transport>, PeerId), String> {
        // Who came by a code comes back to this very host, even if the code belongs to another one by now.
        if let (Some((_, room)), Some(key)) = (&mut self.route.meeting, *self.pin.lock().unwrap_or_else(|e| e.into_inner())) {
            *room = Room::Key(key);
        }
        let udp = Udp::connect_by(&self.route, self.pin.clone()).map_err(|e| e.to_string())?;
        Ok((Box::new(udp), SERVER))
    }

    fn aim(&mut self, addr: &str, key: Option<&str>) -> Result<(), String> {
        let key = key.ok_or("no key")?.parse()?;
        self.route.addresses = vec![addr.to_string()];
        // Every successor registers with its own key.
        if let Some((_, room)) = &mut self.route.meeting {
            *room = Room::Key(key);
        }
        self.pin = Arc::new(Mutex::new(Some(key)));
        Ok(())
    }

    fn listen(&mut self, players: u32, web: bool) -> Result<(Box<dyn Transport>, u16), String> {
        // A match on one machine stays on it.
        let first = self.route.addresses.first().filter(|_| self.route.meeting.is_none());
        let local = first.and_then(|a| address_of(a).ok()?).is_some_and(|a| a.ip().is_loopback());
        let room = crate::room_for(players);
        // The TCP port of the same number may be taken: another number is as good.
        let mut tries = 0;
        loop {
            let mut udp = Udp::host(if local { "127.0.0.1:0" } else { "0.0.0.0:0" }, room).map_err(|e| e.to_string())?;
            if let Some((server, _)) = &self.route.meeting {
                udp.meet_at(server.clone());
            }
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
        if let (Role::Host { identity, .. }, Some(party)) = (&self.role, &self.party)
            && let Some((to, d)) = party.leave(identity)
        {
            let _ = self.socket.send_to(&d, to);
        }
    }
}
