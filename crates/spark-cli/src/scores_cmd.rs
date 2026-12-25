//! `spark scores file.json --board NAME[:low] ...`: a small server for `leaderboard.online`.
//!
//! It keeps the best result of every player in memory and in one JSON file, written at most once a second. It speaks
//! plain HTTP and listens on this computer unless told otherwise: a web server with a certificate stands before it.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use engine::file_tx;
use serde_json::{Value, json};

use crate::util::*;

const USAGE: &str = "usage: spark scores file.json --board NAME[:low] [--board ...] [--listen ADDRESS] [--port N]";
/// Most bytes of the first lines of a request, and of its body.
const HEAD: u64 = 16 * 1024;
const BODY: usize = 8 * 1024;
/// Longest time one request may take.
const PATIENCE: Duration = Duration::from_secs(10);
/// Requests answered at the same time.
const CROWD: usize = 64;
/// ... of them for one address. A web server in front, here or in the same network, asks for
/// everybody and has no such limit.
const FROM_ONE: usize = 8;
/// Players of one board; the worst one leaves.
const PLAYERS: usize = 100_000;
const LIMIT: usize = 100;

#[derive(Clone)]
struct Line {
    player: String,
    score: f64,
    time: u64,
    data: Value,
    /// Only a hash of the key: the file does not let its reader speak for the players.
    owner: String,
}

#[derive(Default)]
struct Board {
    low: bool,
    /// The best first.
    lines: Vec<Line>,
}

struct Server {
    boards: Mutex<BTreeMap<String, Board>>,
    changed: AtomicBool,
    /// Requests being answered, by address.
    busy: Mutex<HashMap<IpAddr, usize>>,
}

/// One of the places for requests; free again when it is dropped.
struct Seat {
    server: Arc<Server>,
    of: IpAddr,
}

impl Seat {
    fn take(server: &Arc<Server>, of: IpAddr) -> Option<Self> {
        let of = of.to_canonical();
        let mut busy = server.busy.lock().unwrap_or_else(|e| e.into_inner());
        let mine = busy.get(&of).copied().unwrap_or(0);
        let near = match of {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
            IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
        };
        if busy.values().sum::<usize>() >= CROWD || (mine >= FROM_ONE && !near) {
            return None;
        }
        busy.insert(of, mine + 1);
        Some(Self { server: server.clone(), of })
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut busy = self.server.busy.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = busy.get_mut(&self.of) {
            *n -= 1;
            if *n == 0 {
                busy.remove(&self.of);
            }
        }
    }
}

type Answer = Result<Value, (u16, String)>;

fn lock(server: &Server) -> MutexGuard<'_, BTreeMap<String, Board>> {
    server.boards.lock().unwrap_or_else(|e| e.into_inner())
}

