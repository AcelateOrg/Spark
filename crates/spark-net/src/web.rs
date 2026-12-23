//! The WebSocket transport, for players in a browser: a page has no UDP. A host listens on the TCP port with the number
//! of its UDP port and has both kinds of players in one session ([`Both`]).
//!
//! One binary WebSocket message is one packet: its kind (one byte), then the payload.
//! - 0, 1, 2: a packet of a [`Channel`]. TCP loses nothing and keeps the order, so all three arrive; only a link that is
//!   behind drops what may be lost.
//! - `PING` and `PONG` time in milliseconds `u32`: the round-trip time, and a sign of life
//! - `BYE` reason (UTF-8)
//!
//! The host itself speaks plain `ws://`. A page that was loaded over https may only open `wss://`: a reverse proxy in
//! front of the host adds the certificate.

use crate::transport::Channel;

const PING: u8 = 3;
const PONG: u8 = 4;
const BYE: u8 = 5;

/// What a WebSocket message of the peer says.
enum Frame<'a> {
    Packet(Channel, &'a [u8]),
    Ping(&'a [u8]),
    Pong(u32),
    Bye(String),
}

fn kind_of(channel: Channel) -> u8 {
    match channel {
        Channel::Reliable => 0,
        Channel::Unreliable => 1,
        Channel::Sequenced => 2,
    }
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + payload.len());
    out.push(kind);
    out.extend_from_slice(payload);
    out
}

fn read(message: &[u8]) -> Option<Frame<'_>> {
    let (kind, rest) = message.split_first()?;
    Some(match *kind {
        0 => Frame::Packet(Channel::Reliable, rest),
        1 => Frame::Packet(Channel::Unreliable, rest),
        2 => Frame::Packet(Channel::Sequenced, rest),
        PING if rest.len() == 4 => Frame::Ping(rest),
        PONG => Frame::Pong(u32::from_le_bytes(rest.try_into().ok()?)),
        BYE => Frame::Bye(String::from_utf8_lossy(rest).chars().take(200).collect()),
        _ => return None,
    })
}

#[cfg(target_arch = "wasm32")]
mod client;
#[cfg(not(target_arch = "wasm32"))]
mod host;

#[cfg(target_arch = "wasm32")]
pub use client::{Links, WebClient, url_of};
#[cfg(not(target_arch = "wasm32"))]
pub use host::{Both, WebHost};
