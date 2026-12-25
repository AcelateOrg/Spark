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
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ::http::{HeaderMap, HeaderName, HeaderValue, Method, Uri};
use mlua::{Buffer, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::{Value as Json, json};

use crate::application::Settings;
use crate::convert::*;
use crate::{loading, save};

#[cfg_attr(target_arch = "wasm32", path = "http_wire_web.rs")]
#[cfg_attr(not(target_arch = "wasm32"), path = "http_wire.rs")]
mod wire;

/// Most bytes one request sends or receives, and one message of a socket.
const BODY_LIMIT: usize = 16 * 1024 * 1024;
/// What `jobs.fetch` reads.
const FETCH_LIMIT: usize = 1024 * 1024;
const MAX_SOCKETS: usize = 16;
/// Messages a socket keeps for a script that does not ask for them.
const MAX_WAITING: usize = 4096;

/// Where a request may go. `plain` is without TLS: a server on this computer.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // a browser resolves and encrypts by itself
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

struct Call {
    place: Place,
    method: Method,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    timeout: Duration,
    limit: usize,
}

/// What a script gets for a response.
fn answer(status: u16, headers: serde_json::Map<String, Json>, data: Vec<u8>) -> Result<Json, String> {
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
    wire::send(lua, call, Ok)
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
    wire::send(lua, call, |mut answer| {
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
    wire::send(lua, call, |r| Ok(json!({ "status": r["status"], "text": r["text"] })))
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

struct LuaSocket {
    line: SharedLine,
    /// Dropping it closes the connection.
    say: Option<wire::Say>,
}

/// Open sockets of a game.
#[derive(Default)]
struct Sockets(Vec<std::sync::Weak<Mutex<Line>>>);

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
    let say = wire::open(place, extra, &line).map_err(|e| rt(format!("{what}: {e}")))?;
    Ok(LuaSocket { line, say: Some(say) })
}

/// Whether a socket could still hear something.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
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
            Ok(lock(&this.line).state != State::Closed && this.say.as_ref().is_some_and(|say| say.say(message)))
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
