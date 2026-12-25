//! Reaching a host behind a router (ADR 0020): a meeting server introduces a host and its guests, and relays between
//! them when their routers let nothing else through.
//!
//! [`Server`] is that server, `Party` the side of a player inside [`crate::udp::Udp`], on the same socket as the
//! connections, because a hole in a router belongs to the socket that made it.
//!
//! Datagrams (first byte), little-endian fields, addresses as a count and 6 bytes each (IPv4, port):
//! - `HELLO` magic, nonce `u64`, zeros up to [`FULL`] bytes
//! - `SEEN` nonce, cookie (16): shown in the two below, it proves the address
//! - `HOST` cookie, nonce, key (32), signature (64), proof of the password (32), addresses
//! - `HOSTING` nonce, code (6)
//! - `CALL` cookie, nonce, room (1 + 32), addresses, zeros up to [`FULL`] bytes
//! - `MEET` nonce, channel `u64`, key of the host (32), addresses of the host: to the guest
//! - `CALLED` nonce of the host, channel, addresses of the guest: to the host
//! - `NO` nonce, reason (UTF-8)
//! - `PUNCH` channel: from a host to a guest, to open its own router; if it arrives, the guest answers there
//! - `RELAY` channel, a datagram of [`crate::udp`]
//! - `LOST` channel: the server does not carry this channel for the address a `RELAY` came from. It was restarted, or
//!   the address is new: a host registers again, a guest calls again, and the connection goes on
//! - `LEAVE` nonce, key, signature: the host closes its room

mod party;
mod server;

pub use party::ServerState;
pub(crate) use party::{Heard, Party};
pub use server::{Limits, Server, Tally};

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, UdpSocket};

use ring::digest;

use crate::secure::HostKey;

const MAGIC: &[u8; 8] = b"SPKMEET1";
/// Size of a question from an address that is not proven; no answer to it is longer.
const FULL: usize = 200;
/// Port of a meeting server that names none.
pub const PORT: u16 = 7790;

const HELLO: u8 = 0x40;
const SEEN: u8 = 0x41;
const HOST: u8 = 0x42;
const HOSTING: u8 = 0x43;
const CALL: u8 = 0x44;
const MEET: u8 = 0x45;
const CALLED: u8 = 0x46;
const NO: u8 = 0x47;
const PUNCH: u8 = 0x48;
const RELAY: u8 = 0x49;
const LOST: u8 = 0x4A;
const LEAVE: u8 = 0x4B;

const COOKIE: usize = crate::secure::COOKIE;
/// Addresses one side may name: of its networks, and the one the router opened.
const MAX_ADDRESSES: usize = 6;

/// What moves datagrams: a socket, or a network with routers in one process.
pub trait Datagrams: Send {
    fn send_to(&self, bytes: &[u8], to: SocketAddr) -> std::io::Result<usize>;
    /// `WouldBlock` when nothing is there.
    fn recv_from(&self, into: &mut [u8]) -> std::io::Result<(usize, SocketAddr)>;
    fn local_addr(&self) -> std::io::Result<SocketAddr>;
}

impl Datagrams for UdpSocket {
    fn send_to(&self, bytes: &[u8], to: SocketAddr) -> std::io::Result<usize> {
        UdpSocket::send_to(self, bytes, to)
    }

    fn recv_from(&self, into: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, into)
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        UdpSocket::local_addr(self)
    }
}

/// Which host a guest wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    Key(HostKey),
    Code(Code),
}

/// Characters nobody takes for another one.
const LETTERS: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Six characters a person can type: the short name of a room on one server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Code([u8; 6]);

impl Code {
    /// The same for a key every time; `salt` = another one, when it is taken.
    fn of(key: &HostKey, salt: u32) -> Self {
        let mut text = key.0.to_vec();
        text.extend_from_slice(&salt.to_le_bytes());
        let hash = digest::digest(&digest::SHA256, &text);
        let mut number = u64::from_le_bytes(hash.as_ref()[..8].try_into().expect("a hash has 32 bytes"));
        Self(std::array::from_fn(|_| {
            let letter = LETTERS[(number % 31) as usize];
            number /= 31;
            letter
        }))
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        let code: [u8; 6] = bytes.get(..6)?.try_into().ok()?;
        code.iter().all(|c| LETTERS.contains(c)).then_some(Self(code))
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|c| write!(f, "{}", char::from(*c)))
    }
}

/// Small letters, spaces and dashes are fine.
impl std::str::FromStr for Code {
    type Err = ();
    fn from_str(text: &str) -> Result<Self, ()> {
        let text: Vec<u8> = text.bytes().filter(|b| !matches!(b, b' ' | b'-')).map(|b| b.to_ascii_uppercase()).collect();
        if text.len() == 6 { Self::read(&text).ok_or(()) } else { Err(()) }
    }
}

/// `host:port`, `host`, or `password@host:port` for a server that asks its hosts for one.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerAddress {
    /// With a port.
    pub at: String,
    pub password: Option<String>,
}

/// Without the password: this may end up in a log.
impl std::fmt::Debug for ServerAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", if self.password.is_some() { "***@" } else { "" }, self.at)
    }
}

