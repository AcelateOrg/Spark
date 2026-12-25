//! The line one person sends another to be let in, with every way to reach the host.

use std::str::FromStr;

/// Invites of games.
pub const GAME: &str = "spark://";
/// Invites to edit a project together.
pub const PROJECT: &str = "spark-collab://";

/// Other addresses in one invite.
const MOST: usize = 8;

/// `spark://192.168.1.5:7777/<key of the host>?p=<password>&a=<another address>&s=<meeting server>`; everything after
/// the address may be missing, and `a` may come several times. The key makes sure that the connection goes to this host and nobody else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invite {
    /// In the network of the host.
    pub address: String,
    pub key: Option<String>,
    pub password: Option<String>,
    /// Where the host can be too: in its other networks, and from everywhere when the router lets it through.
    pub more: Vec<String>,
    /// Introduces the two when no address answers.
    pub server: Option<String>,
}

impl Invite {
    /// As text, with the [`GAME`] or [`PROJECT`] in front.
    pub fn line(&self, scheme: &str) -> String {
        let mut out = format!("{scheme}{}", self.address);
        if let Some(key) = &self.key {
            out.push('/');
            out.push_str(key);
        }
        let mut mark = '?';
        let password = self.password.iter().map(|p| ("p", p));
        let more = self.more.iter().map(|a| ("a", a));
        for (name, value) in password.chain(more).chain(self.server.iter().map(|s| ("s", s))) {
            out.push(mark);
            out.push_str(name);
            out.push('=');
            escape(value, &mut out);
            mark = '&';
        }
        out
    }

    /// Whether a text is meant as an invite and not as a plain address.
    pub fn is_line(text: &str) -> bool {
        text.trim_start().starts_with(GAME) || text.trim_start().starts_with(PROJECT)
    }
}

/// A whole invite, or a plain `address:port`.
impl FromStr for Invite {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let text = text.trim();
        let text = text.strip_prefix(PROJECT).or_else(|| text.strip_prefix(GAME)).unwrap_or(text);
        let (place, query) = text.split_once('?').unwrap_or((text, ""));
        let (address, key) = match place.trim_end_matches('/').split_once('/') {
            Some((address, key)) => (address, Some(key.to_owned())),
            None => (place.trim_end_matches('/'), None),
        };
        let mut invite = Self { address: address.to_owned(), key, ..Self::default() };
        for part in query.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = part.split_once('=').ok_or(())?;
            let value = Some(unescape(value).ok_or(())?).filter(|v| !v.is_empty());
            match name {
                "p" => invite.password = value,
                // Nobody has more: a long list would only make a guest knock at strangers.
                "a" if invite.more.len() < MOST => invite.more.extend(value),
                "s" => invite.server = value,
                _ => {} // of a later version
            }
        }
        let key_fits = invite.key.as_ref().is_none_or(|k| crate::keys::hex(k).is_some());
        let others = invite.more.iter().chain(&invite.server).all(|a| is_address(a));
        if is_address(&invite.address) && key_fits && others { Ok(invite) } else { Err(()) }
    }
}

/// `host:port`, by its form.
fn is_address(text: &str) -> bool {
    let port = text.rsplit_once(':').filter(|(host, _)| !host.is_empty()).and_then(|(_, port)| port.parse::<u16>().ok());
    port.is_some_and(|p| p != 0) && !text.contains(|c: char| c.is_whitespace() || c == '@')
}

fn escape(text: &str, out: &mut String) {
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b':' => out.push(char::from(byte)),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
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
