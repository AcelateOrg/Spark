//! Writes AVI files: Motion JPEG pictures and 16-bit PCM sound. Large, but every player and every cutting program opens
//! them, and nothing but this crate is needed to make them.

use std::io::{self, Seek, SeekFrom, Write};

/// A player of the first AVI format stops at 2 GiB: end the file and begin another one before that.
pub const MAX_BYTES: u64 = 1_900_000_000;

const HAS_INDEX: u32 = 0x10;
const INTERLEAVED: u32 = 0x100;
const KEY_FRAME: u32 = 0x10;

/// Samples per second and channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sound {
    pub rate: u32,
    pub channels: u16,
}

pub struct AviWriter<W: Write + Seek> {
    out: W,
    at: u64,
    index: Vec<u8>,
    frames: u32,
    /// Bytes of sound.
    sound: u64,
    align: u32,
    largest: u32,
    // Places of numbers that are known at the end.
    frames_at: [u64; 2],
    sound_at: Option<u64>,
    movi_at: u64,
}

impl<W: Write + Seek> AviWriter<W> {
    /// Begins a file of `width` x `height` pictures, `fps` in every second.
    pub fn new(out: W, width: u32, height: u32, fps: u32, sound: Option<Sound>) -> io::Result<Self> {
        if width == 0 || height == 0 || width > 65535 || height > 65535 || fps == 0 {
            return Err(io::Error::other(format!("a video cannot be {width}x{height} at {fps} frames per second")));
        }
        let align = sound.map_or(1, |s| s.channels as u32 * 2);
        let mut w =
            Self { out, at: 0, index: Vec::new(), frames: 0, sound: 0, align, largest: 0, frames_at: [0; 2], sound_at: None, movi_at: 0 };
        let streams = 1 + sound.is_some() as u32;
        let video_list = 4 + (8 + 56) + (8 + 40);
        let sound_list = 4 + (8 + 56) + (8 + 16);
        let header = 4 + (8 + 56) + (8 + video_list) + if sound.is_some() { 8 + sound_list } else { 0 };
        w.raw(b"RIFF")?;
        w.numbers(&[0])?;
        w.raw(b"AVI LIST")?;
        w.numbers(&[header])?;
        w.raw(b"hdrlavih")?;
        w.numbers(&[56, 1_000_000 / fps, 0, 0, HAS_INDEX | INTERLEAVED])?;
        w.frames_at[0] = w.at;
        w.numbers(&[0, 0, streams, 0, width, height, 0, 0, 0, 0])?;

        w.raw(b"LIST")?;
        w.numbers(&[video_list])?;
        w.raw(b"strlstrh")?;
        w.numbers(&[56])?;
        w.raw(b"vidsMJPG")?;
        w.numbers(&[0, 0, 0, 1, fps, 0])?;
        w.frames_at[1] = w.at;
        w.numbers(&[0, 0, u32::MAX, 0, 0, height << 16 | width])?;
        w.raw(b"strf")?;
        w.numbers(&[40, 40, width, height, 24 << 16 | 1])?;
        w.raw(b"MJPG")?;
        w.numbers(&[width * height * 3, 0, 0, 0, 0])?;
        if let Some(s) = sound {
            w.raw(b"LIST")?;
            w.numbers(&[sound_list])?;
            w.raw(b"strlstrh")?;
            w.numbers(&[56])?;
            w.raw(b"auds")?;
            w.numbers(&[0, 0, 0, 0, align, s.rate * align, 0])?;
            w.sound_at = Some(w.at);
            w.numbers(&[0, 0, u32::MAX, align, 0, 0])?;
            w.raw(b"strf")?;
            w.numbers(&[16, (s.channels as u32) << 16 | 1, s.rate, s.rate * align, 16 << 16 | align])?;
        }
        w.raw(b"LIST")?;
        w.numbers(&[0])?;
        w.movi_at = w.at;
        w.raw(b"movi")?;
        Ok(w)
    }

    fn raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.at += bytes.len() as u64;
        self.out.write_all(bytes)
    }

    fn numbers(&mut self, values: &[u32]) -> io::Result<()> {
        values.iter().try_for_each(|v| self.raw(&v.to_le_bytes()))
    }

    fn chunk(&mut self, id: &[u8; 4], bytes: &[u8]) -> io::Result<()> {
        let len = bytes.len() as u32;
        self.index.extend_from_slice(id);
        for v in [KEY_FRAME, (self.at - self.movi_at) as u32, len] {
            self.index.extend_from_slice(&v.to_le_bytes());
        }
        self.raw(id)?;
        self.numbers(&[len])?;
        self.raw(bytes)?;
        if len % 2 == 1 {
            self.raw(&[0])?;
        }
        self.largest = self.largest.max(len);
        Ok(())
    }

    /// One more picture as a JPEG file. An empty one shows the picture before it for longer.
    pub fn frame(&mut self, jpeg: &[u8]) -> io::Result<()> {
        self.frames += 1;
        self.chunk(b"00dc", jpeg)
    }

    /// Goes on with the sound: samples of all channels in turns.
    pub fn sound(&mut self, samples: &[i16]) -> io::Result<()> {
        if self.sound_at.is_none() || samples.is_empty() {
            return Ok(());
        }
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.sound += bytes.len() as u64;
        self.chunk(b"01wb", &bytes)
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    /// Bytes so far (see [`MAX_BYTES`]).
    pub fn bytes(&self) -> u64 {
        self.at + self.index.len() as u64
    }

    /// Writes the index and the numbers of the header. A file that was not finished does not play.
    pub fn finish(mut self) -> io::Result<W> {
        let movi = (self.at - self.movi_at) as u32;
        let index = std::mem::take(&mut self.index);
        self.raw(b"idx1")?;
        self.numbers(&[index.len() as u32])?;
        self.raw(&index)?;
        let total = (self.at - 8) as u32;
        let mut set = |at: u64, v: u32| {
            self.out.seek(SeekFrom::Start(at))?;
            self.out.write_all(&v.to_le_bytes())
        };
        set(4, total)?;
        set(self.movi_at - 4, movi)?;
        set(self.frames_at[0], self.frames)?;
        set(self.frames_at[1], self.frames)?;
        set(self.frames_at[1] + 4, self.largest)?;
        if let Some(at) = self.sound_at {
            set(at, (self.sound / self.align as u64) as u32)?;
        }
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()?;
        Ok(self.out)
    }
}
