//! Talking to each other: what a microphone hears becomes small packets ([`Talker`]), and a [`Listener`] makes sound of them
//! again although some are late, missing or in the wrong order. The codec is Opus.

use std::collections::BTreeMap;

use opus_pure::{Application, MAX_PACKET_BYTES, OpusDecoder, OpusEncoder};

/// Samples per second, one channel.
pub const RATE: u32 = 48_000;
/// Samples of a packet: 20 ms.
pub const FRAME: usize = 960;

/// First byte of a voice packet ([`crate::Net::send_raw`]).
pub const TAG: u8 = b'V';
/// Tag, flags, loudness, number `u16`, the player who speaks `u32`.
const HEADER: usize = 1 + 1 + 1 + 2 + 4;
/// Largest Opus packet that is taken.
const MAX_OPUS: usize = 512;
/// Set on the first packet after a pause.
const STARTS: u8 = 1;

/// A packet of a voice, without its sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Said {
    pub from: u32,
    /// 0..1
    pub level: f32,
}

/// What a voice packet says. `None`: it is not one.
pub fn read(packet: &[u8]) -> Option<Said> {
    if packet.len() <= HEADER || packet.len() > HEADER + MAX_OPUS || packet[0] != TAG {
        return None;
    }
    Some(Said { from: u32::from_le_bytes(packet[5..9].try_into().ok()?), level: f32::from(packet[2]) / 255.0 })
}

/// The host says who it is from, whatever the player wrote there.
pub fn sign(packet: &mut [u8], from: u32) {
    if packet.len() > HEADER {
        packet[5..9].copy_from_slice(&from.to_le_bytes());
    }
}

/// The microphone side.
pub struct Talker {
    encoder: OpusEncoder,
    /// Not a whole packet yet.
    waiting: Vec<f32>,
    /// The packet before the voice came: its first sound is often quiet.
    before: Option<Vec<f32>>,
    number: u16,
    /// Packets left to send after the voice got quiet.
    hang: u32,
    gain: f32,
    /// Quieter than this (0..1) is silence; 0 sends everything.
    pub gate: f32,
    /// Brings quiet and loud microphones to the same volume.
    pub level: bool,
}

/// Packets sent after the last loud one: the ends of words are quiet.
const HANG: u32 = 15;
/// Loudness speech is brought to, and the most it is raised by.
const LOUD: f32 = 0.12;
const MOST_GAIN: f32 = 8.0;

impl Talker {
    pub fn new(bits_per_second: u32) -> Result<Self, String> {
        let mut encoder = OpusEncoder::new(RATE as i32, 1, Application::Voip).map_err(|e| e.to_string())?;
        encoder.bitrate_bps = bits_per_second as i32;
        encoder.complexity = 5;
        encoder.use_inband_fec = true;
        encoder.packet_loss_perc = 10;
        Ok(Self { encoder, waiting: Vec::new(), before: None, number: 0, hang: 0, gain: 1.0, gate: 0.01, level: true })
    }

    pub fn set_bits(&mut self, per_second: u32) {
        self.encoder.bitrate_bps = per_second as i32;
    }

    pub fn is_talking(&self) -> bool {
        self.hang > 0
    }

    /// Nothing more will come: the next word starts anew.
    pub fn stop(&mut self) {
        self.waiting.clear();
        self.before = None;
        self.hang = 0;
    }

    /// Takes what the microphone heard, gives the packets to send.
    pub fn hear(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        self.waiting.extend_from_slice(samples);
        let mut out = Vec::new();
        let whole = self.waiting.len() / FRAME * FRAME;
        let frames: Vec<f32> = self.waiting.drain(..whole).collect();
        for frame in frames.as_chunks::<FRAME>().0 {
            let mut frame: Vec<f32> = frame.iter().map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }).collect();
            let loud = loudness(&frame);
            let was = self.hang > 0;
            if loud >= self.gate {
                self.hang = HANG;
            } else {
                self.hang = self.hang.saturating_sub(1);
            }
            if self.level && loud >= self.gate.max(1e-3) {
                // Down at once, up slowly.
                let to = (LOUD / loud).clamp(1.0 / MOST_GAIN, MOST_GAIN);
                self.gain += (to - self.gain) * if to < self.gain { 0.5 } else { 0.05 };
            }
            if self.level {
                // Above 0.7 it bends instead of clipping.
                frame.iter_mut().for_each(|s| *s = soft(*s * self.gain));
            }
            if self.hang == 0 {
                self.before = Some(frame);
                continue;
            }
            if !was && let Some(before) = self.before.take() {
                out.extend(self.pack(&before, STARTS));
                out.extend(self.pack(&frame, 0));
            } else {
                out.extend(self.pack(&frame, if was { 0 } else { STARTS }));
            }
        }
        out
    }

    fn pack(&mut self, frame: &[f32], flags: u8) -> Option<Vec<u8>> {
        let mut packet = vec![0u8; HEADER + MAX_PACKET_BYTES];
        let n = self.encoder.encode(frame, FRAME, &mut packet[HEADER..]).ok().filter(|n| (1..=MAX_OPUS).contains(n))?;
        packet.truncate(HEADER + n);
        packet[0] = TAG;
        packet[1] = flags;
        packet[2] = (loudness(frame).min(1.0) * 255.0) as u8;
        packet[3..5].copy_from_slice(&self.number.to_le_bytes());
        self.number = self.number.wrapping_add(1);
        Some(packet)
    }
}

