//! The player's side, on the WebSocket of the browser. The browser calls back between two frames; what it brings waits
//! in the mailbox of the link until the game polls.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};
use web_time::Instant;

use super::{BYE, Frame, PING, PONG, frame, kind_of};
use crate::transport::{Channel, LinkStats, MAX_PAYLOAD, NetError, PeerId, Transport, TransportEvent};

/// Peer id of the host on a client.
const SERVER: PeerId = 1;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_millis(500);
/// What waits for a page in the background, which has no frames.
const MAX_WAITING_BYTES: usize = 8 * 1024 * 1024;
/// A page that comes back takes what waited in portions: the session disconnects a peer that sends more at once.
const MAX_PACKETS_PER_POLL: usize = 1024;
/// Bytes the browser has not sent yet: above the first number packets that may be lost are lost, above the second the
/// link is too slow.
const BEHIND: u32 = 64 * 1024;
const TOO_SLOW: u32 = 4 * 1024 * 1024;

#[derive(Default)]
struct Mail {
    open: bool,
    packets: VecDeque<(Channel, Vec<u8>)>,
    bytes: usize,
    /// Why the link is over.
    end: Option<String>,
    heard: Option<Instant>,
    stats: LinkStats,
}

type Mailbox = Arc<Mutex<Mail>>;

fn lock(mailbox: &Mailbox) -> MutexGuard<'_, Mail> {
    mailbox.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A socket with the functions it calls.
struct Line {
    socket: WebSocket,
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut(CloseEvent)>,
}

thread_local! {
    /// The sockets of the page. A transport may move between threads and an object of JavaScript may not, so a transport
    /// knows only the number of its line.
    static LINES: RefCell<(u32, HashMap<u32, Line>)> = RefCell::default();
}

fn with_socket<R>(line: u32, f: impl FnOnce(&WebSocket) -> R) -> Option<R> {
    LINES.with_borrow(|(_, lines)| lines.get(&line).map(|l| f(&l.socket)))
}

fn text(e: &JsValue) -> String {
    e.dyn_ref::<js_sys::Error>().map_or_else(|| format!("{e:?}"), |e| String::from(e.message()))
}

/// The URL for an address: `host:port` as other players use it, or a whole `wss://` URL. A page from https may only use
/// encrypted sockets.
pub fn url_of(addr: &str) -> String {
    if addr.starts_with("ws://") || addr.starts_with("wss://") {
        return addr.to_string();
    }
    let secure = web_sys::window().and_then(|w| w.location().protocol().ok()).is_some_and(|p| p == "https:");
    let local = ["localhost", "127.", "[::1]"].iter().any(|start| addr.starts_with(start));
    format!("{}://{addr}", if secure && !local { "wss" } else { "ws" })
}

/// A link to a host with `web = true`.
pub struct WebClient {
    line: u32,
    mail: Mailbox,
    started: Instant,
    last_ping: Instant,
    connected: bool,
    over: bool,
}

impl WebClient {
    pub fn connect(addr: &str) -> Result<Self, NetError> {
        let started = Instant::now();
        let mail = Mailbox::default();
        let line = open(&url_of(addr), &mail, started).map_err(|e| NetError::Io(format!("'{addr}': {}", text(&e))))?;
        Ok(Self { line, mail, started, last_ping: started, connected: false, over: false })
    }

    /// Ends the link; `bye` tells the host why.
    fn hang_up(&mut self, bye: Option<&str>) {
        self.over = true;
        let line = LINES.with_borrow_mut(|(_, lines)| lines.remove(&self.line));
        let Some(line) = line else { return };
        line.socket.set_onopen(None);
        line.socket.set_onmessage(None);
        line.socket.set_onclose(None);
        if let Some(reason) = bye {
            let _ = line.socket.send_with_u8_array(&frame(BYE, reason.as_bytes()));
        }
        let _ = line.socket.close();
    }
}

