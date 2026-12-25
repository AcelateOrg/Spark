//! A player's side of the meeting server.

use std::net::ToSocketAddrs;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use super::*;
use crate::secure::{Identity, random};

/// A host says that it is still there, which also keeps its router open for the server.
const STAY: Duration = Duration::from_secs(10);
/// Between tries while an answer is missing.
const AGAIN: Duration = Duration::from_millis(300);
/// ... of a host whose server refused it or is gone.
const AGAIN_LATER: Duration = Duration::from_secs(5);
/// No answer for this long: the server is not there.
const SILENCE: Duration = Duration::from_secs(6);
/// How long, and how often, a host opens its router for a guest.
const PUNCHING: Duration = Duration::from_secs(4);
const PUNCH_EVERY: Duration = Duration::from_millis(100);
/// Guests let in at the same time; more wait for their next call.
const MAX_GUESTS: usize = 64;

/// What a host knows about its meeting server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    Asking,
    /// Guests can join, also with this code.
    Ready {
        code: String,
    },
    Failed(String),
}

enum Place {
    Asked(Receiver<Result<SocketAddr, String>>),
    At(SocketAddr),
    Nowhere,
}

struct Punch {
    to: Vec<SocketAddrV4>,
    channel: u64,
    until: Instant,
}

enum Job {
    Host { password: Option<String>, state: ServerState, punches: Vec<Punch>, punched: Instant },
    Guest { room: Room, met: Option<u64> },
}

/// What came from the server.
pub(crate) enum Heard {
    Nothing,
    /// The guest can try these, and this channel if they do not answer.
    Met {
        channel: u64,
        key: HostKey,
        addresses: Vec<SocketAddr>,
    },
    Refused(String),
    /// A datagram of a relayed peer.
    Relayed(SocketAddr),
}

pub(crate) struct Party {
    place: Place,
    nonce: u64,
    cookie: Option<[u8; COOKIE]>,
    addresses: Vec<SocketAddrV4>,
    asked: Option<Instant>,
    started: Instant,
    heard: Option<Instant>,
    job: Job,
}

impl Party {
    fn new(at: String, addresses: Vec<SocketAddrV4>, job: Job, now: Instant) -> Self {
        let place = match at.parse::<SocketAddr>() {
            Ok(at) => Place::At(at),
            Err(_) => {
                // A name can take seconds to look up.
                let (tell, told) = channel();
                let look = move || {
                    let found = at.to_socket_addrs().map(|mut all| all.find(SocketAddr::is_ipv4));
                    let _ = tell.send(match found {
                        Ok(Some(address)) => Ok(address),
                        Ok(None) => Err(format!("the meeting server {at} has no IPv4 address")),
                        Err(e) => Err(format!("the meeting server {at} was not found: {e}")),
                    });
                };
                // Without a thread the receiver is closed, which is an answer too.
                let _ = std::thread::Builder::new().name("spark lookup".into()).spawn(look);
                Place::Asked(told)
            }
        };
        let nonce = u64::from_le_bytes(random());
        Self { place, nonce, cookie: None, addresses, asked: None, started: now, heard: None, job }
    }

    pub fn host(server: ServerAddress, addresses: Vec<SocketAddrV4>, now: Instant) -> Self {
        let job = Job::Host { password: server.password, state: ServerState::Asking, punches: Vec::new(), punched: now };
        Self::new(server.at, addresses, job, now)
    }

    pub fn guest(server: ServerAddress, room: Room, addresses: Vec<SocketAddrV4>, now: Instant) -> Self {
        Self::new(server.at, addresses, Job::Guest { room, met: None }, now)
    }

    pub fn state(&self) -> Option<&ServerState> {
        match &self.job {
            Job::Host { state, .. } => Some(state),
            Job::Guest { .. } => None,
        }
    }

    pub fn server(&self) -> Option<SocketAddr> {
        match self.place {
            Place::At(at) => Some(at),
            _ => None,
        }
    }

    /// Whether a datagram is the knock of the host this guest was sent to: only the server told anybody that number.
    pub fn is_punch(&self, d: &[u8]) -> bool {
        matches!(self.job, Job::Guest { met: Some(channel), .. } if d == wrap_as(PUNCH, channel, &[]))
    }

    /// Another address guests can try.
    pub fn offer(&mut self, address: SocketAddrV4) {
        if !self.addresses.contains(&address) && self.addresses.len() < MAX_ADDRESSES {
            self.addresses.push(address);
            self.asked = None;
        }
    }

