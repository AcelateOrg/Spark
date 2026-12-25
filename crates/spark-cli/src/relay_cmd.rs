//! `spark relay`: the meeting server of ADR 0020. It introduces hosts and players behind routers to each other and carries
//! their encrypted traffic when no direct way exists. It writes nothing to disk.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use spark_net::meet::{self, Limits, Server};

use crate::util::*;

const USAGE: &str = "usage: spark relay [--port N] [--listen ADDRESS] [--password TEXT] [--rooms N] [--rate KB] [--no-relay]";
/// How often it says what it does, when that changed.
const REPORT: Duration = Duration::from_secs(60);

fn number(args: &mut Vec<String>, name: &str, default: u32) -> Result<u32, String> {
    match take_value(args, name)? {
        Some(text) => text.parse().ok().filter(|n| *n > 0).ok_or_else(|| format!("{name} {text}: expected a number above 0")),
        None => Ok(default),
    }
}

fn start(mut args: Vec<String>) -> Result<(), String> {
    let port = number(&mut args, "--port", u32::from(meet::PORT))?;
    let port = u16::try_from(port).map_err(|_| format!("--port {port}: expected 1 to 65535"))?;
    let listen = match take_value(&mut args, "--listen")? {
        Some(a) => a.parse::<Ipv4Addr>().map_err(|_| format!("--listen {a}: expected an IPv4 address"))?,
        None => Ipv4Addr::UNSPECIFIED,
    };
    // From the environment nobody else on the machine sees it in the list of processes.
    let password = take_value(&mut args, "--password")?.or_else(|| std::env::var("SPARK_RELAY_PASSWORD").ok()).filter(|p| !p.is_empty());
    let own = Limits::default();
    let limits = Limits {
        rooms: number(&mut args, "--rooms", own.rooms as u32)? as usize,
        rate: number(&mut args, "--rate", own.rate / 1024)?.saturating_mul(1024),
        relay: !take_flag(&mut args, "--no-relay"),
        ..own
    };
    if !args.is_empty() {
        return Err(USAGE.into());
    }
    let address = (IpAddr::V4(listen), port);
    let socket = UdpSocket::bind(address).map_err(|e| format!("cannot listen on {listen}:{port}: {e}"))?;
    // Wakes up now and then to forget who left.
    socket.set_read_timeout(Some(Duration::from_millis(500))).map_err(|e| e.to_string())?;
    let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(8 * 1024 * 1024);
    let _ = socket2::SockRef::from(&socket).set_send_buffer_size(8 * 1024 * 1024);
    let guarded = if password.is_some() { ", hosts need the password" } else { "" };
    println!("meeting server on UDP {listen}:{port}{guarded}; Ctrl+C stops");
    let mut server = Server::new(Box::new(socket), password, limits);
    let mut said = (Instant::now(), server.tally());
    loop {
        server.step();
        if said.0.elapsed() < REPORT {
            continue;
        }
        let now = server.tally();
        let old = std::mem::replace(&mut said, (Instant::now(), now)).1;
        if now != old {
            println!(
                "{} hosts, {} players relayed; since the start {} calls, {} MB relayed, {} datagrams over the limit",
                now.rooms,
                now.relayed,
                now.calls,
                now.bytes / (1024 * 1024),
                now.dropped
            );
        }
    }
}

pub fn run(args: Vec<String>) -> i32 {
    match start(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("spark relay: {e}");
            2
        }
    }
}
