//! Spark devtools: the live link between a running game and Spark Editor.
//!
//! ```text
//!  spark-editor                               spark <game> --devtools 127.0.0.1:PORT
//!  ┌──────────────┐   EditorCommand (JSON)   ┌──────────────────────┐
//!  │ Server       │ ───────────────────────▶ │ Link (in the runner) │
//!  │ (listens)    │ ◀─────────────────────── │                      │
//!  └──────────────┘   GameMessage (JSON)     └──────────────────────┘
//! ```
//!
//! - Transport: TCP on localhost, one JSON object per line (easy to debug with `nc`).
//! - The editor listens, the game connects (the editor passes the address with `--devtools`).
//! - Logs are NOT sent here: the editor reads the game's stdout / stderr.
//! - Both sides do socket I/O on background threads: a slow or dead peer never stalls a frame.
//! - Versioned: [`PROTOCOL_VERSION`] travels in [`GameMessage::Hello`]; unknown messages are skipped.
#![forbid(unsafe_code)]

pub mod command_json;
pub mod debug;
mod link;
mod protocol;

pub use link::{GameHello, GameLink, Link, MAX_LINE, MAX_REPORTED, Server, ServerEvent, generate_token, tokens_match};
pub use protocol::*;

/// Bumped on incompatible changes of [`GameMessage`] / [`EditorCommand`] or of the handshake.
///
/// - 3: the editor authenticates the game: it hands out a token (`SPARK_DEVTOOLS_TOKEN`) and drops connections whose
///   `Hello` does not carry it. A v2 game already sends the token, so it still works; a v1 game (no token) is rejected.
///
/// - 4: commands. [`EditorCommand::Command`] carries the JSON form of a `spark_core::Command` (see [`command_json`]),
///   answered by [`GameMessage::CommandResult`]; [`ObjectInfo`] gains `node_id`. `SetObject` stays and now expands to
///   a batch of `SetProperty` in the game. A v2/v3 game ignores the new message, so the editor must not rely on the
///   result when the game's `Hello` says it is older than 4.
///
/// - 5: identity. [`GameMessage::Level`] says which scene files are loaded, [`EditorCommand::Command`] may name the scene its
///   node ids belong to, [`EditorCommand::Screenshot`] answers with a frame of the running game.
///
/// - 6: the script debugger. [`EditorCommand::Debug`] and [`GameMessage::Debug`] carry the messages of [`debug`]. An older
///   game does not know them: the client must look at the version of its `Hello` before it waits for an answer.
pub const PROTOCOL_VERSION: u32 = 6;

/// Oldest game protocol the editor still talks to (messages only grew since: 3 changed the handshake, 4 added messages).
pub const MIN_PROTOCOL_VERSION: u32 = 2;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Bytes as base64 text (pictures inside JSON).
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// [`base64_encode`] backwards. `None` for anything that is not base64.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes().filter(|c| *c != b'=') {
        acc = acc << 6 | B64.iter().position(|b| *b == c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Environment variable with the session token the editor hands to the game (sent back in `Hello`).
pub const TOKEN_ENV: &str = "SPARK_DEVTOOLS_TOKEN";

/// The runner flag that enables devtools: `spark game --devtools 127.0.0.1:50123`.
pub const FLAG: &str = "--devtools";

/// With [`FLAG`]: the game waits for [`debug::DebugCommand::Attach`] before it loads its scripts, so breakpoints in
/// `start()` and in the main chunk are hit.
pub const DEBUG_FLAG: &str = "--debug";