    /// What has to be sent now, and why the server cannot be used, once.
    pub fn poll(&mut self, identity: Option<&Identity>, now: Instant) -> (Vec<(SocketAddr, Vec<u8>)>, Option<String>) {
        let mut out = Vec::new();
        if let Place::Asked(told) = &self.place {
            let answer = match told.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return (out, None),
                Err(TryRecvError::Disconnected) => Err("the address of the meeting server cannot be looked up".into()),
            };
            match answer {
                Ok(at) => self.place = Place::At(at),
                Err(why) => {
                    self.place = Place::Nowhere;
                    return (out, self.fail(why));
                }
            }
        }
        let Place::At(server) = self.place else { return (out, None) };
        let quiet = now.duration_since(self.heard.unwrap_or(self.started));
        let every = match &self.job {
            Job::Host { state: ServerState::Ready { .. }, .. } if quiet < STAY => STAY,
            Job::Host { state: ServerState::Failed(_), .. } => AGAIN_LATER,
            // The host may have missed that it was called.
            _ => AGAIN,
        };
        if self.asked.is_none_or(|asked| now.duration_since(asked) >= every) {
            self.asked = Some(now);
            out.push((server, self.question(identity)));
        }
        let limit = if matches!(self.state(), Some(ServerState::Ready { .. })) { STAY + SILENCE } else { SILENCE };
        let lost = quiet > limit;
        if let Job::Host { punches, punched, .. } = &mut self.job
            && now.duration_since(*punched) >= PUNCH_EVERY
        {
            *punched = now;
            punches.retain(|p| now < p.until);
            for punch in punches.iter() {
                out.extend(punch.to.iter().map(|to| (SocketAddr::V4(*to), wrap_as(PUNCH, punch.channel, &[]))));
            }
        }
        (out, lost.then(|| self.fail(format!("the meeting server {server} does not answer"))).flatten())
    }

    /// `None` when that was known.
    fn fail(&mut self, why: String) -> Option<String> {
        if let Job::Host { state, .. } = &mut self.job {
            let new = ServerState::Failed(why.clone());
            if *state == new {
                return None;
            }
            *state = new;
        }
        Some(why)
    }

    fn question(&self, identity: Option<&Identity>) -> Vec<u8> {
        let Some(cookie) = &self.cookie else {
            let mut d = vec![HELLO];
            d.extend_from_slice(MAGIC);
            d.extend_from_slice(&self.nonce.to_le_bytes());
            d.resize(FULL, 0);
            return d;
        };
        match (&self.job, identity) {
            (Job::Host { password, .. }, Some(identity)) => {
                let key = identity.key();
                let text = signed(cookie, self.nonce, &key, &self.addresses);
                let mut d = vec![HOST];
                d.extend_from_slice(cookie);
                d.extend_from_slice(&self.nonce.to_le_bytes());
                d.extend_from_slice(&key.0);
                d.extend_from_slice(&identity.sign(&text));
                d.extend_from_slice(&password.as_ref().map_or([0; 32], |p| proof(p, &text)));
                put_addresses(&mut d, &self.addresses);
                d
            }
            (Job::Guest { room, .. }, _) => {
                let mut d = vec![CALL];
                d.extend_from_slice(cookie);
                d.extend_from_slice(&self.nonce.to_le_bytes());
                put_room(&mut d, room);
                put_addresses(&mut d, &self.addresses);
                d.resize(FULL.max(d.len()), 0);
                d
            }
            (Job::Host { .. }, None) => Vec::new(),
        }
    }

    /// A datagram that came from the address of the server. [`Heard::Relayed`]: what follows its first 9 bytes.
    pub fn hear(&mut self, d: &[u8], now: Instant) -> Heard {
        self.read(d, now).unwrap_or(Heard::Nothing)
    }

    fn read(&mut self, d: &[u8], now: Instant) -> Option<Heard> {
        let (&kind, rest) = d.split_first()?;
        let mut fields = Fields(rest);
        let number = fields.number()?;
        match kind {
            RELAY => return Some(Heard::Relayed(relayed(number))),
            CALLED => {
                let addresses = fields.addresses()?;
                let Job::Host { punches, .. } = &mut self.job else { return None };
                self.heard = Some(now);
                let seen = *addresses.first()?.ip();
                let to: Vec<_> = addresses.into_iter().filter(|a| is_fair(*a, seen)).collect();
                let until = now + PUNCHING;
                // The same call again gets no more time.
                if punches.len() < MAX_GUESTS && punches.iter().all(|p| p.channel != number) {
                    punches.push(Punch { to, channel: number, until });
                }
                return None;
            }
            _ if number != self.nonce => return None,
            _ => {}
        }
        match kind {
            SEEN => {
                let cookie = fields.bytes()?;
                self.heard = Some(now);
                if self.cookie != Some(cookie) {
                    self.cookie = Some(cookie);
                    self.asked = None;
                }
            }
            HOSTING => {
                let code = Code::read(fields.0)?;
                self.heard = Some(now);
                if let Job::Host { state, .. } = &mut self.job {
                    *state = ServerState::Ready { code: code.to_string() };
                }
            }
            MEET => {
                let (channel, key, addresses) = (fields.number()?, HostKey(fields.bytes()?), fields.addresses()?);
                self.heard = Some(now);
                let Job::Guest { room, met } = &mut self.job else { return None };
                if met.is_some() || matches!(room, Room::Key(asked) if *asked != key) {
                    return None;
                }
                *met = Some(channel);
                let seen = *addresses.first()?.ip();
                let addresses = addresses.into_iter().filter(|a| is_fair(*a, seen)).map(SocketAddr::V4).collect();
                return Some(Heard::Met { channel, key, addresses });
            }
            NO => {
                let why = String::from_utf8_lossy(fields.0).chars().filter(|c| !c.is_control()).take(200).collect();
                self.heard = Some(now);
                // A host asks again now and then: a full server may have room later.
                return self.fail(why).map(Heard::Refused);
            }
            _ => {}
        }
        None
    }
}
