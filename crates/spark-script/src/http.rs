//! Luau `http` global: requests and WebSockets to the hosts `game.toml` names in `http_hosts`.
//!
//! ```lua
//! local reply = http.post("https://api.example.com/scores", { name = "Ann", score = 120 })
//! local chat = http.socket("wss://chat.example.com/room")
//! ```
//!
//! Both work on threads of their own. A host on the internet is reached over TLS on port 443 at a public address; only
//! `localhost:PORT`, listed the same way, is reached without.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mlua::{Buffer, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::{Value as Json, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use ureq::config::Config;
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::application::Settings;
use crate::convert::*;
use crate::{loading, save};

/// Most bytes one request sends or receives, and one message of a socket.
const BODY_LIMIT: usize = 16 * 1024 * 1024;
/// What `jobs.fetch` reads.
const FETCH_LIMIT: usize = 1024 * 1024;
const MAX_SOCKETS: usize = 16;
/// Messages a socket keeps for a script that does not ask for them.
const MAX_WAITING: usize = 4096;
/// How long a socket listens before it looks for something to send.
const TURN: Duration = Duration::from_millis(5);
const CONNECT: Duration = Duration::from_secs(10);

/// Where a request may go. `plain` is without TLS: a server on this computer.
struct Place {
    uri: Uri,
    host: String,
    port: u16,
    plain: bool,
    /// Listed, but this run stays off the network.
    offline: bool,
}

const OFFLINE: &str = "checks, tests and previews reach only localhost";

fn place(lua: &Lua, url: &str, schemes: [&str; 2], what: &str) -> LuaResult<Place> {
    if url.len() > 4096 {
        return Err(rt(format!("{what}: URL is longer than 4096 bytes")));
    }
    let [secure, open] = schemes;
    let uri: Uri = url.parse().map_err(|_| rt(format!("{what}: '{url}' is not a URL")))?;
    let host = uri.host().ok_or_else(|| rt(format!("{what}: '{url}' has no hostname")))?.to_ascii_lowercase();
    let authority = uri.authority().map(|a| a.as_str().to_ascii_lowercase()).unwrap_or_default();
    let listed =
        |name: &str| lua.app_data_ref::<Settings>().is_some_and(|s| s.http_hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(name)));
    if host == "localhost" && uri.scheme_str() == Some(open) {
        let port = uri.port_u16().unwrap_or(80);
        if authority != format!("localhost:{port}") || !listed(&authority) {
            return Err(rt(format!("{what}: 'localhost:{port}' is not in game.toml http_hosts")));
        }
        return Ok(Place { uri, host, port, plain: true, offline: false });
    }
    if uri.scheme_str() != Some(secure) || !(authority == host || authority == format!("{host}:443")) {
        return Err(rt(format!("{what}: use {secure}:// on port 443 without a user name in the URL")));
    }
    if !listed(&host) {
        return Err(rt(format!("{what}: '{host}' is not in game.toml http_hosts")));
    }
    let offline = lua.app_data_ref::<Settings>().is_some_and(|s| s.offline);
    Ok(Place { uri, host, port: 443, plain: false, offline })
}

// ---- requests ------------------------------------------------------------------------------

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

struct Call {
    place: Place,
    method: Method,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    timeout: Duration,
    limit: usize,
}

#[allow(deprecated)] // ring's TLS provider avoids an additional CMake toolchain for desktop exports.
fn ciphers() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn send(call: Call) -> Result<Json, String> {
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
    let text = String::from_utf8(data).map_err(|_| "response body is not UTF-8".to_string())?;
    let is_json = headers.get("content-type").and_then(Json::as_str).is_some_and(|t| t.contains("json"));
    let parsed = is_json.then(|| serde_json::from_str::<Json>(&text).ok()).flatten();
    Ok(json!({ "status": status, "ok": (200..300).contains(&status), "headers": headers, "text": text, "json": parsed }))
}

/// A header a script sets; the ones that describe the connection itself are the engine's.
fn header(name: &str, value: &Value, what: &str) -> LuaResult<(HeaderName, HeaderValue)> {
    const OURS: [&str; 8] =
        ["host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "proxy-authorization"];
    let bad = || rt(format!("{what}: header '{name}' has a wrong name or value"));
    let lower = name.to_ascii_lowercase();
    if OURS.contains(&lower.as_str()) || lower.starts_with("sec-websocket") {
        return Err(rt(format!("{what}: the engine sets the header '{name}' itself")));
    }
    Ok((HeaderName::from_bytes(lower.as_bytes()).map_err(|_| bad())?, HeaderValue::from_str(&to_str(value, what)?).map_err(|_| bad())?))
}

fn headers(v: &Value, what: &str) -> LuaResult<HeaderMap> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: headers must be a table like {{ authorization = \"...\" }}"))) };
    let mut out = HeaderMap::new();
    for pair in t.pairs::<String, Value>() {
        let (name, value) = pair?;
        let (name, value) = header(&name, &value, what)?;
        out.insert(name, value);
    }
    Ok(out)
}

