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
const AGAIN_LATER: Duration = Duration::from_secs(2);
/// ... of a guest whose host is not there; it may come back in a moment.
const AGAIN_REFUSED: Duration = Duration::from_secs(1);
/// A server that cannot be used may have moved to another address.
const LOOK_AGAIN: Duration = Duration::from_secs(30);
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

struct Punch {
    to: Vec<SocketAddrV4>,
    channel: u64,
    until: Instant,
}

enum Job {
    Host {
        password: Option<String>,
        state: ServerState,
        punches: Vec<Punch>,
        punched: Instant,
    },
    Guest {
        room: Room,
        met: Option<u64>,
        /// The server lost the channel this guest is connected by.
        lost: bool,
        /// The server cannot help, for this reason.
        trouble: Option<String>,
    },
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
    at: Option<SocketAddr>,
    /// Of the server, if it has no number, and the answer to where that is.
    name: Option<String>,
    answer: Option<Receiver<Result<SocketAddr, String>>>,
    looked: Instant,
    nonce: u64,
    cookie: Option<[u8; COOKIE]>,
    addresses: Vec<SocketAddrV4>,
    /// The one the router opened.
    offered: Option<SocketAddrV4>,
    asked: Option<Instant>,
    started: Instant,
    heard: Option<Instant>,
    job: Job,
}

impl Party {
    fn new(at: String, addresses: Vec<SocketAddrV4>, job: Job, now: Instant) -> Self {
        let (at, name) = match at.parse::<SocketAddr>() {
            Ok(at) => (Some(at), None),
            Err(_) => (None, Some(at)),
        };
        let mut party = Self {
            at,
            name,
            answer: None,
            looked: now,
            nonce: u64::from_le_bytes(random()),
            cookie: None,
            addresses,
            offered: None,
            asked: None,
            started: now,
            heard: None,
            job,
        };
        party.look_up(now);
        party
    }

    /// Asks where the server is. A name can take seconds to look up.
    fn look_up(&mut self, now: Instant) {
        let Some(name) = self.name.clone() else { return };
        let (tell, told) = channel();
        let look = move || {
            let found = name.to_socket_addrs().map(|mut all| all.find(SocketAddr::is_ipv4));
            let _ = tell.send(match found {
                Ok(Some(address)) => Ok(address),
                Ok(None) => Err(format!("the meeting server {name} has no IPv4 address")),
                Err(e) => Err(format!("the meeting server {name} was not found: {e}")),
            });
        };
        // Without a thread the receiver is closed, which is an answer too.
        let _ = std::thread::Builder::new().name("spark lookup".into()).spawn(look);
        (self.answer, self.looked) = (Some(told), now);
    }

    pub fn host(server: ServerAddress, addresses: Vec<SocketAddrV4>, now: Instant) -> Self {
        let job = Job::Host { password: server.password, state: ServerState::Asking, punches: Vec::new(), punched: now };
        Self::new(server.at, addresses, job, now)
    }

    pub fn guest(server: ServerAddress, room: Room, addresses: Vec<SocketAddrV4>, now: Instant) -> Self {
        Self::new(server.at, addresses, Job::Guest { room, met: None, lost: false, trouble: None }, now)
    }

    pub fn state(&self) -> Option<&ServerState> {
        match &self.job {
            Job::Host { state, .. } => Some(state),
            Job::Guest { .. } => None,
        }
    }

    pub fn server(&self) -> Option<SocketAddr> {
        self.at
    }

    /// A guest that is connected needs nothing more from the server, unless that lost its channel.
    pub fn is_lost(&self) -> bool {
        matches!(self.job, Job::Guest { lost: true, .. })
    }

    /// Whether a datagram is the knock of the host this guest was sent to: only the server told anybody that number.
    pub fn is_punch(&self, d: &[u8]) -> bool {
        matches!(self.job, Job::Guest { met: Some(channel), .. } if d == wrap_as(PUNCH, channel, &[]))
    }

