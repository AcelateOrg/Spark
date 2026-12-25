//! Asks the router of a home network to let a UDP port through (UPnP Internet Gateway Device), and takes it back at the
//! end. Runs on its own thread, because routers take seconds to answer.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERYBODY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
/// How long routers have to say that they are there.
const SEARCH: Duration = Duration::from_secs(3);
const PATIENCE: Duration = Duration::from_secs(4);
/// Longest answer that is read.
const MAX_ANSWER: u64 = 512 * 1024;
/// The router forgets the port by itself when Spark cannot take it back.
const LEASE: u32 = 3600;
const RENEW: Duration = Duration::from_secs(1500);
/// A router that did not answer may be starting again, and has forgotten the port then.
const RETRY: Duration = Duration::from_secs(60);
/// Whose the ports of the router are in this process. A session that ends must not close the port of the next one, which
/// may have asked for the same before the router answered the first. Held while the router is asked.
static OWNERS: Mutex<Option<HashMap<u16, u64>>> = Mutex::new(None);
static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
const KINDS: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortState {
    Asking,
    /// The port can be reached from the internet here.
    Open(SocketAddrV4),
    Failed(String),
}

/// A port of the router. Dropping it gives the port back.
pub struct OpenPort {
    state: Arc<Mutex<PortState>>,
    stop: Option<Sender<()>>,
    done: Receiver<()>,
}

impl OpenPort {
    /// Opens the way to a port of this computer, which has the addresses `own`.
    pub fn ask(own: &[Ipv4Addr], port: u16) -> Self {
        Self::ask_at(own, port, EVERYBODY)
    }

    /// [`OpenPort::ask`] with routers that listen somewhere else.
    pub fn ask_at(own: &[Ipv4Addr], port: u16, search: SocketAddrV4) -> Self {
        let state = Arc::new(Mutex::new(PortState::Asking));
        let (stop, stopped) = channel();
        let (finished, done) = channel();
        let shared = state.clone();
        let own = own.to_vec();
        let run = move || {
            let set = |new| *shared.lock().unwrap_or_else(|e| e.into_inner()) = new;
            keep(&own, port, search, &set, &stopped);
            let _ = finished.send(());
        };
        if let Err(e) = std::thread::Builder::new().name("spark router".into()).spawn(run) {
            *state.lock().unwrap_or_else(|e| e.into_inner()) = PortState::Failed(e.to_string());
        }
        Self { state, stop: Some(stop), done }
    }

    pub fn state(&self) -> PortState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Gives the port back and waits for the router, but not longer than this.
    pub fn close(mut self, patience: Duration) {
        self.stop = None;
        let _ = self.done.recv_timeout(patience);
    }
}

fn keep(own: &[Ipv4Addr], port: u16, search: SocketAddrV4, set: &dyn Fn(PortState), stopped: &Receiver<()>) {
    let me = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
    let gone = || !matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
    let start = || {
        let (ip, router) = find(own, search)?;
        if gone() {
            return Err("the session is over".to_owned());
        }
        let local = SocketAddrV4::new(ip, port);
        Ok((router.open_as(local, port, me)?, local, router))
    };
    let (mut open, mut local, mut router) = match start() {
        Ok(found) => found,
        Err(why) => return set(PortState::Failed(why)),
    };
    let mut wait = RENEW;
    set(PortState::Open(open));
    while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(wait) {
        // After a restart the router may have another address, need the port again, or listen somewhere else.
        let again = router.open_as(local, open.port(), me).or_else(|_| {
            let (new, at, found) = start()?;
            (local, router) = (at, found);
            Ok(new)
        });
        wait = if again.is_ok() { RENEW } else { RETRY };
        match again {
            Ok(new) => {
                if new.port() != open.port() {
                    router.close(open.port(), me);
                }
                open = new;
                set(PortState::Open(new));
            }
            Err(why) => set(PortState::Failed(why)),
        }
    }
    router.close(open.port(), me);
}

struct Router {
    at: SocketAddrV4,
    /// Path of the service that opens ports.
    control: String,
    kind: &'static str,
}

