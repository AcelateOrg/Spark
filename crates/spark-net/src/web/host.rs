//! The host's side: a listener and its connections, read and written without waiting by the thread that polls.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::time::Duration;

use tungstenite::handshake::server::NoCallback;
use tungstenite::handshake::{HandshakeError, MidHandshake, server::ServerHandshake};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, Message, WebSocket};
use web_time::Instant;

use super::{BYE, Frame, PING, PONG, frame, kind_of};
use crate::meet::ServerState;
use crate::secure::HostKey;
use crate::transport::{Channel, LinkStats, MAX_PAYLOAD, NetError, PeerId, Transport, TransportEvent};
use crate::udp::{TIMEOUT, Udp};

/// Peers of this transport have this bit, those of UDP do not.
const WEB: PeerId = 1 << 31;
/// A new connection has this long to become a WebSocket.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// Connections that may be in the middle of it.
const MAX_SHAKING: usize = 64;
/// ... and how many of them from one address.
const MAX_SHAKING_FROM_ONE: usize = 8;
const PING_EVERY: Duration = Duration::from_millis(500);
/// Bytes that wait for a slow player; more: it is too slow.
const MAX_QUEUE_BYTES: usize = 4 * 1024 * 1024;
/// Messages and bytes read from one player in one poll. The session disconnects a player long before.
const MAX_MESSAGES_PER_POLL: usize = 4096;
const MAX_BYTES_PER_POLL: usize = 4 * 1024 * 1024;

type Shaking = MidHandshake<ServerHandshake<TcpStream, NoCallback>>;

struct Conn {
    socket: WebSocket<TcpStream>,
    addr: SocketAddr,
    last_heard: Instant,
    last_ping: Instant,
    /// The system did not take everything that was written.
    behind: bool,
    stats: LinkStats,
}

impl Conn {
    /// `Err` = the link is broken, or the player reads too slowly.
    fn write(&mut self, message: Vec<u8>) -> Result<(), NetError> {
        let size = message.len();
        match self.socket.write(Message::binary(message)) {
            Ok(()) => {}
            Err(Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => self.behind = true,
            Err(Error::WriteBufferFull(_)) => return Err(NetError::TooSlow { messages: 0, bytes: MAX_QUEUE_BYTES }),
            Err(_) => return Err(NetError::Closed),
        }
        self.stats.bytes_sent += size as u64;
        Ok(())
    }

    fn flush(&mut self) {
        // A broken link is found by the next read.
        self.behind = matches!(self.socket.flush(), Err(Error::Io(e)) if e.kind() == ErrorKind::WouldBlock);
    }
}

/// Listens for players in browsers.
pub struct WebHost {
    listener: TcpListener,
    max_peers: usize,
    shaking: Vec<(Instant, IpAddr, Shaking)>,
    conns: BTreeMap<PeerId, Conn>,
    next: PeerId,
    started: Instant,
    events: Vec<TransportEvent>,
}

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_PAYLOAD + 1))
        .max_frame_size(Some(MAX_PAYLOAD + 1))
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_QUEUE_BYTES)
}

impl WebHost {
    pub fn listen(addr: SocketAddr, max_peers: usize) -> Result<Self, NetError> {
        let failed = |e: std::io::Error| NetError::Io(format!("cannot listen for browsers on {addr} (TCP): {e}"));
        let listener = TcpListener::bind(addr).map_err(failed)?;
        listener.set_nonblocking(true).map_err(failed)?;
        Ok(Self {
            listener,
            max_peers,
            shaking: Vec::new(),
            conns: BTreeMap::new(),
            next: WEB | 1,
            started: Instant::now(),
            events: Vec::new(),
        })
    }

    fn accept(&mut self, now: Instant) {
        for _ in 0..MAX_SHAKING {
            let Ok((stream, from)) = self.listener.accept() else { break };
            let same = self.shaking.iter().filter(|(_, ip, _)| *ip == from.ip()).count();
            // Dropping the stream closes it.
            if self.shaking.len() >= MAX_SHAKING || same >= MAX_SHAKING_FROM_ONE || self.conns.len() >= self.max_peers {
                continue;
            }
            if stream.set_nonblocking(true).is_err() || stream.set_nodelay(true).is_err() {
                continue;
            }
            let result = tungstenite::accept_with_config(stream, Some(config()));
            self.shook(now, from.ip(), result);
        }
        for (since, ip, shaking) in std::mem::take(&mut self.shaking) {
            if now.duration_since(since) < HANDSHAKE {
                self.shook(since, ip, shaking.handshake());
            }
        }
    }

    fn shook(
        &mut self,
        since: Instant,
        ip: IpAddr,
        result: Result<WebSocket<TcpStream>, HandshakeError<ServerHandshake<TcpStream, NoCallback>>>,
    ) {
        match result {
            Ok(socket) => {
                let Ok(addr) = socket.get_ref().peer_addr() else { return };
                let now = Instant::now();
                let peer = self.next;
                self.next = WEB | self.next.wrapping_add(1);
                let conn = Conn { socket, addr, last_heard: now, last_ping: now, behind: false, stats: LinkStats::default() };
                self.conns.insert(peer, conn);
                self.events.push(TransportEvent::Connected(peer));
            }
            Err(HandshakeError::Interrupted(more)) => self.shaking.push((since, ip, more)),
            Err(HandshakeError::Failure(e)) => log::debug!("net: {ip} is not a player: {e}"),
        }
    }

    fn millis(&self, now: Instant) -> u32 {
        now.duration_since(self.started).as_millis() as u32
    }

