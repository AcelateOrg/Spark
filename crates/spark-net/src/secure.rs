//! Encryption of the UDP transport: who the host is, a key for every connection, and sealed datagrams. The primitives
//! come from `ring`; nothing here is an algorithm of its own.
//!
//! - A connection key comes from an X25519 exchange with fresh keys on both sides, so a recording cannot be read later.
//! - The host signs the exchange with its Ed25519 key. A client that knows this key ([`HostKey`], from a lobby or a
//!   friend) cannot be led to another host; one that does not is still safe from anyone who only listens.
//! - Datagrams are sealed with ChaCha20-Poly1305: a changed, forged or repeated one is dropped.
//! - A cookie proves that a new client can read what is sent to its address, before the host keeps anything about it.

use std::net::SocketAddr;

use ring::signature::KeyPair as _;
use ring::{aead, agreement, hkdf, hmac, rand, signature};

/// Bytes [`Seal::seal`] adds: the kind, the number of the datagram and the authentication tag.
pub const OVERHEAD: usize = 1 + 8 + 16;
pub const PUBLIC: usize = 32;
pub const SIGNATURE: usize = 64;
pub const COOKIE: usize = 16;
/// Datagrams that may arrive this far behind the newest one; an older one counts as repeated.
const WINDOW: u64 = 2048;

/// Random bytes of the system.
pub fn random<const N: usize>() -> [u8; N] {
    use rand::SecureRandom as _;
    let mut out = [0; N];
    rand::SystemRandom::new().fill(&mut out).expect("the system has no random numbers");
    out
}

/// `true` when both are the same; the time does not tell how much of them is.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (a, b)| d | std::hint::black_box(a ^ b)) == 0
}

/// The public key of a host, written as 64 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HostKey(pub [u8; PUBLIC]);

impl std::fmt::Display for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl std::str::FromStr for HostKey {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        hex(s).map(Self).ok_or_else(|| "a host key is 64 hexadecimal digits".into())
    }
}

/// 32 bytes from 64 hexadecimal digits.
pub fn hex(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// The host's own key and the secret of its cookies.
pub struct Identity {
    pair: signature::Ed25519KeyPair,
    cookies: hmac::Key,
}

impl Identity {
    /// From the 32 secret bytes a host keeps between runs, or a new one.
    pub fn new(secret: Option<[u8; 32]>) -> Self {
        let seed = secret.unwrap_or_else(random);
        Self {
            pair: signature::Ed25519KeyPair::from_seed_unchecked(&seed).expect("any 32 bytes are a seed"),
            cookies: hmac::Key::new(hmac::HMAC_SHA256, &random::<32>()),
        }
    }

    pub fn key(&self) -> HostKey {
        let mut out = [0; PUBLIC];
        out.copy_from_slice(self.pair.public_key().as_ref());
        HostKey(out)
    }

    /// The cookie of a client in a stretch of time (`slot`); nothing is stored for it.
    pub fn cookie(&self, from: SocketAddr, nonce: u64, client: &[u8; PUBLIC], slot: u64) -> [u8; COOKIE] {
        let mut c = hmac::Context::with_key(&self.cookies);
        c.update(from.to_string().as_bytes());
        c.update(&nonce.to_le_bytes());
        c.update(client);
        c.update(&slot.to_le_bytes());
        let mut out = [0; COOKIE];
        out.copy_from_slice(&c.sign().as_ref()[..COOKIE]);
        out
    }

    /// The host's half of the exchange: its fresh public key, the signature, and the seal of the connection.
    pub fn accept(&self, greeting: &Greeting) -> Option<([u8; PUBLIC], [u8; SIGNATURE], Seal)> {
        let own = Exchange::start();
        let text = greeting.signed(&own.public);
        let mut sign = [0; SIGNATURE];
        sign.copy_from_slice(self.pair.sign(&text).as_ref());
        let public = own.public;
        let seal = own.finish(&greeting.client, &text, true)?;
        Some((public, sign, seal))
    }
}

/// What both sides know about a new connection; the signature and the keys cover all of it.
pub struct Greeting {
    pub protocol: u32,
    pub nonce: u64,
    pub peer: u32,
    pub client: [u8; PUBLIC],
    pub host: HostKey,
}

impl Greeting {
    fn signed(&self, fresh: &[u8; PUBLIC]) -> Vec<u8> {
        let mut t = b"spark udp accept".to_vec();
        t.extend_from_slice(&self.protocol.to_le_bytes());
        t.extend_from_slice(&self.nonce.to_le_bytes());
        t.extend_from_slice(&self.peer.to_le_bytes());
        t.extend_from_slice(&self.client);
        t.extend_from_slice(&self.host.0);
        t.extend_from_slice(fresh);
        t
    }

    /// Whether the host with [`Greeting::host`] signed this exchange.
    pub fn verify(&self, fresh: &[u8; PUBLIC], sign: &[u8]) -> bool {
        signature::UnparsedPublicKey::new(&signature::ED25519, self.host.0).verify(&self.signed(fresh), sign).is_ok()
    }

    /// The client's half, after [`Greeting::verify`].
    pub fn finish(&self, own: Exchange, fresh: &[u8; PUBLIC]) -> Option<Seal> {
        own.finish(fresh, &self.signed(fresh), false)
    }
}

/// A fresh key for one connection.
pub struct Exchange {
    secret: agreement::EphemeralPrivateKey,
    pub public: [u8; PUBLIC],
}

struct Len;

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        64
    }
}

