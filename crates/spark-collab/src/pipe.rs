//! Messages of any size over `spark-net`: they are cut into frames, small ones go in front of the parts of a file, and
//! what got lost when the link was dialed again is sent once more. Every message arrives exactly once and in order.

use std::collections::VecDeque;
use std::time::Duration;

use spark_core::clock::Instant;
use spark_net::Net;
use spark_net::transport::Channel;

use crate::files::LARGEST;
use crate::wire::{BadMessage, Read, Reader, Wire, wire_enum};

const FRAME: usize = 32 << 10;
/// Bytes on their way at one time, well below what `spark-net` takes for a flood.
const AHEAD: usize = 512 << 10;
/// The largest message that is not a file.
const MESSAGE: usize = 128 << 20;
/// No answer for this long: asks whether frames got lost.
const SILENCE: Duration = Duration::from_millis(1500);

enum Frame {
    Part {
        no: u64,
        bulk: bool,
        last: bool,
        bytes: Vec<u8>,
    },
    /// All frames below `next` arrived; `again` = send the others once more.
    Ack {
        next: u64,
        again: bool,
    },
    Probe,
}
wire_enum!(Frame { 0 => Part { no, bulk, last, bytes }, 1 => Ack { next, again }, 2 => Probe });

/// What arrives.
pub enum Arrived {
    Message(Vec<u8>),
    File(Vec<u8>),
}

#[derive(Default)]
struct Outgoing {
    queue: VecDeque<Vec<u8>>,
    /// Of the first message.
    sent: usize,
}

impl Outgoing {
    fn next(&mut self) -> Option<(Vec<u8>, bool)> {
        let first = self.queue.front()?;
        let end = first.len().min(self.sent + FRAME);
        let part = first[self.sent..end].to_vec();
        let last = end == first.len();
        self.sent = end;
        if last {
            self.queue.pop_front();
            self.sent = 0;
        }
        Some((part, last))
    }
}

pub struct Pipe {
    peer: u32,
    messages: Outgoing,
    files: Outgoing,
    /// Sent and not acknowledged, with the number of the first.
    ahead: VecDeque<Vec<u8>>,
    first: u64,
    /// How many of `ahead` went out over the present link.
    posted: usize,
    in_flight: usize,
    heard: Instant,
    /// The next frame that is expected.
    next: u64,
    parts: Vec<u8>,
    file: Vec<u8>,
    owes: Option<bool>,
}

impl Pipe {
    pub fn new(peer: u32) -> Self {
        Self {
            peer,
            messages: Outgoing::default(),
            files: Outgoing::default(),
            ahead: VecDeque::new(),
            first: 0,
            posted: 0,
            in_flight: 0,
            heard: Instant::now(),
            next: 0,
            parts: Vec::new(),
            file: Vec::new(),
            owes: None,
        }
    }

    pub fn send(&mut self, message: &impl Wire) {
        self.messages.queue.push_back(crate::wire::encode(message));
    }

    pub fn send_file(&mut self, message: Vec<u8>) {
        self.files.queue.push_back(message);
    }

    /// The next file can be read from disk: what waits would go out in one go.
    pub fn wants_file(&self) -> bool {
        self.files.queue.len() < 64 && self.files.queue.iter().map(Vec::len).sum::<usize>() < AHEAD
    }

    pub fn is_idle(&self) -> bool {
        self.messages.queue.is_empty() && self.files.queue.is_empty() && self.ahead.is_empty()
    }

    /// A file is on its way in either direction.
    pub fn is_busy(&self) -> bool {
        !self.files.queue.is_empty() || !self.file.is_empty() || self.in_flight > FRAME
    }

    /// Bytes of a file that is just arriving.
    pub fn arriving(&self) -> u64 {
        self.file.len() as u64
    }

    pub fn receive(&mut self, bytes: &[u8]) -> Read<Option<Arrived>> {
        match Frame::get(&mut Reader::new(bytes))? {
            Frame::Ack { next, again } => {
                self.heard = Instant::now();
                while self.first < next
                    && let Some(frame) = self.ahead.pop_front()
                {
                    self.first += 1;
                    self.posted = self.posted.saturating_sub(1);
                    self.in_flight -= frame.len();
                }
                if again {
                    // They go out again with the next `flush`.
                    self.posted = 0;
                }
                Ok(None)
            }
            Frame::Probe => {
                self.owes = Some(true);
                Ok(None)
            }
            Frame::Part { no, bulk, last, bytes } => {
                if no != self.next {
                    // Twice is fine. A gap: what is missing went down with an old link.
                    self.owes = Some(no > self.next || self.owes == Some(true));
                    return Ok(None);
                }
                self.next += 1;
                self.owes = Some(self.owes == Some(true));
                let (whole, most) = if bulk { (&mut self.file, LARGEST as usize + 4096) } else { (&mut self.parts, MESSAGE) };
                if whole.len() + bytes.len() > most {
                    return Err(BadMessage("it is too long"));
                }
                whole.extend_from_slice(&bytes);
                if !last {
                    return Ok(None);
                }
                let whole = std::mem::take(whole);
                Ok(Some(if bulk { Arrived::File(whole) } else { Arrived::Message(whole) }))
            }
        }
    }

    /// Sends as much as may be on its way.
    pub fn flush(&mut self, net: &mut Net) {
        if let Some(again) = self.owes.take() {
            self.post(net, &Frame::Ack { next: self.next, again });
        }
        while let Some(frame) = self.ahead.get(self.posted) {
            if net.send_raw(self.peer, frame, Channel::Reliable).is_err() {
                return;
            }
            self.posted += 1;
        }
        while self.in_flight < AHEAD {
            let (bulk, part) = match self.messages.next() {
                Some(part) => (false, Some(part)),
                None => (true, self.files.next()),
            };
            let Some((bytes, last)) = part else { break };
            if self.ahead.is_empty() {
                self.heard = Instant::now();
            }
            let no = self.first + self.ahead.len() as u64;
            let frame = crate::wire::encode(&Frame::Part { no, bulk, last, bytes });
            self.in_flight += frame.len();
            let sent = net.send_raw(self.peer, &frame, Channel::Reliable).is_ok();
            self.ahead.push_back(frame);
            if !sent {
                return;
            }
            self.posted += 1;
        }
        if !self.ahead.is_empty() && self.heard.elapsed() > SILENCE {
            self.heard = Instant::now();
            self.post(net, &Frame::Probe);
        }
    }

    fn post(&self, net: &mut Net, frame: &Frame) {
        // A lost one is asked for again.
        let _ = net.send_raw(self.peer, &crate::wire::encode(frame), Channel::Reliable);
    }
}