/// A string is sent as it is, a table as JSON.
fn body(v: &Value, what: &str) -> LuaResult<(Vec<u8>, &'static str)> {
    let (data, kind) = match v {
        Value::String(s) => (s.as_bytes().to_vec(), "text/plain; charset=utf-8"),
        Value::Buffer(b) => (b.to_vec(), "application/octet-stream"),
        v => {
            let json = save::to_json_for(v, what, "send")?;
            (serde_json::to_vec(&json).map_err(|e| rt(e.to_string()))?, "application/json")
        }
    };
    if data.len() > BODY_LIMIT {
        return Err(rt(format!("{what}: the body is larger than 16 MiB")));
    }
    Ok((data, kind))
}

fn request(lua: &Lua, url: &str, method: &str, opts: Option<Table>, content: Value, what: &str) -> LuaResult<loading::LuaLoading> {
    let mut call = Call {
        place: place(lua, url, ["https", "http"], what)?,
        method: Method::GET,
        headers: HeaderMap::new(),
        body: None,
        timeout: Duration::from_secs(10),
        limit: BODY_LIMIT,
    };
    let (mut method, mut content) = (method.to_string(), content);
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, v) = pair?;
        let field = format!("{what}: {key}");
        match key.as_str() {
            "url" => {}
            "method" => method = to_str(&v, &field)?.to_ascii_uppercase(),
            "headers" => call.headers = headers(&v, what)?,
            "body" => content = v,
            "timeout" => call.timeout = Duration::from_secs_f32(in_range(to_num(&v, &field)?, 0.1, 120.0, &field, " seconds")?),
            k => return Err(rt(format!("{what}: unknown option '{k}' (allowed: url, method, headers, body, timeout)"))),
        }
    }
    call.method = match method.as_str() {
        "GET" => Method::GET,
        "HEAD" => Method::HEAD,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        m => return Err(rt(format!("{what}: unknown method '{m}' (one of GET, HEAD, POST, PUT, PATCH, DELETE)"))),
    };
    let sends = matches!(call.method, Method::POST | Method::PUT | Method::PATCH);
    if !content.is_nil() {
        if !sends {
            return Err(rt(format!("{what}: a {method} request has no body")));
        }
        let (data, kind) = body(&content, what)?;
        call.headers.entry("content-type").or_insert(HeaderValue::from_static(kind));
        call.body = Some(data);
    } else if sends {
        call.body = Some(Vec::new());
    }
    loading::service(lua, "https", move |_| send(call))
}

/// One question to a server that answers with JSON; the loading gives what it said, or fails with its `error`.
pub(crate) fn json(lua: &Lua, url: &str, body: Option<Json>, what: &str) -> LuaResult<loading::LuaLoading> {
    let mut call = Call {
        place: place(lua, url, ["https", "http"], what)?,
        method: if body.is_some() { Method::POST } else { Method::GET },
        headers: HeaderMap::new(),
        body: body.map(|b| b.to_string().into_bytes()),
        timeout: Duration::from_secs(10),
        limit: FETCH_LIMIT,
    };
    if call.body.is_some() {
        call.headers.insert("content-type", HeaderValue::from_static("application/json"));
    }
    loading::service(lua, "https", move |_| {
        let mut answer = send(call)?;
        if answer["ok"] == true {
            return Ok(answer["json"].take());
        }
        Err(answer["json"]["error"].as_str().map_or_else(|| format!("the server answered {}", answer["status"]), str::to_string))
    })
}

/// `jobs.fetch(url)`.
pub(crate) fn fetch(lua: &Lua, url: String) -> LuaResult<loading::LuaLoading> {
    let call = Call {
        place: place(lua, &url, ["https", "http"], "jobs.fetch")?,
        method: Method::GET,
        headers: HeaderMap::new(),
        body: None,
        timeout: Duration::from_secs(10),
        limit: FETCH_LIMIT,
    };
    loading::service(lua, "https", move |_| send(call).map(|r| json!({ "status": r["status"], "text": r["text"] })))
}

// ---- sockets -------------------------------------------------------------------------------

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Connecting,
    Open,
    Closed,
}

enum Said {
    Text(String),
    Bytes(Vec<u8>),
}

#[derive(Default)]
struct Line {
    state: State,
    error: Option<String>,
    heard: VecDeque<Said>,
}

type SharedLine = Arc<Mutex<Line>>;

fn lock(line: &SharedLine) -> MutexGuard<'_, Line> {
    line.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sender is the life of the thread: it closes the connection when the last one is gone.
struct LuaSocket {
    line: SharedLine,
    say: Option<Sender<Said>>,
}