impl std::str::FromStr for ServerAddress {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (password, at) = match text.rsplit_once('@') {
            Some((password, at)) => (Some(password.to_owned()).filter(|p| !p.is_empty()), at),
            None => (None, text),
        };
        let bad = || format!("'{at}' is not the address of a meeting server (expected host:port)");
        let (host, port) = match at.rsplit_once(':') {
            Some((host, port)) => (host, port.parse::<u16>().map_err(|_| bad())?),
            None => (at, PORT),
        };
        if host.is_empty() || port == 0 || host.contains(|c: char| c.is_whitespace() || matches!(c, '/' | ':')) {
            return Err(bad());
        }
        Ok(Self { at: format!("{host}:{port}"), password })
    }
}

/// The address a relayed peer has here: the channel in a range that is never routed (RFC 6666).
pub(crate) fn relayed(channel: u64) -> SocketAddr {
    SocketAddr::new(IpAddr::V6(Ipv6Addr::from((0x0100_u128 << 112) | u128::from(channel))), 1)
}

/// The channel of an address from [`relayed`].
pub(crate) fn channel_of(address: SocketAddr) -> Option<u64> {
    let IpAddr::V6(ip) = address.ip() else { return None };
    let bits = u128::from(ip);
    (bits >> 64 == 0x0100_u128 << 48).then_some(bits as u64)
}

/// Whether a datagram of the server is one of a player.
pub(crate) fn is_relay(datagram: &[u8]) -> bool {
    datagram.first() == Some(&RELAY)
}

pub(crate) fn wrap(channel: u64, datagram: &[u8]) -> Vec<u8> {
    wrap_as(RELAY, channel, datagram)
}

fn wrap_as(kind: u8, channel: u64, datagram: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + datagram.len());
    out.push(kind);
    out.extend_from_slice(&channel.to_le_bytes());
    out.extend_from_slice(datagram);
    out
}

/// Not reachable from the internet, but perhaps from here.
fn is_private(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || is_carrier(ip)
}

/// Shared by many customers of a provider.
pub(crate) fn is_carrier(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64
}

/// Whether the other side may be told to try `address`, when `seen` is where its datagrams come from. Anything else
/// could be a stranger who never asked for them.
fn is_fair(address: SocketAddrV4, seen: Ipv4Addr) -> bool {
    address.port() != 0 && (is_private(*address.ip()) || *address.ip() == seen)
}

/// Reads a datagram from the front.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn number(&mut self) -> Option<u64> {
        self.bytes().map(u64::from_le_bytes)
    }

    fn addresses(&mut self) -> Option<Vec<SocketAddrV4>> {
        let count = usize::from(self.bytes::<1>()?[0]);
        // One more than a side names: the one the server sees.
        if count > MAX_ADDRESSES + 1 {
            return None;
        }
        (0..count)
            .map(|_| {
                let ip = self.bytes::<4>()?;
                Some(SocketAddrV4::new(ip.into(), u16::from_le_bytes(self.bytes()?)))
            })
            .collect()
    }

    fn room(&mut self) -> Option<Room> {
        let [kind] = self.bytes()?;
        let name: [u8; 32] = self.bytes()?;
        match kind {
            0 => Some(Room::Key(HostKey(name))),
            1 => Code::read(&name).map(Room::Code),
            _ => None,
        }
    }
}

fn put_addresses(out: &mut Vec<u8>, addresses: &[SocketAddrV4]) {
    out.push(addresses.len() as u8);
    for address in addresses {
        out.extend_from_slice(&address.ip().octets());
        out.extend_from_slice(&address.port().to_le_bytes());
    }
}

fn put_room(out: &mut Vec<u8>, room: &Room) {
    let mut name = [0; 32];
    out.push(match room {
        Room::Key(key) => {
            name = key.0;
            0
        }
        Room::Code(code) => {
            name[..6].copy_from_slice(&code.0);
            1
        }
    });
    out.extend_from_slice(&name);
}

/// What the host signs: everything in its registration.
fn signed(cookie: &[u8; COOKIE], nonce: u64, key: &HostKey, addresses: &[SocketAddrV4]) -> Vec<u8> {
    let mut text = b"spark meet host".to_vec();
    text.extend_from_slice(cookie);
    text.extend_from_slice(&nonce.to_le_bytes());
    text.extend_from_slice(&key.0);
    put_addresses(&mut text, addresses);
    text
}

/// What the host signs to close its room.
fn signed_leave(nonce: u64) -> Vec<u8> {
    let mut text = b"spark meet leave".to_vec();
    text.extend_from_slice(&nonce.to_le_bytes());
    text
}

/// The channel of a call. It follows from the call, so a server that was restarted gives out the same again; only the
/// guest and the server know the nonce, so nobody else can ask for it.
fn channel_for(nonce: u64, room: &HostKey) -> u64 {
    let hash = digest::digest(&digest::SHA256, &[b"spark meet channel".as_slice(), &nonce.to_le_bytes(), &room.0].concat());
    u64::from_le_bytes(hash.as_ref()[..8].try_into().expect("a hash has 32 bytes"))
}

/// Shows that a host knows the password of the server without sending it.
fn proof(password: &str, text: &[u8]) -> [u8; 32] {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, password.as_bytes());
    ring::hmac::sign(&key, text).as_ref().try_into().expect("a SHA-256 tag has 32 bytes")
}