impl Exchange {
    pub fn start() -> Self {
        let secret = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rand::SystemRandom::new())
            .expect("the system has no random numbers");
        let mut public = [0; PUBLIC];
        public.copy_from_slice(secret.compute_public_key().expect("an X25519 key has a public half").as_ref());
        Self { secret, public }
    }

    fn finish(self, other: &[u8; PUBLIC], transcript: &[u8], host: bool) -> Option<Seal> {
        let other = agreement::UnparsedPublicKey::new(&agreement::X25519, other);
        // `None`: a public key that would make the secret known to everyone.
        let keys = agreement::agree_ephemeral(self.secret, &other, |shared| {
            let mut keys = [0u8; 64];
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"spark udp 2").extract(shared);
            prk.expand(&[transcript], Len).and_then(|okm| okm.fill(&mut keys)).map(|()| keys)
        });
        let keys = keys.ok()?.ok()?;
        let key = |bytes: &[u8]| aead::UnboundKey::new(&aead::CHACHA20_POLY1305, bytes).ok().map(aead::LessSafeKey::new);
        let (to_host, to_client) = (key(&keys[..32])?, key(&keys[32..])?);
        let (send, receive) = if host { (to_client, to_host) } else { (to_host, to_client) };
        Some(Seal { send, receive, next: 0, newest: None, seen: [0; (WINDOW / 64) as usize] })
    }
}

/// The two keys of a connection, one per direction, with the numbers of the datagrams.
pub struct Seal {
    send: aead::LessSafeKey,
    receive: aead::LessSafeKey,
    next: u64,
    newest: Option<u64>,
    /// Bit `n % WINDOW`: datagram `n` of the last [`WINDOW`] was read.
    seen: [u64; (WINDOW / 64) as usize],
}

fn nonce(number: u64) -> aead::Nonce {
    let mut n = [0; 12];
    n[4..].copy_from_slice(&number.to_le_bytes());
    aead::Nonce::assume_unique_for_key(n)
}

impl Seal {
    /// `kind`, the number and the sealed bytes. A number is never used twice: 2^64 datagrams do not fit into a lifetime.
    pub fn seal(&mut self, kind: u8, plain: &[u8]) -> Vec<u8> {
        let number = self.next;
        self.next += 1;
        let mut out = Vec::with_capacity(OVERHEAD + plain.len());
        out.push(kind);
        out.extend_from_slice(&number.to_le_bytes());
        out.extend_from_slice(plain);
        let (head, body) = out.split_at_mut(9);
        let tag = self.send.seal_in_place_separate_tag(nonce(number), aead::Aad::from(&*head), body);
        out.extend_from_slice(tag.expect("a datagram is far below the size limit").as_ref());
        out
    }

    /// The bytes of a datagram from [`Seal::seal`] of the other side; `None` when it is forged, damaged or repeated.
    pub fn open(&mut self, datagram: &[u8]) -> Option<Vec<u8>> {
        if datagram.len() < OVERHEAD {
            return None;
        }
        let (head, body) = datagram.split_at(9);
        let number = u64::from_le_bytes(head[1..].try_into().ok()?);
        if self.repeated(number) {
            return None;
        }
        let mut body = body.to_vec();
        let len = self.receive.open_in_place(nonce(number), aead::Aad::from(head), &mut body).ok()?.len();
        body.truncate(len);
        // Only a genuine datagram moves the window.
        self.mark(number);
        Some(body)
    }

    fn slot(number: u64) -> (usize, u64) {
        let bit = number % WINDOW;
        ((bit / 64) as usize, 1 << (bit % 64))
    }

    fn repeated(&self, number: u64) -> bool {
        let Some(newest) = self.newest else { return false };
        let (word, bit) = Self::slot(number);
        number <= newest && (newest - number >= WINDOW || self.seen[word] & bit != 0)
    }

    fn mark(&mut self, number: u64) {
        let from = self.newest.map_or(0, |n| n + 1);
        if self.newest.is_none_or(|n| number > n) {
            // The bits of the numbers in between belonged to datagrams one window ago.
            for skipped in from.max(number.saturating_sub(WINDOW - 1))..=number {
                let (word, bit) = Self::slot(skipped);
                self.seen[word] &= !bit;
            }
            self.newest = Some(number);
        }
        let (word, bit) = Self::slot(number);
        self.seen[word] |= bit;
    }
}
