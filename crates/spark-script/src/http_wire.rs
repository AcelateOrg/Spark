//! How `http` reaches the network on a computer: threads, sockets and TLS.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

use mlua::Lua;
use serde_json::Value as Json;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use ureq::config::Config;
use ureq::http::{HeaderMap, Request, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use super::{BODY_LIMIT, Call, MAX_WAITING, OFFLINE, Place, Said, SharedLine, State, lock};
use crate::convert::LuaResult;
use crate::loading;

/// How long a socket listens before it looks for something to send.
const TURN: Duration = Duration::from_millis(5);
const CONNECT: Duration = Duration::from_secs(10);

/// Sends a request; `after` makes the result of the loading from the response.
pub(super) fn send(
    lua: &Lua,
    call: Call,
    after: impl FnOnce(Json) -> Result<Json, String> + Send + 'static,
) -> LuaResult<loading::LuaLoading> {
    loading::service(lua, "https", move |_| ask(call).and_then(after))
}

/// Turns names into public addresses only, or, for a plain request, only into addresses of this computer.
#[derive(Debug)]
struct Guarded {
    plain: bool,
}

impl Resolver for Guarded {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = DefaultResolver::default().resolve(uri, config, timeout)?;
        if self.plain {
            // Few local servers listen on IPv6, and Windows takes seconds to say so.
            addresses.sort_by_key(SocketAddr::is_ipv6);
        }
        if addresses.iter().any(|address| !allowed(address.ip(), self.plain)) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addresses)
    }
}

fn allowed(ip: IpAddr, plain: bool) -> bool {
    if plain { ip.is_loopback() } else { public_ip(ip) }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, ..)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a) && !matches!((a, b), (0x2001, 0..=0x1ff | 0xdb8) | (0x2002 | 0x3fff, _))
        }
    }
}

#[allow(deprecated)] // ring's TLS provider avoids an additional CMake toolchain for desktop exports.
fn ciphers() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn ask(call: Call) -> Result<Json, String> {
    if call.place.offline {
        return Err(OFFLINE.into());
    }
    let tls = ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(ciphers()).build();
    let plain = call.place.plain;
    let config = Config::builder()
        .tls_config(tls)
        .https_only(!plain)
        .timeout_global(Some(call.timeout))
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), Guarded { plain });
    let mut request = Request::builder().method(call.method).uri(call.place.uri);
    if let Some(headers) = request.headers_mut() {
        *headers = call.headers;
    }
    let failed = |e: ureq::Error| format!("request failed: {e}");
    let bad = |e: ureq::http::Error| e.to_string();
    let response = match call.body {
        Some(body) => agent.run(request.body(body).map_err(bad)?),
        None => agent.run(request.body(()).map_err(bad)?),
    }
    .map_err(failed)?;
    let status = response.status().as_u16();
    let mut headers = serde_json::Map::new();
    for (name, value) in response.headers() {
        if let Ok(value) = value.to_str() {
            // Several of one name are one list, as HTTP has it.
            let joined = headers.get(name.as_str()).and_then(Json::as_str).map(|before| format!("{before}, {value}"));
            headers.insert(name.to_string(), Json::String(joined.unwrap_or_else(|| value.to_string())));
        }
    }
    let data = response.into_body().with_config().limit(call.limit as u64).read_to_vec().map_err(|e| e.to_string())?;
    super::answer(status, headers, data)
}

/// The way to the thread of a socket, which closes the connection when this is gone.
pub(super) struct Say(Sender<Said>);

impl Say {
    pub(super) fn say(&self, message: Said) -> bool {
        self.0.send(message).is_ok()
    }
}

pub(super) fn open(place: Place, headers: HeaderMap, line: &SharedLine) -> Result<Say, String> {
    let (say, hear) = channel();
    let shared = line.clone();
    std::thread::Builder::new()
        .name("spark websocket".into())
        .spawn(move || {
            let result = connect(&place, headers).and_then(|mut socket| {
                lock(&shared).state = State::Open;
                talk(&mut socket, &shared, &hear)
            });
            let mut line = lock(&shared);
            line.state = State::Closed;
            line.error = result.err();
        })
        .map_err(|e| e.to_string())?;
    Ok(Say(say))
}