    /// Reads what one player sent. `Some` = it is gone, for this reason.
    fn hear(&mut self, peer: PeerId, now: Instant) -> Option<String> {
        let time = self.millis(now);
        let conn = self.conns.get_mut(&peer)?;
        let mut taken = 0;
        for _ in 0..MAX_MESSAGES_PER_POLL {
            if taken > MAX_BYTES_PER_POLL {
                break;
            }
            let message = match conn.socket.read() {
                Ok(message) => message,
                Err(Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => break,
                // The page was closed. Any other end is a lost link, and the player may come back.
                Err(Error::ConnectionClosed) => return Some("closed".into()),
                Err(_) => return Some("timeout".into()),
            };
            conn.last_heard = now;
            let bytes = match &message {
                Message::Binary(bytes) => bytes,
                Message::Close(_) => return Some("closed".into()),
                _ => continue,
            };
            conn.stats.bytes_received += bytes.len() as u64;
            taken += bytes.len();
            match super::read(bytes) {
                Some(Frame::Packet(channel, data)) => self.events.push(TransportEvent::Packet(peer, channel, data.to_vec())),
                Some(Frame::Ping(sent)) => {
                    let answer = frame(PONG, sent);
                    let _ = conn.write(answer);
                }
                Some(Frame::Pong(sent)) => {
                    let rtt = Duration::from_millis(u64::from(time.wrapping_sub(sent).min(10_000)));
                    let old = conn.stats.rtt;
                    conn.stats.rtt = if old.is_zero() { rtt } else { (old * 7 + rtt) / 8 };
                }
                Some(Frame::Bye(reason)) => return Some(if reason.is_empty() { "closed".into() } else { reason }),
                None => return Some("a packet of another protocol".into()),
            }
        }
        (now.duration_since(conn.last_heard) > TIMEOUT).then(|| "timeout".into())
    }
}

impl Transport for WebHost {
    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        if bytes.len() > MAX_PAYLOAD {
            return Err(NetError::TooBig { bytes: bytes.len(), max: MAX_PAYLOAD });
        }
        let conn = self.conns.get_mut(&peer).ok_or(NetError::UnknownPeer(peer))?;
        if conn.behind && channel != Channel::Reliable {
            return Ok(()); // it may be lost, and a newer one is on its way
        }
        conn.write(frame(kind_of(channel), bytes))
    }

    fn poll(&mut self, out: &mut Vec<TransportEvent>) {
        let now = Instant::now();
        self.accept(now);
        let time = self.millis(now);
        for peer in self.peers() {
            if let Some(reason) = self.hear(peer, now) {
                self.conns.remove(&peer);
                self.events.push(TransportEvent::Disconnected(peer, reason));
                continue;
            }
            let Some(conn) = self.conns.get_mut(&peer) else { continue };
            if now.duration_since(conn.last_ping) >= PING_EVERY {
                conn.last_ping = now;
                let _ = conn.write(frame(PING, &time.to_le_bytes()));
            }
            conn.flush();
        }
        out.append(&mut self.events);
    }

    fn disconnect(&mut self, peer: PeerId, reason: &str) {
        if let Some(mut conn) = self.conns.remove(&peer) {
            let _ = conn.write(frame(BYE, reason.as_bytes()));
            let _ = conn.socket.close(None);
            let _ = conn.socket.flush();
        }
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        self.conns.get(&peer).map(|c| c.stats)
    }

    fn queued(&self, peer: PeerId) -> usize {
        // How much waits is not known, only that the system took no more.
        self.conns.get(&peer).map_or(0, |c| if c.behind { MAX_QUEUE_BYTES } else { 0 })
    }

    fn address(&self, peer: PeerId) -> Option<IpAddr> {
        self.conns.get(&peer).map(|c| c.addr.ip())
    }

    fn peers(&self) -> Vec<PeerId> {
        self.conns.keys().copied().collect()
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        for peer in self.peers() {
            self.disconnect(peer, "closed");
        }
    }
}

/// One host for the players of UDP and of the web.
pub struct Both {
    udp: Udp,
    web: WebHost,
}

impl Both {
    /// Adds the web to a host that listens on UDP.
    pub fn new(udp: Udp, max_peers: usize) -> Result<Self, NetError> {
        let addr = udp.local_addr().ok_or(NetError::Closed)?;
        Ok(Self { udp, web: WebHost::listen(addr, max_peers)? })
    }

    fn of(&self, peer: PeerId) -> &dyn Transport {
        if peer & WEB != 0 { &self.web } else { &self.udp }
    }

    fn of_mut(&mut self, peer: PeerId) -> &mut dyn Transport {
        if peer & WEB != 0 { &mut self.web } else { &mut self.udp }
    }
}

impl Transport for Both {
    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        self.of_mut(peer).send(peer, channel, bytes)
    }

    fn poll(&mut self, out: &mut Vec<TransportEvent>) {
        self.udp.poll(out);
        self.web.poll(out);
    }

    fn disconnect(&mut self, peer: PeerId, reason: &str) {
        self.of_mut(peer).disconnect(peer, reason);
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        self.of(peer).stats(peer)
    }

    fn queued(&self, peer: PeerId) -> usize {
        self.of(peer).queued(peer)
    }

    fn host_key(&self) -> Option<HostKey> {
        self.udp.host_key()
    }

    fn address(&self, peer: PeerId) -> Option<IpAddr> {
        self.of(peer).address(peer)
    }

    fn peers(&self) -> Vec<PeerId> {
        let mut peers = self.udp.peers();
        peers.extend(self.web.peers());
        peers
    }

    fn tend(&mut self) {
        self.udp.tend();
    }

    fn is_relayed(&self, peer: PeerId) -> bool {
        self.of(peer).is_relayed(peer)
    }

    fn meeting(&self) -> Option<ServerState> {
        self.udp.meeting().cloned()
    }

    fn offer(&mut self, address: SocketAddrV4) {
        self.udp.offer(address);
    }
}