/// The router, and the address of this computer in its network.
fn find(own: &[Ipv4Addr], search: SocketAddrV4) -> Result<(Ipv4Addr, Router), String> {
    let io = |e: std::io::Error| format!("cannot look for the router: {e}");
    // The way to the internet may be a VPN, and the router is somewhere else: asks in every network.
    let (mut sockets, mut failed) = (Vec::new(), None);
    for ip in own {
        // One of the networks may be gone since the addresses were read.
        match UdpSocket::bind((*ip, 0)).and_then(|socket| socket.set_nonblocking(true).map(|()| socket)) {
            Ok(socket) => sockets.push((*ip, socket)),
            Err(e) => failed = Some(e),
        }
    }
    if sockets.is_empty() {
        return Err(failed.map_or_else(|| "this computer is in no network".to_owned(), io));
    }
    let start = Instant::now();
    let mut asked: Option<Instant> = None;
    let mut tried = Vec::new();
    let mut why = "no router answered (UPnP may be switched off in it)".to_owned();
    while start.elapsed() < SEARCH {
        // Twice: a datagram may be lost.
        if asked.is_none_or(|at| at.elapsed() > SEARCH / 2) {
            asked = Some(Instant::now());
            for kind in ["device:InternetGatewayDevice:1", "device:InternetGatewayDevice:2", "service:WANIPConnection:1"] {
                let text = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: {EVERYBODY}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:{kind}\r\n\r\n"
                );
                // A network without a way there is none with a router.
                sockets.iter().for_each(|(_, socket)| _ = socket.send_to(text.as_bytes(), search));
            }
        }
        let mut buf = [0u8; 2048];
        let heard = sockets.iter().find_map(|(ip, socket)| Some((*ip, socket.recv_from(&mut buf).ok()?)));
        let Some((ip, (n, SocketAddr::V4(from)))) = heard else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        let answer = String::from_utf8_lossy(&buf[..n]);
        let Some((at, path)) = header(&answer, "location").and_then(url) else { continue };
        // Only the one who answered, and only in the own network: nobody sends this computer anywhere else.
        if at.ip() != from.ip() || !(at.ip().is_private() || at.ip().is_loopback()) || tried.contains(&(at, path.to_owned())) {
            continue;
        }
        tried.push((at, path.to_owned()));
        match describe(at, path) {
            Ok(router) => return Ok((ip, router)),
            Err(e) => why = e,
        }
    }
    Err(why)
}

fn header<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    let lines = answer.lines().take_while(|l| !l.is_empty()).filter_map(|l| l.split_once(':'));
    lines.into_iter().find(|(key, _)| key.trim().eq_ignore_ascii_case(name)).map(|(_, value)| value.trim())
}

/// The address and path of `http://1.2.3.4:80/path`.
fn url(text: &str) -> Option<(SocketAddrV4, &str)> {
    let rest = text.strip_prefix("http://")?;
    let (host, path) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
    let at = host.parse().ok().or_else(|| Some(SocketAddrV4::new(host.parse().ok()?, 80)))?;
    (!path.contains(|c: char| c.is_whitespace() || c.is_control())).then_some((at, path))
}

/// The text of the first `<name>` in a piece of XML.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = xml;
    loop {
        let start = rest.find('<')? + 1;
        rest = &rest[start..];
        let end = rest.find('>')?;
        let full = rest[..end].split_whitespace().next().unwrap_or_default();
        if full.rsplit(':').next() == Some(name) && !full.starts_with('/') {
            let body = &rest[end + 1..];
            return Some(body[..body.find("</")?].trim());
        }
        rest = &rest[end..];
    }
}

fn describe(at: SocketAddrV4, path: &str) -> Result<Router, String> {
    let (status, text) = http(at, &format!("GET {path} HTTP/1.1\r\nHOST: {at}\r\nCONNECTION: close\r\n\r\n"))?;
    if status != 200 {
        return Err(format!("the router {at} answered {status}"));
    }
    for kind in KINDS {
        let service = text.split("<service>").skip(1).find(|s| tag(s, "serviceType") == Some(kind));
        let Some(control) = service.and_then(|s| tag(s, "controlURL")) else { continue };
        // A whole URL has to lead to the same router.
        let control = match url(control) {
            Some((host, path)) if host == at => path.to_owned(),
            Some(_) => continue,
            None if control.starts_with('/') => control.to_owned(),
            None => format!("/{control}"),
        };
        if !control.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Ok(Router { at, control, kind });
        }
    }
    Err(format!("the router {at} cannot open ports"))
}