fn hash(key: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, key.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn bad(message: &str) -> (u16, String) {
    (400, message.to_string())
}

impl Board {
    fn above(&self, a: f64, b: f64) -> bool {
        if self.low { a < b } else { a > b }
    }

    fn shown(&self, from: usize, count: usize) -> Value {
        let lines = self.lines.iter().enumerate().skip(from).take(count);
        lines.map(|(i, l)| json!({ "place": i + 1, "player": l.player, "score": l.score, "time": l.time, "data": l.data })).collect()
    }

    fn submit(&mut self, new: Line) -> Answer {
        if let Some(old) = self.lines.iter().position(|l| l.player == new.player) {
            let line = &self.lines[old];
            if line.owner != new.owner {
                return Err((403, "this name belongs to another player".into()));
            }
            if !self.above(new.score, line.score) {
                return Ok(json!({ "place": old + 1, "score": line.score, "best": false }));
            }
            self.lines.remove(old);
        }
        // Of two equal results the first one made stands higher.
        let at = self.lines.partition_point(|l| !self.above(new.score, l.score));
        if at >= PLAYERS {
            return Err((409, "the board is full of better results".into()));
        }
        let score = new.score;
        self.lines.insert(at, new);
        self.lines.truncate(PLAYERS);
        Ok(json!({ "place": at + 1, "score": score, "best": true }))
    }
}

fn load(path: &Path) -> Result<Value, String> {
    match file_tx::read_optional(path) {
        Ok(None) => Ok(json!({})),
        Ok(Some(bytes)) => serde_json::from_slice(&bytes).map_err(|e| format!("'{}' is not a file of scores: {e}", path.display())),
        Err(e) => Err(format!("cannot read '{}': {e}", path.display())),
    }
}

fn read_board(low: bool, saved: &Value) -> Result<Board, String> {
    let mut board = Board { low, lines: Vec::new() };
    // Taking something else for an empty board would write over it.
    let lines = match saved {
        Value::Null => &[][..],
        Value::Array(lines) => lines,
        _ => return Err("not a list of results".into()),
    };
    for l in lines {
        let text = |key: &str| l[key].as_str().map(str::to_string).ok_or_else(|| format!("a line without '{key}'"));
        let score = l["score"].as_f64().ok_or("a line without 'score'")?;
        let time = l["time"].as_u64().unwrap_or(0);
        board.lines.push(Line { player: text("player")?, score, time, data: l["data"].clone(), owner: text("owner")? });
    }
    // The order may have been changed since.
    board.lines.sort_by(|a, b| if low { a.score.total_cmp(&b.score) } else { b.score.total_cmp(&a.score) }.then(a.time.cmp(&b.time)));
    Ok(board)
}

/// `saved` is the file as it was read: boards that are not served now stay in it.
fn store(server: &Server, path: &Path, saved: &mut Value) -> Result<(), String> {
    for (name, board) in lock(server).iter() {
        let line = |l: &Line| json!({ "player": l.player, "score": l.score, "time": l.time, "data": l.data, "owner": l.owner });
        saved[name] = board.lines.iter().map(line).collect();
    }
    file_tx::write_atomic(path, saved.to_string().as_bytes()).map_err(|e| format!("cannot write '{}': {e}", path.display()))
}

/// `%D0%90` and `+` back to text.
fn unescaped(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let digit = |b: Option<u8>| char::from(b?).to_digit(16);
                out.push((digit(bytes.next())? * 16 + digit(bytes.next())?) as u8);
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
    }
    String::from_utf8(out).ok()
}

fn answer(server: &Server, method: &str, target: &str, body: &[u8]) -> Answer {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let name = path.strip_prefix("/boards/").ok_or((404, "ask for /boards/<name>".to_string()))?;
    let unknown = || (404, format!("no board '{name}'"));
    match method {
        "GET" => {
            let (mut limit, mut around) = (10, None);
            for (key, value) in query.split('&').filter_map(|p| p.split_once('=')) {
                match key {
                    "limit" => limit = value.parse().map_err(|_| bad("limit: expected a number"))?,
                    "around" => around = Some(unescaped(value).ok_or_else(|| bad("around: not a name"))?),
                    _ => {}
                }
            }
            let limit = limit.clamp(1, LIMIT);
            let boards = lock(server);
            let board = boards.get(name).ok_or_else(unknown)?;
            let from = match around {
                None => 0,
                Some(player) => match board.lines.iter().position(|l| l.player == player) {
                    Some(at) => at.saturating_sub(limit / 2),
                    None => return Ok(json!([])),
                },
            };
            Ok(board.shown(from, limit))
        }
        "POST" => {
            let said: Value = serde_json::from_slice(body).map_err(|_| bad("the body is not JSON"))?;
            let player = said["player"].as_str().unwrap_or("");
            if player.is_empty() || player.chars().count() > 64 || player.chars().any(char::is_control) {
                return Err(bad("player: a name has 1 to 64 letters"));
            }
            let score = said["score"].as_f64().ok_or_else(|| bad("score: expected a number"))?;
            let key =
                said["key"].as_str().filter(|k| (16..=256).contains(&k.len())).ok_or_else(|| bad("key: expected 16 to 256 letters"))?;
            let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let line = Line { player: player.into(), score, time, data: said["data"].clone(), owner: hash(key) };
            let answer = lock(server).get_mut(name).ok_or_else(unknown)?.submit(line)?;
            server.changed.store(true, Ordering::Release);
            Ok(answer)
        }
        _ => Err((405, "only GET and POST".into())),
    }
}

/// Reads and writes until the deadline, however slowly the bytes go.
struct Patient<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Patient<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

impl Write for Patient<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_write_timeout(Some(left))?;
        // In pieces: one large write that goes out bit by bit would count its time from the start of each bit.
        self.stream.write(&buf[..buf.len().min(16 * 1024)])
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

