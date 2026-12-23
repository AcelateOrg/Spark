//! How `http` reaches the network in a browser: `fetch` and the page's own WebSockets. The browser checks certificates,
//! resolves names and asks the server whether this page may read its answers (CORS).

use std::cell::RefCell;
use std::rc::Rc;

use ::http::HeaderMap;
use js_sys::{ArrayBuffer, Uint8Array};
use mlua::Lua;
use serde_json::Value as Json;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{BinaryType, MessageEvent, RequestCredentials, RequestInit, RequestRedirect, Response, WebSocket};

use super::{BODY_LIMIT, Call, MAX_WAITING, OFFLINE, Place, Said, SharedLine, State, lock};
use crate::convert::LuaResult;
use crate::loading;

/// What JavaScript says about an error.
fn text(error: &JsValue) -> String {
    error.dyn_ref::<js_sys::Error>().map_or_else(|| format!("{error:?}"), |e| String::from(e.message()))
}

/// Sends a request; `after` makes the result of the loading from the response.
pub(super) fn send(
    lua: &Lua,
    call: Call,
    after: impl FnOnce(Json) -> Result<Json, String> + Send + 'static,
) -> LuaResult<loading::LuaLoading> {
    loading::awaited(lua, "https", move |answer, _| {
        spawn_local(async move { answer.give(ask(call).await.and_then(after)) });
    })
}

async fn ask(call: Call) -> Result<Json, String> {
    if call.place.offline {
        return Err(OFFLINE.into());
    }
    let failed = |e: JsValue| match text(&e) {
        said if said.contains("fetch") => {
            format!("request failed: {said} (the server is away, or it does not allow this page: CORS)")
        }
        said => format!("request failed: {said}"),
    };
    let window = web_sys::window().ok_or("no page")?;
    let options = RequestInit::new();
    options.set_method(call.method.as_str());
    options.set_credentials(RequestCredentials::Omit);
    options.set_redirect(RequestRedirect::Error);
    options.set_signal(Some(&web_sys::AbortSignal::timeout_with_u32(call.timeout.as_millis() as u32)));
    let headers = web_sys::Headers::new().map_err(failed)?;
    for (name, value) in &call.headers {
        headers.append(name.as_str(), value.to_str().map_err(|e| e.to_string())?).map_err(failed)?;
    }
    options.set_headers(&headers);
    if let Some(body) = &call.body {
        options.set_body(&Uint8Array::from(body.as_slice()));
    }
    let response = JsFuture::from(window.fetch_with_str_and_init(&call.place.uri.to_string(), &options)).await.map_err(failed)?;
    let response: Response = response.dyn_into().map_err(failed)?;
    let too_large = || format!("the response is larger than {} MiB", call.limit >> 20);
    let mut headers = serde_json::Map::new();
    for pair in response.headers().entries() {
        let pair: js_sys::Array = pair.map_err(failed)?.unchecked_into();
        if let (Some(name), Some(value)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
            headers.insert(name, Json::String(value));
        }
    }
    let length = headers.get("content-length").and_then(Json::as_str).and_then(|n| n.parse::<usize>().ok());
    if length.is_some_and(|n| n > call.limit) {
        return Err(too_large());
    }
    let data = JsFuture::from(response.array_buffer().map_err(failed)?).await.map_err(failed)?;
    let data = Uint8Array::new(&data);
    if data.length() as usize > call.limit {
        return Err(too_large());
    }
    super::answer(response.status(), headers, data.to_vec())
}

/// Functions the browser calls: they live as long as the socket.
type Hooks = (Closure<dyn FnMut()>, Closure<dyn FnMut(MessageEvent)>, Closure<dyn FnMut()>, Closure<dyn FnMut(web_sys::CloseEvent)>);

/// An open WebSocket. It is closed when this is gone.
pub(super) struct Say {
    socket: WebSocket,
    line: SharedLine,
    /// Said before the connection was there.
    early: Rc<RefCell<Vec<Said>>>,
    _hooks: Hooks,
}

fn transmit(socket: &WebSocket, message: &Said) -> bool {
    match message {
        Said::Text(text) => socket.send_with_str(text),
        Said::Bytes(bytes) => socket.send_with_u8_array(bytes),
    }
    .is_ok()
}

impl Say {
    pub(super) fn say(&self, message: Said) -> bool {
        if lock(&self.line).state == State::Connecting {
            self.early.borrow_mut().push(message);
            return true;
        }
        transmit(&self.socket, &message)
    }
}

impl Drop for Say {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onerror(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
        lock(&self.line).state = State::Closed;
    }
}

pub(super) fn open(place: Place, headers: HeaderMap, line: &SharedLine) -> Result<Say, String> {
    if place.offline {
        return Err(OFFLINE.into());
    }
    if !headers.is_empty() {
        return Err("a browser sends no headers of the game with a WebSocket; put what the server needs into the first message".into());
    }
    let socket = WebSocket::new(&place.uri.to_string()).map_err(|e| text(&e))?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    let early = Rc::<RefCell<Vec<Said>>>::default();
    let end = |line: &SharedLine, error: Option<String>| {
        let mut line = lock(line);
        line.state = State::Closed;
        line.error = line.error.take().or(error);
    };
    let opened = Closure::<dyn FnMut()>::new({
        let (socket, line, early) = (socket.clone(), line.clone(), early.clone());
        move || {
            lock(&line).state = State::Open;
            for message in early.take() {
                transmit(&socket, &message);
            }
        }
    });
    let heard = Closure::<dyn FnMut(MessageEvent)>::new({
        let (socket, line) = (socket.clone(), line.clone());
        move |event: MessageEvent| {
            let data = event.data();
            let said = match data.as_string() {
                Some(text) => Said::Text(text),
                None => Said::Bytes(Uint8Array::new(data.unchecked_ref::<ArrayBuffer>()).to_vec()),
            };
            let size = match &said {
                Said::Text(t) => t.len(),
                Said::Bytes(b) => b.len(),
            };
            let mut open = lock(&line);
            // A page cannot make the other side wait: a script that never listens loses the connection, not the memory.
            if size > BODY_LIMIT || open.heard.len() >= MAX_WAITING * 4 {
                open.error =
                    Some(if size > BODY_LIMIT { "a message is larger than 16 MiB" } else { "too many messages wait to be read" }.into());
                open.state = State::Closed;
                drop(open);
                let _ = socket.close();
                return;
            }
            open.heard.push_back(said);
        }
    });
    let failed = Closure::<dyn FnMut()>::new({
        let line = line.clone();
        move || end(&line, Some("the connection failed".into()))
    });
    let closed = Closure::<dyn FnMut(web_sys::CloseEvent)>::new({
        let line = line.clone();
        move |_| end(&line, None)
    });
    socket.set_onopen(Some(opened.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(heard.as_ref().unchecked_ref()));
    socket.set_onerror(Some(failed.as_ref().unchecked_ref()));
    socket.set_onclose(Some(closed.as_ref().unchecked_ref()));
    Ok(Say { socket, line: line.clone(), early, _hooks: (opened, heard, failed, closed) })
}
