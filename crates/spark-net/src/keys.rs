//! Random numbers nobody can guess, and the keys that name a host.

/// Random bytes of the system.
#[cfg(not(target_arch = "wasm32"))]
pub fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom as _;
    let mut out = [0; N];
    ring::rand::SystemRandom::new().fill(&mut out).expect("the system has no random numbers");
    out
}

/// Random bytes of the browser.
#[cfg(target_arch = "wasm32")]
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    let crypto = web_sys::window().and_then(|w| w.crypto().ok()).expect("the browser has no random numbers");
    crypto.get_random_values_with_u8_array(&mut out).expect("the browser has no random numbers");
    out
}

/// The public key of a host, written as 64 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HostKey(pub [u8; 32]);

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