fn loudness(frame: &[f32]) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32).sqrt()
}

fn soft(x: f32) -> f32 {
    let over = x.abs() - 0.7;
    if over <= 0.0 { x } else { x.signum() * (0.7 + 0.3 * (over / 0.3).tanh()) }
}

/// Packets kept before the first one is heard, at best and at worst.
const LEAST: usize = 2;
const MOST: usize = 12;
/// Invented packets in a row before it falls silent.
const INVENTED: u32 = 5;
/// Packets without a gap until a shorter wait is tried (10 s).
const CALM: u32 = 500;

/// The ear side: one voice.
pub struct Listener {
    decoder: OpusDecoder,
    packets: BTreeMap<u64, Vec<u8>>,
    /// Number of the newest packet, counted on where the `u16` turns over.
    newest: u64,
    /// The packet that is heard next.
    next: Option<u64>,
    /// Packets to wait for.
    depth: usize,
    invented: u32,
    calm: u32,
}

impl Listener {
    pub fn new() -> Result<Self, String> {
        let decoder = OpusDecoder::new(RATE as i32, 1).map_err(|e| e.to_string())?;
        Ok(Self { decoder, packets: BTreeMap::new(), newest: 1 << 20, next: None, depth: LEAST + 1, invented: 0, calm: 0 })
    }

    /// A packet arrived.
    pub fn push(&mut self, packet: &[u8]) {
        if read(packet).is_none() {
            return;
        }
        let number = u16::from_le_bytes([packet[3], packet[4]]);
        // The nearest number that ends in these 16 bits.
        let ahead = number.wrapping_sub(self.newest as u16) as i16;
        let number = self.newest.saturating_add_signed(i64::from(ahead));
        if packet[1] & STARTS != 0 && self.packets.is_empty() {
            self.next = None;
        }
        self.newest = self.newest.max(number);
        // Too late: something was invented in its place already.
        if self.next.is_some_and(|next| number < next) {
            return;
        }
        self.packets.insert(number, packet[HEADER..].to_vec());
        while self.packets.len() > MOST * 2 {
            self.packets.pop_first();
        }
    }

    /// Whether something can be heard.
    pub fn is_silent(&self) -> bool {
        self.next.is_none() && self.packets.is_empty()
    }

    /// The next 20 ms. False: silence.
    pub fn pull(&mut self, out: &mut [f32; FRAME]) -> bool {
        out.fill(0.0);
        let Some(first) = self.packets.first_key_value().map(|(n, _)| *n) else {
            let Some(next) = self.next else { return false };
            // Nothing came in time. Bridge it, and if it stays so the speaker has paused.
            self.invented += 1;
            if self.invented > INVENTED {
                self.next = None;
                self.invented = 0;
                return false;
            }
            self.next = Some(next + 1);
            let done = self.decoder.decode(&[], FRAME, out).is_ok();
            out.iter_mut().for_each(|s| *s = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 });
            return done;
        };
        let next = match self.next {
            Some(next) => next,
            None if self.packets.len() < self.depth && self.newest - first < self.depth as u64 => {
                // The end of something short must not wait for more forever.
                self.invented += 1;
                if self.invented <= self.depth as u32 {
                    return false;
                }
                first
            }
            None => first,
        };
        if self.invented > 0 && self.next.is_some() {
            // It ran dry in the middle of a word: wait longer from now on.
            self.depth = (self.depth + 1).min(MOST);
            self.calm = 0;
        }
        self.invented = 0;
        self.calm += 1;
        if self.calm > CALM {
            self.calm = 0;
            self.depth = (self.depth - 1).max(LEAST);
        }
        // Far behind: catch up, a packet at a time.
        let next = if self.packets.len() > self.depth + 4 { next.max(first) + 1 } else { next };
        self.packets.retain(|n, _| *n >= next);
        self.next = Some(next + 1);
        let done = match self.packets.remove(&next) {
            Some(packet) => self.decoder.decode(&packet, FRAME, out),
            None => match self.packets.get(&(next + 1)) {
                // The one after it carries a rough copy.
                Some(after) => self.decoder.decode_fec(after, FRAME, out),
                None => self.decoder.decode(&[], FRAME, out),
            },
        };
        if done.is_err() {
            out.fill(0.0);
        }
        // A packet made up on purpose decodes to a million times the loudest sound.
        out.iter_mut().for_each(|s| *s = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 });
        true
    }
}