enum Wire {
    Plain(TcpStream),
    Secure(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Secure(s) => s.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Secure(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Secure(s) => s.flush(),
        }
    }
}

fn connect(place: &Place, headers: HeaderMap) -> Result<WebSocket<Wire>, String> {
    if place.offline {
        return Err(OFFLINE.into());
    }
    let mut found: Vec<SocketAddr> = (place.host.as_str(), place.port).to_socket_addrs().map_err(|e| e.to_string())?.collect();
    if found.is_empty() || found.iter().any(|a| !allowed(a.ip(), place.plain)) {
        return Err(format!("host not found: {}", place.host));
    }
    found.sort_by_key(|a| place.plain && a.is_ipv6());
    let mut last = String::new();
    let tcp = found.iter().find_map(|a| TcpStream::connect_timeout(a, CONNECT).map_err(|e| last = e.to_string()).ok()).ok_or(last)?;
    let set = |read: Duration| tcp.set_read_timeout(Some(read)).and_then(|()| tcp.set_write_timeout(Some(CONNECT)));
    set(CONNECT).and_then(|()| tcp.set_nodelay(true)).map_err(|e| e.to_string())?;
    let own = tcp.try_clone().map_err(|e| e.to_string())?;
    let wire = if place.plain {
        Wire::Plain(own)
    } else {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let config = rustls::ClientConfig::builder_with_provider(ciphers())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(place.host.clone()).map_err(|e| e.to_string())?;
        let session = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
        Wire::Secure(Box::new(rustls::StreamOwned::new(session, own)))
    };
    let mut request = place.uri.clone().into_client_request().map_err(|e| e.to_string())?;
    for (name, value) in &headers {
        request.headers_mut().insert(name.clone(), value.clone());
    }
    let config = WebSocketConfig::default().max_message_size(Some(BODY_LIMIT)).max_frame_size(Some(BODY_LIMIT));
    let (socket, _) = tungstenite::client::client_with_config(request, wire, Some(config)).map_err(|e| e.to_string())?;
    set(TURN).map_err(|e| e.to_string())?;
    Ok(socket)
}

fn is_quiet(e: &tungstenite::Error) -> bool {
    use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), WouldBlock | TimedOut | Interrupted))
}

/// Sends and listens in turns until one side is done.
fn talk(socket: &mut WebSocket<Wire>, line: &SharedLine, say: &Receiver<Said>) -> Result<(), String> {
    use tungstenite::Error;
    let done = |r: Result<(), Error>| match r {
        Err(Error::ConnectionClosed | Error::AlreadyClosed) => Ok(true),
        Err(e) if !is_quiet(&e) => Err(e.to_string()),
        _ => Ok(false),
    };
    loop {
        loop {
            let message = match say.try_recv() {
                Ok(Said::Text(text)) => Message::text(text),
                Ok(Said::Bytes(bytes)) => Message::binary(bytes),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Says goodbye and does not wait long for an answer.
                    let _ = socket.close(None);
                    for _ in 0..100 {
                        if socket.read().is_err_and(|e| !is_quiet(&e)) {
                            break;
                        }
                    }
                    return Ok(());
                }
            };
            if done(socket.write(message))? {
                return Ok(());
            }
        }
        if done(socket.flush())? {
            return Ok(());
        }
        if lock(line).heard.len() >= MAX_WAITING {
            // The other side waits until the script has caught up.
            std::thread::sleep(TURN);
            continue;
        }
        let said = match socket.read() {
            Ok(Message::Text(text)) => Said::Text(text.as_str().to_owned()),
            Ok(Message::Binary(bytes)) => Said::Bytes(bytes.to_vec()),
            Ok(_) => continue,
            Err(e) => {
                if done(Err(e))? {
                    return Ok(());
                }
                continue;
            }
        };
        lock(line).heard.push_back(said);
    }
}
