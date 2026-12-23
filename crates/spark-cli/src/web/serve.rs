//! `spark web path/to/game`: exports the game for the browser and shows it there. A page needs a server, and this is a
//! small one for this computer only: it reads files of one folder and nothing else.

use std::io::{BufRead, BufReader, Read as _, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::util;

const PORT: u16 = 8791;
/// A request of a browser is a page of text; more is not one.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
const PATIENCE: Duration = Duration::from_secs(30);

fn help() -> &'static str {
    "usage: spark web path/to/game [--port N] [--no-open] [--out DIR] [--skip-check]\n\
     \n\
     Exports the game (`spark build --web`) and runs it in your browser. The path may also be a finished export.\n\
     Only this computer can open the page. Ctrl+C ends it.\n\
     \n\
     --port N        port of the page (default 8791, or a free one when it is taken)\n\
     --no-open       only print the address"
}

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", help());
        return util::EXIT_OK;
    }
    match show(args) {
        Ok(()) => util::EXIT_OK,
        Err(e) => {
            eprintln!("spark web: {e}");
            util::EXIT_FAILED
        }
    }
}

fn show(args: &[String]) -> Result<(), String> {
    let mut args = args.to_vec();
    let open = !util::take_flag(&mut args, "--no-open");
    let port = match args.iter().position(|a| a == "--port") {
        None => None,
        Some(at) => {
            let value = args.get(at + 1).and_then(|v| v.parse::<u16>().ok()).ok_or("--port needs a number, 1 to 65535")?;
            args.drain(at..at + 2);
            Some(value)
        }
    };
    let done = args.iter().map(PathBuf::from).find(|p| super::marked_output(p, super::WEB_OWNER));
    let folder = match done {
        Some(folder) => folder,
        None => super::build(&args)?.out,
    };
    let folder = folder.canonicalize().map_err(|e| format!("cannot open '{}': {e}", folder.display()))?;
    let listen = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    let listener = match port {
        Some(port) => listen(port).map_err(|e| format!("port {port} cannot be used: {e}"))?,
        None => listen(PORT).or_else(|_| listen(0)).map_err(|e| format!("no port can be used: {e}"))?,
    };
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let url = format!("http://127.0.0.1:{port}/");
    println!("spark web: {} is at {url} (Ctrl+C ends it)", util::plain_path(&folder));
    if open {
        browse(&url);
    }
    for stream in listener.incoming().flatten() {
        let folder = folder.clone();
        std::thread::spawn(move || {
            // A browser that went away in the middle is nothing to report.
            let _ = answer(stream, &folder, port);
        });
    }
    Ok(())
}

fn browse(url: &str) {
    let result = if cfg!(windows) {
        Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn()
    } else {
        Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(url).spawn()
    };
    if let Err(e) = result {
        eprintln!("spark web: warning: cannot open a browser: {e}");
    }
}

fn answer(mut stream: TcpStream, folder: &Path, port: u16) -> std::io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut lines = BufReader::new(stream.try_clone()?.take(MAX_REQUEST_BYTES)).lines();
    let request = lines.next().transpose()?.unwrap_or_default();
    let mut host = String::new();
    for line in lines {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            host = value.trim().to_string();
        }
    }
    let mut words = request.split(' ');
    let (method, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    // Another name for this address: a site that wants to read the folder through the browser of the user.
    let ours = [format!("127.0.0.1:{port}"), format!("localhost:{port}")].contains(&host);
    let file = file_of(folder, target).filter(|_| ours);
    let (status, kind, body) = match (method, file) {
        ("GET" | "HEAD", Some(path)) => ("200 OK", kind_of(&path), std::fs::read(&path)?),
        ("GET" | "HEAD", None) => ("404 Not Found", "text/plain", b"not found".to_vec()),
        _ => ("405 Method Not Allowed", "text/plain", b"only GET".to_vec()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    if method != "HEAD" {
        stream.write_all(&body)?;
    }
    stream.flush()
}

/// The file of a request, if it is inside the folder.
fn file_of(folder: &Path, target: &str) -> Option<PathBuf> {
    let name = target.split(['?', '#']).next()?.strip_prefix('/')?;
    let name = PathBuf::from(if name.is_empty() { "index.html".into() } else { decoded(name)? });
    if !name.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    // A link of the file system does not lead out either.
    let path = folder.join(name).canonicalize().ok()?;
    (path.starts_with(folder) && path.is_file()).then_some(path)
}

/// `%20` and the like.
fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(b) = rest.next() {
        out.push(if b == b'%' {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16);
            (digit(rest.next())? * 16 + digit(rest.next())?) as u8
        } else {
            b
        });
    }
    String::from_utf8(out).ok()
}

/// The types a browser insists on; it recognizes the others by their content.
fn kind_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}