fn open(url: &str, mail: &Mailbox, started: Instant) -> Result<u32, JsValue> {
    let socket = WebSocket::new(url)?;
    socket.set_binary_type(BinaryType::Arraybuffer);
    let opened = Closure::<dyn FnMut()>::new({
        let mail = mail.clone();
        move || {
            let mut mail = lock(&mail);
            mail.open = true;
            mail.heard = Some(Instant::now());
        }
    });
    let message = Closure::<dyn FnMut(MessageEvent)>::new({
        let (mail, socket) = (mail.clone(), socket.clone());
        move |event: MessageEvent| {
            let bytes = js_sys::Uint8Array::new(&event.data()).to_vec();
            hear(&mut lock(&mail), &socket, &bytes, started);
        }
    });
    let closed = Closure::<dyn FnMut(CloseEvent)>::new({
        let mail = mail.clone();
        move |event: CloseEvent| {
            let mut mail = lock(&mail);
            let why = match (mail.open, event.was_clean()) {
                (false, _) => "the host did not answer (it must be started with web = true)",
                (true, true) => "closed",
                (true, false) => "timeout",
            };
            mail.end.get_or_insert_with(|| why.into());
        }
    });
    socket.set_onopen(Some(opened.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
    socket.set_onclose(Some(closed.as_ref().unchecked_ref()));
    let line = Line { socket, _open: opened, _message: message, _close: closed };
    Ok(LINES.with_borrow_mut(|(last, lines)| {
        *last += 1;
        lines.insert(*last, line);
        *last
    }))
}

/// Pings are answered here and not in a poll: a page in the background is still there.
fn hear(mail: &mut Mail, socket: &WebSocket, bytes: &[u8], started: Instant) {
    let now = Instant::now();
    mail.heard = Some(now);
    mail.stats.bytes_received += bytes.len() as u64;
    match super::read(bytes) {
        Some(Frame::Packet(channel, data)) => {
            mail.bytes += data.len();
            if mail.bytes > MAX_WAITING_BYTES {
                mail.packets.clear();
                mail.end.get_or_insert_with(|| "timeout".into());
                let _ = socket.close();
                return;
            }
            mail.packets.push_back((channel, data.to_vec()));
        }
        Some(Frame::Ping(sent)) => {
            let _ = socket.send_with_u8_array(&frame(PONG, sent));
        }
        Some(Frame::Pong(sent)) => {
            let time = now.duration_since(started).as_millis() as u32;
            let rtt = Duration::from_millis(u64::from(time.wrapping_sub(sent).min(10_000)));
            let old = mail.stats.rtt;
            mail.stats.rtt = if old.is_zero() { rtt } else { (old * 7 + rtt) / 8 };
        }
        Some(Frame::Bye(reason)) => {
            mail.end.get_or_insert(if reason.is_empty() { "closed".into() } else { reason });
        }
        None => {
            mail.end.get_or_insert_with(|| "a packet of another protocol".into());
        }
    }
}

impl Transport for WebClient {
    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        if peer != SERVER || !self.connected {
            return Err(NetError::UnknownPeer(peer));
        }
        if self.over {
            return Err(NetError::Closed);
        }
        if bytes.len() > MAX_PAYLOAD {
            return Err(NetError::TooBig { bytes: bytes.len(), max: MAX_PAYLOAD });
        }
        let message = frame(kind_of(channel), bytes);
        let sent = with_socket(self.line, |socket| {
            let waiting = socket.buffered_amount();
            if waiting > TOO_SLOW {
                return Err(NetError::TooSlow { messages: 0, bytes: waiting as usize });
            }
            if waiting > BEHIND && channel != Channel::Reliable {
                return Ok(0);
            }
            socket.send_with_u8_array(&message).map(|()| message.len()).map_err(|_| NetError::Closed)
        });
        lock(&self.mail).stats.bytes_sent += sent.unwrap_or(Err(NetError::Closed))? as u64;
        Ok(())
    }

    fn poll(&mut self, out: &mut Vec<TransportEvent>) {
        if self.over {
            return;
        }
        let now = Instant::now();
        let mail = self.mail.clone();
        let mut mail = lock(&mail);
        if mail.open && !self.connected {
            self.connected = true;
            out.push(TransportEvent::Connected(SERVER));
        }
        for _ in 0..MAX_PACKETS_PER_POLL {
            let Some((channel, bytes)) = mail.packets.pop_front() else { break };
            mail.bytes -= bytes.len();
            out.push(TransportEvent::Packet(SERVER, channel, bytes));
        }
        if !mail.packets.is_empty() {
            return; // the end comes after everything that was said before it
        }
        let silent = match mail.heard {
            Some(heard) => (now.duration_since(heard) > TIMEOUT).then_some("timeout"),
            None => (now.duration_since(self.started) > CONNECT_TIMEOUT).then_some("the host did not answer"),
        };
        if let Some(reason) = mail.end.take().or_else(|| silent.map(str::to_string)) {
            drop(mail);
            self.hang_up(None);
            out.push(TransportEvent::Disconnected(SERVER, reason));
            return;
        }
        if self.connected && now.duration_since(self.last_ping) >= PING_EVERY {
            self.last_ping = now;
            let time = now.duration_since(self.started).as_millis() as u32;
            with_socket(self.line, |socket| socket.send_with_u8_array(&frame(PING, &time.to_le_bytes())).is_ok());
        }
    }

    fn disconnect(&mut self, peer: PeerId, reason: &str) {
        if peer == SERVER && !self.over {
            self.hang_up(Some(reason));
        }
    }

    fn stats(&self, peer: PeerId) -> Option<LinkStats> {
        (peer == SERVER && self.connected && !self.over).then(|| lock(&self.mail).stats)
    }

    fn peers(&self) -> Vec<PeerId> {
        if self.connected && !self.over { vec![SERVER] } else { Vec::new() }
    }
}

impl Drop for WebClient {
    fn drop(&mut self) {
        if !self.over {
            self.hang_up(self.connected.then_some("closed"));
        }
    }
}

/// How a page reaches its host again.
pub struct Links {
    pub addr: String,
}

impl crate::Links for Links {
    fn dial(&mut self) -> Result<(Box<dyn Transport>, PeerId), String> {
        Ok((Box::new(WebClient::connect(&self.addr).map_err(|e| e.to_string())?), SERVER))
    }

    fn aim(&mut self, addr: &str, _key: Option<&str>) -> Result<(), String> {
        self.addr = addr.to_string();
        Ok(())
    }

    fn listen(&mut self, _players: u32, _web: bool) -> Result<(Box<dyn Transport>, u16), String> {
        Err("a page cannot be a host".into())
    }
}