    /// A guest that heard from the server where the host is.
    pub fn is_met(&self) -> bool {
        matches!(self.job, Job::Guest { met: Some(_), .. })
    }

    /// Another address guests can try.
    pub fn offer(&mut self, address: SocketAddrV4) {
        // The router may have got another address since the last time.
        if self.offered == Some(address) {
            return;
        }
        let old = self.offered.replace(address);
        self.addresses.retain(|a| Some(*a) != old && *a != address);
        self.addresses.truncate(MAX_ADDRESSES - 1);
        self.addresses.push(address);
        self.asked = None;
    }

    /// The last words of a host: its room is free at once.
    pub fn leave(&self, identity: &Identity) -> Option<(SocketAddr, Vec<u8>)> {
        if !matches!(self.state(), Some(ServerState::Ready { .. })) {
            return None;
        }
        let mut d = vec![LEAVE];
        d.extend_from_slice(&self.nonce.to_le_bytes());
        d.extend_from_slice(&identity.key().0);
        d.extend_from_slice(&identity.sign(&signed_leave(self.nonce)));
        Some((self.at?, d))
    }

    /// What has to be sent now, and why the server cannot be used, once.
    pub fn poll(&mut self, identity: Option<&Identity>, now: Instant) -> (Vec<(SocketAddr, Vec<u8>)>, Option<String>) {
        let mut out = Vec::new();
        if let Some(told) = &self.answer {
            let answer = match told.try_recv() {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("the address of the meeting server cannot be looked up".into())),
            };
            if answer.is_some() {
                self.answer = None;
            }
            match answer {
                Some(Ok(at)) if self.at != Some(at) => {
                    (self.at, self.cookie, self.asked, self.heard, self.started) = (Some(at), None, None, None, now);
                }
                Some(Err(why)) if self.at.is_none() => return (out, self.fail(why)),
                None if self.at.is_none() && now.duration_since(self.looked) >= SILENCE => {
                    let why =
                        format!("the address of the meeting server {} is still being looked up", self.name.as_deref().unwrap_or_default());
                    return (out, self.fail(why));
                }
                _ => {}
            }
        } else if matches!(self.state(), Some(ServerState::Failed(_))) && now.duration_since(self.looked) >= LOOK_AGAIN {
            self.look_up(now);
        }
        let Some(server) = self.at else { return (out, None) };
        let quiet = now.duration_since(self.heard.unwrap_or(self.started));
        let every = match &self.job {
            Job::Host { state: ServerState::Ready { .. }, .. } if quiet < STAY => STAY,
            Job::Host { state: ServerState::Failed(_), .. } => AGAIN_LATER,
            Job::Guest { trouble: Some(_), .. } if self.cookie.is_some() => AGAIN_REFUSED,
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
        match &mut self.job {
            Job::Host { state, .. } => {
                let new = ServerState::Failed(why.clone());
                (std::mem::replace(state, new.clone()) != new).then_some(why)
            }
            Job::Guest { trouble, .. } => (trouble.replace(why.clone()).as_ref() != Some(&why)).then_some(why),
        }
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
            LOST => {
                // At most this often: every datagram of every player is answered this way.
                let soon = self.asked.is_some_and(|asked| now.duration_since(asked) < AGAIN);
                match &mut self.job {
                    Job::Host { .. } if !soon => self.asked = None,
                    Job::Guest { met: Some(channel), lost, .. } if *channel == number => {
                        if !std::mem::replace(lost, true) {
                            (self.heard, self.asked) = (Some(now), None);
                        }
                    }
                    _ => {}
                }
                return None;
            }
            _ if number != self.nonce => return None,
            // Only the server knows the nonce: a stranger who writes its address on a datagram could otherwise make this
            // host send to anybody.
            CALLED => {
                let number = fields.number()?;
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
                let Job::Guest { room, met, lost, trouble } = &mut self.job else { return None };
                (*lost, *trouble) = (false, None);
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