fn hear(stream: &TcpStream, server: &Server) -> std::io::Result<Answer> {
    let mut input = BufReader::new(Patient { stream, until: Instant::now() + PATIENCE });
    let mut first = String::new();
    let mut length = 0;
    let mut head = (&mut input).take(HEAD);
    head.read_line(&mut first)?;
    loop {
        let mut line = String::new();
        if head.read_line(&mut line)? == 0 {
            return Ok(Err(bad("the request ends too early or is too long")));
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                let Ok(n) = value.trim().parse::<usize>() else { return Ok(Err(bad("content-length: expected a number"))) };
                length = n;
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                return Ok(Err((411, "send the body with a content-length".into())));
            }
        }
    }
    if length > BODY {
        return Ok(Err((413, format!("the body is larger than {BODY} bytes"))));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    let mut words = first.split_whitespace();
    let (Some(method), Some(target)) = (words.next(), words.next()) else { return Ok(Err(bad("not an HTTP request"))) };
    Ok(answer(server, method, target, &body))
}

fn say(stream: &TcpStream, answer: &Answer) -> std::io::Result<()> {
    let (status, body) = match answer {
        Ok(v) => (200, v.to_string()),
        Err((status, message)) => (*status, json!({ "error": message }).to_string()),
    };
    let word = if status == 200 { "OK" } else { "Error" };
    let text = format!(
        "HTTP/1.1 {status} {word}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut out = Patient { stream, until: Instant::now() + PATIENCE };
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn serve(listener: &TcpListener, server: &Arc<Server>) -> ! {
    loop {
        let Ok((stream, from)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Some(seat) = Seat::take(server, from.ip()) else { continue };
        // Without a thread the seat is dropped with the closure.
        let _ = std::thread::Builder::new().name("spark scores".into()).spawn(move || {
            if let Ok(answer) = hear(&stream, &seat.server) {
                let _ = say(&stream, &answer);
            }
        });
    }
}

struct Args {
    path: PathBuf,
    boards: Vec<(String, bool)>,
    address: SocketAddr,
}

fn parse(mut args: Vec<String>) -> Result<Args, String> {
    let mut boards = Vec::new();
    while let Some(text) = take_value(&mut args, "--board")? {
        let (name, order) = text.split_once(':').unwrap_or((&text, "high"));
        let named = (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if !named || !matches!(order, "high" | "low") {
            return Err(format!("--board {text}: expected NAME, NAME:high or NAME:low"));
        }
        boards.push((name.to_string(), order == "low"));
    }
    let listen = match take_value(&mut args, "--listen")? {
        Some(a) => a.parse::<IpAddr>().map_err(|_| format!("--listen {a}: expected an address like 0.0.0.0"))?,
        None => IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let port = match take_value(&mut args, "--port")? {
        Some(p) => p.parse::<u16>().map_err(|_| format!("--port {p}: expected a number"))?,
        None => 8090,
    };
    match args.as_slice() {
        [path] if !path.starts_with('-') && !boards.is_empty() => {
            Ok(Args { path: path.into(), boards, address: SocketAddr::new(listen, port) })
        }
        _ => Err(USAGE.into()),
    }
}

fn start(args: Args) -> Result<(), String> {
    let mut saved = load(&args.path)?;
    if !saved.is_object() {
        return Err(format!("'{}' is not a file of scores", args.path.display()));
    }
    let mut boards = BTreeMap::new();
    for (name, low) in args.boards {
        let board = read_board(low, &saved[&name]).map_err(|e| format!("'{}': {name}: {e}", args.path.display()))?;
        boards.insert(name, board);
    }
    let server = Arc::new(Server { boards: Mutex::new(boards), changed: AtomicBool::new(false), busy: Mutex::default() });
    // Says now, not after the first result, that the file cannot be written.
    store(&server, &args.path, &mut saved)?;
    let listener = TcpListener::bind(args.address).map_err(|e| format!("cannot listen on {}: {e}", args.address))?;
    println!("scores on http://{} ({}); Ctrl+C stops", args.address, args.path.display());
    let keeper = server.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if keeper.changed.swap(false, Ordering::AcqRel)
                && let Err(e) = store(&keeper, &args.path, &mut saved)
            {
                eprintln!("spark scores: {e}");
                keeper.changed.store(true, Ordering::Release);
            }
        }
    });
    serve(&listener, &server)
}

pub fn run(args: Vec<String>) -> i32 {
    match parse(args).and_then(start) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("spark scores: {e}");
            2
        }
    }
}