/// Open sockets of a game.
#[derive(Default)]
struct Sockets(Vec<std::sync::Weak<Mutex<Line>>>);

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

fn socket(lua: &Lua, (url, opts): (String, Option<Table>)) -> LuaResult<LuaSocket> {
    let what = "http.socket";
    let place = place(lua, &url, ["wss", "ws"], what)?;
    let mut extra = HeaderMap::new();
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, v) = pair?;
        match key.as_str() {
            "headers" => extra = headers(&v, what)?,
            k => return Err(rt(format!("{what}: unknown option '{k}' (allowed: headers)"))),
        }
    }
    let line = SharedLine::default();
    {
        let mut open = lua.app_data_mut::<Sockets>().ok_or_else(|| rt("http.socket: not available here"))?;
        open.0.retain(|l| l.upgrade().is_some_and(|l| lock(&l).state != State::Closed));
        if open.0.len() >= MAX_SOCKETS {
            return Err(rt(format!("{what}: at most {MAX_SOCKETS} sockets can be open")));
        }
        open.0.push(Arc::downgrade(&line));
    }
    let (say, hear) = channel();
    let shared = line.clone();
    std::thread::Builder::new()
        .name("spark websocket".into())
        .spawn(move || {
            let result = connect(&place, extra).and_then(|mut socket| {
                lock(&shared).state = State::Open;
                talk(&mut socket, &shared, &hear)
            });
            let mut line = lock(&shared);
            line.state = State::Closed;
            line.error = result.err();
        })
        .map_err(|e| rt(format!("{what}: {e}")))?;
    Ok(LuaSocket { line, say: Some(say) })
}

/// Whether a socket could still hear something.
pub(crate) fn busy(lua: &Lua) -> bool {
    lua.app_data_ref::<Sockets>()
        .is_some_and(|open| open.0.iter().filter_map(std::sync::Weak::upgrade).any(|l| lock(&l).state != State::Closed))
}

fn said(lua: &Lua, line: &SharedLine) -> LuaResult<Value> {
    // Not while the message becomes a Luau value: that may run the collector.
    let next = lock(line).heard.pop_front();
    Ok(match next {
        None => Value::Nil,
        Some(Said::Text(text)) => Value::String(lua.create_string(text)?),
        Some(Said::Bytes(bytes)) => Value::Buffer(lua.create_buffer(bytes)?),
    })
}

impl UserData for LuaSocket {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("state", |_, this| {
            Ok(match lock(&this.line).state {
                _ if this.say.is_none() => "closed",
                State::Connecting => "connecting",
                State::Open => "open",
                State::Closed => "closed",
            })
        });
        f.add_field_method_get("error", |_, this| Ok(lock(&this.line).error.clone()));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("send", |_, this, v: Value| {
            let message = match &v {
                Value::String(s) => Said::Text(
                    s.to_str()
                        .map_err(|_| rt("Socket:send: a string is sent as text and must be UTF-8; send bytes as a buffer"))?
                        .to_owned(),
                ),
                Value::Buffer(b) => Said::Bytes(Buffer::to_vec(b)),
                Value::Table(_) => Said::Text(save::to_json_for(&v, "Socket:send", "send")?.to_string()),
                v => return Err(rt(format!("Socket:send: expected a string, a buffer or a table, got {}", v.type_name()))),
            };
            let size = match &message {
                Said::Text(t) => t.len(),
                Said::Bytes(b) => b.len(),
            };
            if size > BODY_LIMIT {
                return Err(rt("Socket:send: the message is larger than 16 MiB"));
            }
            // What is said before the connection is there waits for it.
            Ok(lock(&this.line).state != State::Closed && this.say.as_ref().is_some_and(|say| say.send(message).is_ok()))
        });
        m.add_method("receive", |lua, this, ()| said(lua, &this.line));
        m.add_method("messages", |lua, this, ()| {
            let line = this.line.clone();
            lua.create_function(move |lua, ()| said(lua, &line))
        });
        m.add_method_mut("close", |_, this, ()| {
            this.say = None;
            Ok(())
        });
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Socket"));
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    lua.set_app_data(Sockets::default());
    let t = lua.create_table()?;
    t.set(
        "request",
        lua.create_function(|lua, opts: Table| {
            let url: Value = opts.get("url")?;
            request(lua, &to_str(&url, "http.request: url")?, "GET", Some(opts), Value::Nil, "http.request")
        })?,
    )?;
    t.set(
        "get",
        lua.create_function(|lua, (url, opts): (String, Option<Table>)| request(lua, &url, "GET", opts, Value::Nil, "http.get"))?,
    )?;
    t.set(
        "post",
        lua.create_function(|lua, (url, body, opts): (String, Value, Option<Table>)| request(lua, &url, "POST", opts, body, "http.post"))?,
    )?;
    t.set("socket", lua.create_function(socket)?)?;
    g.set("http", t)
}
