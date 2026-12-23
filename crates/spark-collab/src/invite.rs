//! The text one person sends another to be let in.

use std::fmt;
use std::net::{IpAddr, UdpSocket};
use std::str::FromStr;

const SCHEME: &str = "spark-collab://";

/// `spark-collab://192.168.1.5:7788/<key of the host>?p=<password>`. The key makes sure that the connection goes to
/// this host and nobody else; it changes with every session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    pub address: String,
    pub key: Option<String>,
    pub password: Option<String>,
}

impl fmt::Display for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SCHEME}{}", self.address)?;
        if let Some(key) = &self.key {
            write!(f, "/{key}")?;
        }
        if let Some(password) = &self.password {
            f.write_str("?p=")?;
            for byte in password.bytes() {
                match byte {
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => write!(f, "{}", char::from(byte))?,
                    _ => write!(f, "%{byte:02X}")?,
                }
            }
        }
        Ok(())
    }
}

/// A whole invite, or a plain `address:port`.
impl FromStr for Invite {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let text = text.trim();
        let text = text.strip_prefix(SCHEME).unwrap_or(text);
        let (text, password) = match text.split_once("?p=") {
            Some((text, password)) => (text, Some(unescape(password).ok_or(())?).filter(|p| !p.is_empty())),
            None => (text, None),
        };
        let (address, key) = match text.trim_end_matches('/').split_once('/') {
            Some((address, key)) => (address, Some(key.to_owned())),
            None => (text.trim_end_matches('/'), None),
        };
        let port = address.rsplit_once(':').and_then(|(host, port)| (!host.is_empty()).then(|| port.parse::<u16>().ok())?);
        let key_fits = key.as_ref().is_none_or(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()));
        if port.is_none_or(|p| p == 0) || !key_fits || address.contains(char::is_whitespace) {
            return Err(());
        }
        Ok(Self { address: address.to_owned(), key, password })
    }
}

fn unescape(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let pair = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&pair).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

/// A password nobody guesses, for an invite.
pub fn new_password() -> String {
    spark_net::new_secret().chars().take(12).collect()
}

/// The address of this computer in its network, as the others there see it. Nothing is sent to find it out.
pub fn local_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // A documentation address: only the route is looked up.
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_unspecified())
}
