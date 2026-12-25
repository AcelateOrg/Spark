//! The meeting server (`spark relay`).

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use ring::signature;

use super::*;
use crate::secure::{Identity, same};

/// A room whose host says nothing for this long is gone; hosts say something every 10 seconds.
const ROOM_TTL: Duration = Duration::from_secs(35);
/// A channel without traffic. A player who is still there sends every quarter of a second.
const CHANNEL_TTL: Duration = Duration::from_secs(30);
/// A cookie is good for one to two of these.
const SLOT: Duration = Duration::from_secs(15);
const SWEEP: Duration = Duration::from_secs(1);
/// Guests repeat a call every 300 ms until they are connected.
const SAME_CALL: Duration = Duration::from_millis(150);
/// Signatures checked for one address per minute: each costs far more than sending it.
const MAX_CHECKS: u32 = 1200;
/// Addresses the limits of a minute are kept for; when there are more, the oldest is forgotten.
const MAX_CALLERS: usize = 16 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub rooms: usize,
    /// Of one address: many people may share it.
    pub rooms_per_address: usize,
    /// New guests of one address per minute, and codes it may get wrong.
    pub calls_per_minute: u32,
    /// Guests that are introduced or relayed at the same time.
    pub channels: usize,
    pub channels_per_address: usize,
    /// Bytes per second of one relayed player, in both directions together.
    pub rate: u32,
    /// Off: only introduces.
    pub relay: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            rooms: 1000,
            rooms_per_address: 50,
            calls_per_minute: 60,
            channels: 10_000,
            channels_per_address: 100,
            rate: 1024 * 1024,
            relay: true,
        }
    }
}

/// What a server did since it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Now.
    pub rooms: usize,
    /// Players the server carries now.
    pub relayed: usize,
    pub calls: u64,
    pub bytes: u64,
    /// Datagrams above the limit of a channel.
    pub dropped: u64,
}

struct Hosted {
    at: SocketAddr,
    /// Of its registration. Only the host knows it, so a call with it comes from this server.
    nonce: u64,
    code: Code,
    addresses: Vec<SocketAddrV4>,
    heard: Instant,
}

struct Channel {
    room: HostKey,
    guest: SocketAddr,
    called: Instant,
    heard: Instant,
    /// Carried something.
    used: bool,
    /// Bytes it may send now.
    credit: f64,
    since: Instant,
}

/// What an address did in the last minute.
struct Caller {
    since: Instant,
    calls: u32,
    checks: u32,
}

pub struct Server {
    socket: Box<dyn Datagrams>,
    /// Only its cookies are used.
    identity: Identity,
    password: Option<String>,
    limits: Limits,
    started: Instant,
    rooms: BTreeMap<[u8; 32], Hosted>,
    codes: HashMap<Code, HostKey>,
    channels: HashMap<u64, Channel>,
    callers: HashMap<IpAddr, Caller>,
    swept: Instant,
    tally: Tally,
}

impl Server {
    pub fn new(socket: Box<dyn Datagrams>, password: Option<String>, limits: Limits) -> Self {
        let now = Instant::now();
        Self {
            socket,
            identity: Identity::new(None),
            password,
            limits,
            started: now,
            rooms: BTreeMap::new(),
            codes: HashMap::new(),
            channels: HashMap::new(),
            callers: HashMap::new(),
            swept: now,
            tally: Tally::default(),
        }
    }

    pub fn tally(&self) -> Tally {
        Tally { rooms: self.rooms.len(), relayed: self.channels.values().filter(|c| c.used).count(), ..self.tally }
    }