/// The status and body of an answer.
fn http(at: SocketAddrV4, request: &str) -> Result<(u16, String), String> {
    let io = |e: std::io::Error| format!("the router {at} does not answer: {e}");
    let mut stream = TcpStream::connect_timeout(&at.into(), PATIENCE).map_err(io)?;
    stream.set_read_timeout(Some(PATIENCE)).map_err(io)?;
    stream.set_write_timeout(Some(PATIENCE)).map_err(io)?;
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut bytes = Vec::new();
    let start = Instant::now();
    let mut buf = [0u8; 4096];
    // In bytes: the name of a router may be in another encoding than UTF-8.
    let parts = |bytes: &[u8]| {
        let at = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
        Some((String::from_utf8_lossy(&bytes[..at]).into_owned(), at + 4))
    };
    let chunked = |head: &str| header(head, "transfer-encoding").is_some_and(|how| how.eq_ignore_ascii_case("chunked"));
    let whole = |bytes: &[u8]| {
        let (head, at) = parts(bytes)?;
        if chunked(&head) {
            return Some(bytes.ends_with(b"0\r\n\r\n"));
        }
        let length = header(&head, "content-length")?.parse::<usize>().ok()?;
        Some(bytes.len() - at >= length)
    };
    // Some routers keep the connection open in spite of `close`.
    while bytes.len() as u64 <= MAX_ANSWER && start.elapsed() < PATIENCE && whole(&bytes) != Some(true) {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(_) if !bytes.is_empty() => break,
            Err(e) => return Err(io(e)),
        }
    }
    let answer = parts(&bytes).and_then(|(head, at)| Some((head.split_whitespace().nth(1)?.parse().ok()?, head, &bytes[at..])));
    let Some((status, head, body)) = answer else {
        return Err(format!("the router {at} gave no proper answer"));
    };
    let body = if chunked(&head) { join_chunks(body) } else { body.to_vec() };
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// A body in pieces, each with its length in front.
fn join_chunks(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line) = body.windows(2).position(|w| w == b"\r\n") {
        let text = String::from_utf8_lossy(&body[..line]);
        let length = usize::from_str_radix(text.split(';').next().unwrap_or_default().trim(), 16).unwrap_or(0);
        let rest = &body[line + 2..];
        let Some(piece) = rest.get(..length).filter(|p| !p.is_empty()) else { break };
        out.extend_from_slice(piece);
        body = rest[length..].strip_prefix(b"\r\n").unwrap_or(&rest[length..]);
    }
    out
}

impl Router {
    /// `Err` = the number of the error, and a text.
    fn call(&self, action: &str, arguments: &str) -> Result<String, (u32, String)> {
        let body = format!(
            "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\">{arguments}</u:{action}>\
             </s:Body></s:Envelope>",
            self.kind
        );
        let request = format!(
            "POST {} HTTP/1.1\r\nHOST: {}\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{}#{action}\"\r\n\
             CONTENT-LENGTH: {}\r\nCONNECTION: close\r\n\r\n{body}",
            self.control,
            self.at,
            self.kind,
            body.len()
        );
        let (status, answer) = http(self.at, &request).map_err(|e| (0, e))?;
        if status == 200 {
            return Ok(answer);
        }
        let code = tag(&answer, "errorCode").and_then(|c| c.parse().ok()).unwrap_or(0);
        let text: String = tag(&answer, "errorDescription").unwrap_or("no reason").chars().filter(|c| !c.is_control()).take(100).collect();
        Err((code, format!("the router refused to open the port: {text} ({code})")))
    }

    /// Opens `port`, or one of the next when another computer has it.
    fn open_as(&self, local: SocketAddrV4, port: u16, owner: u64) -> Result<SocketAddrV4, String> {
        let answer = self.call("GetExternalIPAddress", "").map_err(|(_, why)| why)?;
        let ip = tag(&answer, "NewExternalIPAddress").and_then(|t| t.parse::<Ipv4Addr>().ok());
        let ip = ip.filter(|ip| !ip.is_unspecified()).ok_or("the router has no connection to the internet")?;
        if ip.is_private() || ip.is_loopback() || ip.is_link_local() || crate::meet::is_carrier(ip) {
            return Err(format!("the provider gives this network no public address (the router has {ip})"));
        }
        let mut last = String::new();
        let mut owners = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
        let owners = owners.get_or_insert_default();
        for port in (0..8).filter_map(|n| port.checked_add(n)) {
            // Some routers know only ports that stay open until they are closed.
            for lease in [LEASE, 0] {
                match self.call("AddPortMapping", &mapping(local, port, lease)) {
                    Ok(_) => {
                        owners.insert(port, owner);
                        return Ok(SocketAddrV4::new(ip, port));
                    }
                    Err((code, why)) => {
                        last = why;
                        if code != 725 {
                            break;
                        }
                    }
                }
            }
            if !last.ends_with("(718)") {
                break;
            }
        }
        Err(last)
    }

    fn close(&self, port: u16, owner: u64) {
        let mut owners = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
        let owners = owners.get_or_insert_default();
        if owners.get(&port) != Some(&owner) {
            return;
        }
        owners.remove(&port);
        let which = format!("<NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort><NewProtocol>UDP</NewProtocol>");
        if let Err((_, why)) = self.call("DeletePortMapping", &which) {
            log::warn!("net: port {port} of the router was not given back: {why}");
        }
    }
}

fn mapping(local: SocketAddrV4, port: u16, lease: u32) -> String {
    format!(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort><NewProtocol>UDP</NewProtocol>\
         <NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled>\
         <NewPortMappingDescription>Spark</NewPortMappingDescription><NewLeaseDuration>{lease}</NewLeaseDuration>",
        local.port(),
        local.ip()
    )
}