    /// Reads one datagram and answers it; `false` when none was there (a socket with a read timeout waits that long).
    pub fn step(&mut self) -> bool {
        let mut buf = [0u8; 2048];
        let got = self.socket.recv_from(&mut buf);
        let now = Instant::now();
        if now.duration_since(self.swept) >= SWEEP {
            self.sweep(now);
        }
        match got {
            Ok((n, from)) => {
                self.handle(from, &buf[..n], now);
                true
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => false,
            // Of one earlier datagram (Windows tells about closed ports this way).
            Err(_) => true,
        }
    }

    fn sweep(&mut self, now: Instant) {
        self.swept = now;
        let codes = &mut self.codes;
        self.rooms.retain(|_, room| {
            let keep = now.duration_since(room.heard) < ROOM_TTL;
            if !keep {
                codes.remove(&room.code);
            }
            keep
        });
        let rooms = &self.rooms;
        self.channels.retain(|_, c| now.duration_since(c.heard) < CHANNEL_TTL && rooms.contains_key(&c.room.0));
        self.callers.retain(|_, c| now.duration_since(c.since) < Duration::from_secs(60));
    }

    fn send(&self, to: SocketAddr, bytes: &[u8]) {
        let _ = self.socket.send_to(bytes, to);
    }

    fn refuse(&self, to: SocketAddr, nonce: u64, why: &str) {
        let mut d = vec![NO];
        d.extend_from_slice(&nonce.to_le_bytes());
        d.extend_from_slice(why.as_bytes());
        self.send(to, &d);
    }

    fn slot(&self, now: Instant) -> u64 {
        now.duration_since(self.started).as_secs() / SLOT.as_secs()
    }

    fn give_cookie(&self, to: SocketAddr, nonce: u64, now: Instant) {
        let mut d = vec![SEEN];
        d.extend_from_slice(&nonce.to_le_bytes());
        d.extend_from_slice(&self.identity.cookie(to, nonce, &[0; 32], self.slot(now)));
        self.send(to, &d);
    }

    /// Whether this address reads what is sent to it. If not (any more), it gets a new cookie.
    fn is_proven(&self, from: SocketAddr, nonce: u64, cookie: &[u8; COOKIE], now: Instant) -> bool {
        let slot = self.slot(now);
        let good = [Some(slot), slot.checked_sub(1)].into_iter().flatten();
        let proven = good.into_iter().any(|slot| same(&self.identity.cookie(from, nonce, &[0; 32], slot), cookie));
        if !proven {
            self.give_cookie(from, nonce, now);
        }
        proven
    }

    fn handle(&mut self, from: SocketAddr, d: &[u8], now: Instant) {
        let Some((&kind, rest)) = d.split_first() else { return };
        let fields = Fields(rest);
        let _ = match kind {
            HELLO if d.len() >= FULL => self.on_hello(from, fields, now),
            HOST => self.on_host(from, fields, now),
            LEAVE => self.on_leave(from, fields, now),
            CALL if d.len() >= FULL => self.on_call(from, fields, now),
            RELAY => self.on_relay(from, fields, d, now),
            _ => None,
        };
    }

    fn on_hello(&self, from: SocketAddr, mut fields: Fields<'_>, now: Instant) -> Option<()> {
        let magic = fields.bytes::<8>()?;
        let nonce = fields.number()?;
        if magic == *MAGIC {
            self.give_cookie(from, nonce, now);
        } else if magic[..7] == MAGIC[..7] {
            self.refuse(from, nonce, "the meeting server is of another version of Spark");
        }
        Some(())
    }

    fn on_host(&mut self, from: SocketAddr, mut fields: Fields<'_>, now: Instant) -> Option<()> {
        let IpAddr::V4(ip) = from.ip() else { return None };
        let (cookie, nonce, key) = (fields.bytes()?, fields.number()?, HostKey(fields.bytes()?));
        let (signature, shown) = (fields.take(crate::secure::SIGNATURE)?, fields.bytes::<32>()?);
        let addresses = fields.addresses()?;
        if !self.is_proven(from, nonce, &cookie, now) {
            return None;
        }
        if !self.may(from.ip(), now, |c| &mut c.checks, MAX_CHECKS) {
            return None;
        }
        let text = signed(&cookie, nonce, &key, &addresses);
        if let Some(password) = &self.password
            && !same(&proof(password, &text), &shown)
        {
            self.refuse(from, nonce, "the password of the meeting server is wrong or missing");
            return None;
        }
        signature::UnparsedPublicKey::new(&signature::ED25519, key.0).verify(&text, signature).ok()?;
        let addresses = addresses.into_iter().filter(|a| is_fair(*a, ip)).take(MAX_ADDRESSES).collect();
        let code = if let Some(room) = self.rooms.get_mut(&key.0) {
            (room.at, room.nonce, room.addresses, room.heard) = (from, nonce, addresses, now);
            room.code
        } else {
            let here = self.rooms.values().filter(|r| r.at.ip() == from.ip()).count();
            if self.rooms.len() >= self.limits.rooms || here >= self.limits.rooms_per_address {
                self.refuse(from, nonce, "the meeting server is full");
                return None;
            }
            let code = (0..).map(|salt| Code::of(&key, salt)).find(|code| !self.codes.contains_key(code))?;
            self.codes.insert(code, key);
            self.rooms.insert(key.0, Hosted { at: from, nonce, code, addresses, heard: now });
            code
        };
        let mut d = vec![HOSTING];
        d.extend_from_slice(&nonce.to_le_bytes());
        d.extend_from_slice(&code.0);
        self.send(from, &d);
        Some(())
    }

    /// A host goes: its guests hear it from the host itself, and nobody is sent to it any more.
    fn on_leave(&mut self, from: SocketAddr, mut fields: Fields<'_>, now: Instant) -> Option<()> {
        let (nonce, key) = (fields.number()?, HostKey(fields.bytes()?));
        let signature = fields.take(crate::secure::SIGNATURE)?;
        // A late one of an earlier registration closes nothing.
        self.rooms.get(&key.0).filter(|room| room.nonce == nonce && room.at == from)?;
        if !self.may(from.ip(), now, |c| &mut c.checks, MAX_CHECKS) {
            return None;
        }
        signature::UnparsedPublicKey::new(&signature::ED25519, key.0).verify(&signed_leave(nonce), signature).ok()?;
        let room = self.rooms.remove(&key.0)?;
        self.codes.remove(&room.code);
        self.channels.retain(|_, c| c.room != key);
        Some(())
    }

    /// Counts something an address does; `false` = more than `most` in this minute.
    fn may(&mut self, from: IpAddr, now: Instant, what: fn(&mut Caller) -> &mut u32, most: u32) -> bool {
        if self.callers.len() >= MAX_CALLERS
            && !self.callers.contains_key(&from)
            && let Some(oldest) = self.callers.iter().min_by_key(|(_, c)| c.since).map(|(ip, _)| *ip)
        {
            self.callers.remove(&oldest);
        }
        let new = || Caller { since: now, calls: 0, checks: 0 };
        let caller = self.callers.entry(from).or_insert_with(new);
        if now.duration_since(caller.since) >= Duration::from_secs(60) {
            *caller = new();
        }
        let count = what(caller);
        *count = count.saturating_add(1);
        *count <= most
    }

    fn on_call(&mut self, from: SocketAddr, mut fields: Fields<'_>, now: Instant) -> Option<()> {
        let IpAddr::V4(ip) = from.ip() else { return None };
        let SocketAddr::V4(seen) = from else { return None };
        let (cookie, nonce, room, addresses) = (fields.bytes()?, fields.number()?, fields.room()?, fields.addresses()?);
        if !self.is_proven(from, nonce, &cookie, now) {
            return None;
        }
        let key = match room {
            Room::Key(key) => Some(key),
            Room::Code(code) => self.codes.get(&code).copied(),
        };
        let key = key.filter(|key| self.rooms.contains_key(&key.0));
        let channel = key.map(|key| channel_for(nonce, &key));
        // A repeated call is no new one: an answer was lost, or the guest has another address now. Nor is one for a key
        // nobody hosts under: a key cannot be found by trying, and the host may be back in a moment.
        let known = channel.is_some_and(|channel| self.channels.contains_key(&channel));
        let guess = matches!(room, Room::Code(_));
        let calls = self.limits.calls_per_minute;
        if !known && (key.is_some() || guess) && !self.may(from.ip(), now, |c| &mut c.calls, calls) {
            self.refuse(from, nonce, "too many tries, wait a minute");
            return None;
        }
        let (Some(key), Some(channel)) = (key, channel) else {
            self.refuse(from, nonce, "nobody hosts under this invite or code now");
            return None;
        };
        if let Some(old) = self.channels.get_mut(&channel) {
            if old.guest == from && now.duration_since(old.called) < SAME_CALL {
                return None;
            }
            (old.guest, old.called) = (from, now);
        } else {
            let here = self.channels.values().filter(|c| c.guest.ip() == from.ip()).count();
            if self.channels.len() >= self.limits.channels || here >= self.limits.channels_per_address {
                self.refuse(from, nonce, "the meeting server is full");
                return None;
            }
            let credit = f64::from(self.limits.rate);
            let new = Channel { room: key, guest: from, called: now, heard: now, used: false, credit, since: now };
            self.channels.insert(channel, new);
            self.tally.calls += 1;
        }
        let host = self.rooms.get(&key.0)?;
        let SocketAddr::V4(host_seen) = host.at else { return None };

        let mut meet = vec![MEET];
        meet.extend_from_slice(&nonce.to_le_bytes());
        meet.extend_from_slice(&channel.to_le_bytes());
        meet.extend_from_slice(&key.0);
        put_addresses(&mut meet, &[&[host_seen], host.addresses.as_slice()].concat());
        self.send(from, &meet);

        let addresses: Vec<_> = addresses.into_iter().filter(|a| is_fair(*a, ip)).take(MAX_ADDRESSES).collect();
        let mut called = vec![CALLED];
        called.extend_from_slice(&host.nonce.to_le_bytes());
        called.extend_from_slice(&channel.to_le_bytes());
        put_addresses(&mut called, &[&[seen], addresses.as_slice()].concat());
        self.send(host.at, &called);
        Some(())
    }

    fn on_relay(&mut self, from: SocketAddr, mut fields: Fields<'_>, d: &[u8], now: Instant) -> Option<()> {
        if !self.limits.relay {
            return None;
        }
        let number = fields.number()?;
        // Only the two themselves; the number alone opens nothing.
        let known = self.channels.get_mut(&number).and_then(|channel| {
            let host = self.rooms.get(&channel.room.0)?.at;
            let to = if from == channel.guest { Some(host) } else { (from == host).then_some(channel.guest) };
            to.map(|to| (channel, to))
        });
        let Some((channel, to)) = known else {
            // Never longer than what came: there is something behind the number.
            if !fields.0.is_empty() {
                self.send(from, &wrap_as(LOST, number, &[]));
            }
            return None;
        };
        let rate = f64::from(self.limits.rate);
        channel.credit = (channel.credit + now.duration_since(channel.since).as_secs_f64() * rate).min(rate);
        channel.since = now;
        channel.heard = now;
        channel.used = true;
        if channel.credit < d.len() as f64 {
            self.tally.dropped += 1;
            return None;
        }
        channel.credit -= d.len() as f64;
        self.tally.bytes += d.len() as u64;
        self.send(to, d);
        Some(())
    }
}
