//! Spark Video (`.spv`): an engine-native video container that the engine decodes with plain Rust.
//!
//! The container is deliberately boring: a fixed header, a table of frame blobs, an optional WAV audio blob and
//! RLE-compressed RGBA8 frames. There is no system codec, no DLL and no unsafe code, so a packaged game plays video
//! on every platform the engine runs on. Authoring happens offline with [`Encoder`] (an authoring tool may turn a
//! source video into frames with ffmpeg); this crate reads and writes the finished file.
//!
//! Layout (little-endian, see [`HEADER_BYTES`]):
//!
//! ```text
//! 0   magic "SPKVID01"                        8 bytes
//! 8   version u16 = 1                          2
//! 10  flags u16 (bit 0: embedded audio)        2
//! 12  width u16                                2
//! 14  height u16                               2
//! 16  fps numerator u32                        4
//! 20  fps denominator u32                      4
//! 24  frame count u32                          4
//! 28  audio byte length u32                    4
//! 32  reserved u32 (0)                         4
//! 36  frame table: (offset u32, length u32) per frame
//! ... audio WAV blob, then the frame blobs
//! ```
//!
//! A frame blob is a sequence of tokens. `TOKEN_REPEAT` writes one RGBA colour `count` times; `TOKEN_LITERAL`
//! writes `count` raw RGBA pixels. Both counts are u16 so a 320x180 solid frame needs a handful of tokens.

pub mod avi;
mod player;

use std::fmt;
use std::ops::Range;

pub use player::Player;

/// File magic of Spark Video v1.
pub const MAGIC: &[u8; 8] = b"SPKVID01";
/// The only container version this build reads and writes.
pub const VERSION: u16 = 1;
/// Header size: magic, version, flags, size, rate, counts and the reserved word.
pub const HEADER_BYTES: usize = 36;
/// Largest frame side the engine accepts (a 4K texture is a video frame too).
pub const MAX_SIDE: u32 = 8192;
/// Frames per file: about 11 minutes at 144 fps.
pub const MAX_FRAMES: u32 = 100_000;
/// Largest WAV blob the format accepts (games use short clips; music belongs in `sound.play`).
pub const MAX_AUDIO_BYTES: u32 = 64 << 20;
/// Frame table entry: an absolute offset and a byte length.
const TABLE_ENTRY_BYTES: usize = 8;
/// `flags` bit 0: the file carries a WAV blob between the frame table and the frames.
const FLAG_AUDIO: u16 = 1;
/// A token that writes `count` copies of the following RGBA colour.
const TOKEN_REPEAT: u8 = 1;
/// A token that writes `count` raw RGBA pixels.
const TOKEN_LITERAL: u8 = 2;
/// Counts are u16 on disk.
const MAX_RUN: usize = u16::MAX as usize;

/// A malformed or unreadable `.spv` file. Every message names what was expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoError(String);

impl VideoError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for VideoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VideoError {}

/// What a clip is: size, rate, length and whether it carries audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    /// Frames per second, as written by the authoring tool.
    pub fps: f32,
    /// `frame_count / fps`, in seconds.
    pub duration: f32,
    pub frame_count: u32,
    pub audio: bool,
}

/// One decoded frame: straight RGBA8, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    /// The frame as straight RGBA8 bytes (what [`crate::Frame`] always holds).
    pub fn pixels(&self) -> &[u8] {
        &self.rgba
    }
}

/// A parsed `.spv` file. Frames decode on demand: the file stays as one byte buffer.
#[derive(Clone, Debug)]
pub struct Decoder {
    bytes: Vec<u8>,
    info: Info,
    /// Absolute byte ranges of the frame blobs, in frame order.
    frames: Vec<Range<usize>>,
    /// Absolute byte range of the WAV blob, when the file carries audio.
    audio: Option<Range<usize>>,
}

impl Decoder {
    /// Reads a `.spv` from memory. Every offset is checked before it is used.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, VideoError> {
        if bytes.len() < HEADER_BYTES {
            return Err(VideoError::new(format!(
                "not a Spark Video file: {} bytes, shorter than the {HEADER_BYTES}-byte header",
                bytes.len()
            )));
        }
        if &bytes[0..8] != MAGIC {
            return Err(VideoError::new("not a Spark Video file: the magic is not \"SPKVID01\""));
        }
        let version = u16_at(&bytes, 8)?;
        if version != VERSION {
            return Err(VideoError::new(format!(
                "Spark Video version {version} is not supported; this engine reads version {VERSION} (re-encode the clip)"
            )));
        }
        let flags = u16_at(&bytes, 10)?;
        let width = u32::from(u16_at(&bytes, 12)?);
        let height = u32::from(u16_at(&bytes, 14)?);
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(VideoError::new(format!("Spark Video frame size {width}x{height} is outside 1..={MAX_SIDE}")));
        }
        let fps_num = u32_at(&bytes, 16)?;
        let fps_den = u32_at(&bytes, 20)?;
        if fps_num == 0 || fps_den == 0 {
            return Err(VideoError::new("Spark Video frame rate is zero (the denominator and numerator must both be positive)"));
        }
        let frame_count = u32_at(&bytes, 24)?;
        if frame_count == 0 || frame_count > MAX_FRAMES {
            return Err(VideoError::new(format!("Spark Video has {frame_count} frames; it needs 1..={MAX_FRAMES}")));
        }
        let audio_len = u32_at(&bytes, 28)?;
        if audio_len > MAX_AUDIO_BYTES {
            return Err(VideoError::new(format!("Spark Video audio is {audio_len} bytes; the limit is {MAX_AUDIO_BYTES}")));
        }
        let table_len = usize::try_from(frame_count)
            .ok()
            .and_then(|n| n.checked_mul(TABLE_ENTRY_BYTES))
            .ok_or_else(|| VideoError::new("Spark Video frame table is too large"))?;
        let audio_len = audio_len as usize;
        let payload = HEADER_BYTES
            .checked_add(table_len)
            .and_then(|n| n.checked_add(audio_len))
            .filter(|n| *n <= bytes.len())
            .ok_or_else(|| VideoError::new("Spark Video is cut off before the end of its frame table or audio"))?;
        let audio = if flags & FLAG_AUDIO != 0 && audio_len > 0 {
            Some(HEADER_BYTES + table_len..HEADER_BYTES + table_len + audio_len)
        } else {
            None
        };

        let mut frames = Vec::with_capacity(frame_count as usize);
        for i in 0..frame_count as usize {
            let at = HEADER_BYTES + i * TABLE_ENTRY_BYTES;
            let offset = u32_at(&bytes, at)? as usize;
            let len = u32_at(&bytes, at + 4)? as usize;
            let end = offset
                .checked_add(len)
                .filter(|end| *end <= bytes.len())
                .ok_or_else(|| VideoError::new(format!("Spark Video frame {i} points past the end of the file")))?;
            if offset < payload || len == 0 {
                return Err(VideoError::new(format!("Spark Video frame {i} has an invalid offset or length")));
            }
            frames.push(offset..end);
        }

        let fps = fps_num as f32 / fps_den as f32;
        let duration = frame_count as f32 / fps;
        let info = Info { width, height, fps, duration, frame_count, audio: audio.is_some() };
        Ok(Self { bytes, info, frames, audio })
    }

    /// Reads and parses a `.spv` file from disk (authoring tools, not the runtime).
    pub fn from_file(path: impl AsRef<std::path::Path>) -> Result<Self, VideoError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|e| VideoError::new(format!("cannot read '{}': {e}", path.display())))?;
        Self::from_bytes(bytes)
    }

    /// Size, rate, length and audio flag of the clip.
    pub fn info(&self) -> Info {
        self.info
    }

    /// Index of the frame shown at `seconds`: `floor(seconds * fps)`, clamped to the clip.
    pub fn frame_index_at(&self, seconds: f32) -> u32 {
        frame_index(self.info.fps, self.info.frame_count, seconds)
    }

    /// Decodes one frame. The pixel count must match the header exactly.
    pub fn frame(&self, index: u32) -> Result<Frame, VideoError> {
        let range = self
            .frames
            .get(index as usize)
            .ok_or_else(|| VideoError::new(format!("Spark Video frame {index} does not exist (0..{})", self.info.frame_count)))?;
        let blob = &self.bytes[range.clone()];
        let total = (self.info.width as usize)
            .checked_mul(self.info.height as usize)
            .ok_or_else(|| VideoError::new("Spark Video frame is too large"))?;
        let mut rgba = vec![0u8; total.checked_mul(4).ok_or_else(|| VideoError::new("Spark Video frame is too large"))?];
        let mut at = 0usize;
        let mut written = 0usize;
        while at < blob.len() {
            let token = blob[at];
            at += 1;
            match token {
                TOKEN_REPEAT => {
                    let count = usize::from(u16_at(blob, at)?);
                    at += 2;
                    let colour = blob.get(at..at + 4).ok_or_else(|| VideoError::new("Spark Video frame ends inside a repeat token"))?;
                    at += 4;
                    let end = written
                        .checked_add(count)
                        .filter(|end| *end <= total)
                        .ok_or_else(|| VideoError::new("Spark Video frame writes more pixels than its size"))?;
                    for pixel in rgba[written * 4..end * 4].as_chunks_mut::<4>().0 {
                        pixel.copy_from_slice(colour);
                    }
                    written = end;
                }
                TOKEN_LITERAL => {
                    let count = usize::from(u16_at(blob, at)?);
                    at += 2;
                    let len = count.checked_mul(4).ok_or_else(|| VideoError::new("Spark Video frame is too large"))?;
                    let pixels = blob.get(at..at + len).ok_or_else(|| VideoError::new("Spark Video frame ends inside a literal token"))?;
                    let end = written
                        .checked_add(count)
                        .filter(|end| *end <= total)
                        .ok_or_else(|| VideoError::new("Spark Video frame writes more pixels than its size"))?;
                    rgba[written * 4..end * 4].copy_from_slice(pixels);
                    written = end;
                    at += len;
                }
                other => {
                    return Err(VideoError::new(format!("Spark Video frame {index} has unknown token {other} at byte {at}")));
                }
            }
        }
        if written != total {
            return Err(VideoError::new(format!("Spark Video frame {index} decoded {written} of {total} pixels")));
        }
        Ok(Frame { width: self.info.width, height: self.info.height, rgba })
    }

    /// The embedded WAV bytes, when the clip carries audio.
    pub fn audio_wav(&self) -> Option<&[u8]> {
        self.audio.as_ref().map(|range| &self.bytes[range.clone()])
    }
}

/// Writes a `.spv` file. Used by the authoring CLI and the tests.
#[derive(Debug)]
pub struct Encoder {
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
    frames: Vec<Vec<u8>>,
    audio: Option<Vec<u8>>,
}

impl Encoder {
    /// Starts a clip at `fps_num / fps_den` frames per second.
    pub fn new(width: u32, height: u32, fps_num: u32, fps_den: u32) -> Result<Self, VideoError> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(VideoError::new(format!("frame size {width}x{height} is outside 1..={MAX_SIDE}")));
        }
        if fps_num == 0 || fps_den == 0 {
            return Err(VideoError::new("the frame rate needs a positive numerator and denominator"));
        }
        Ok(Self { width, height, fps_num, fps_den, frames: Vec::new(), audio: None })
    }

    /// Adds one straight RGBA8 frame. The pixel count must match the clip size.
    pub fn add_frame(&mut self, rgba: &[u8]) -> Result<(), VideoError> {
        if self.frames.len() >= MAX_FRAMES as usize {
            return Err(VideoError::new(format!("a clip holds at most {MAX_FRAMES} frames")));
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| VideoError::new("frame size is too large"))?;
        if rgba.len() != expected {
            return Err(VideoError::new(format!(
                "frame {} has {} bytes; {}x{} RGBA is {expected}",
                self.frames.len(),
                rgba.len(),
                self.width,
                self.height
            )));
        }
        self.frames.push(rgba.to_vec());
        Ok(())
    }

    /// Sets the embedded soundtrack. It must be a RIFF/WAVE blob (kira decodes it at play time).
    pub fn set_audio_wav(&mut self, wav: Vec<u8>) {
        self.audio = (!wav.is_empty()).then_some(wav);
    }

    /// Number of frames added so far.
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Encodes the finished container.
    pub fn finish(self) -> Result<Vec<u8>, VideoError> {
        if self.frames.is_empty() {
            return Err(VideoError::new("a Spark Video clip needs at least one frame"));
        }
        if let Some(wav) = &self.audio
            && (wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE")
        {
            return Err(VideoError::new("the embedded audio is not a RIFF/WAVE file"));
        }
        let blobs: Vec<Vec<u8>> = self.frames.iter().map(|frame| encode_frame(frame)).collect();
        let audio = self.audio.as_deref().unwrap_or_default();
        let frame_count = u32::try_from(blobs.len()).map_err(|_| VideoError::new("too many frames"))?;
        let audio_len = u32::try_from(audio.len()).map_err(|_| VideoError::new("the audio is too large"))?;
        let table_len = blobs.len().checked_mul(TABLE_ENTRY_BYTES).ok_or_else(|| VideoError::new("the frame table is too large"))?;
        let payload = HEADER_BYTES
            .checked_add(table_len)
            .and_then(|n| n.checked_add(audio.len()))
            .ok_or_else(|| VideoError::new("the clip is too large"))?;
        let mut offset = payload;
        let mut table = Vec::with_capacity(table_len);
        for blob in &blobs {
            let at = u32::try_from(offset).map_err(|_| VideoError::new("the clip is larger than 4 GiB"))?;
            let len = u32::try_from(blob.len()).map_err(|_| VideoError::new("one frame is larger than 4 GiB"))?;
            table.extend_from_slice(&at.to_le_bytes());
            table.extend_from_slice(&len.to_le_bytes());
            offset = offset.checked_add(blob.len()).ok_or_else(|| VideoError::new("the clip is too large"))?;
        }
        let mut out = Vec::with_capacity(offset);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        let flags = if audio.is_empty() { 0 } else { FLAG_AUDIO };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&(self.width as u16).to_le_bytes());
        out.extend_from_slice(&(self.height as u16).to_le_bytes());
        out.extend_from_slice(&self.fps_num.to_le_bytes());
        out.extend_from_slice(&self.fps_den.to_le_bytes());
        out.extend_from_slice(&frame_count.to_le_bytes());
        out.extend_from_slice(&audio_len.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&table);
        out.extend_from_slice(audio);
        for blob in blobs {
            out.extend_from_slice(&blob);
        }
        Ok(out)
    }
}

/// `floor(seconds * fps)` clamped to a valid frame index.
fn frame_index(fps: f32, frame_count: u32, seconds: f32) -> u32 {
    let last = frame_count.saturating_sub(1);
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let index = (seconds * fps).floor();
    if !index.is_finite() || index < 0.0 {
        return 0;
    }
    (index as u64).min(u64::from(last)) as u32
}

fn encode_frame(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.len() / 4;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < pixels {
        let run = repeat_at(rgba, i, pixels);
        if run >= 4 {
            out.push(TOKEN_REPEAT);
            out.extend_from_slice(&(run as u16).to_le_bytes());
            out.extend_from_slice(&rgba[i * 4..i * 4 + 4]);
            i += run;
            continue;
        }
        let start = i;
        let mut len = 0usize;
        while i < pixels && len < MAX_RUN {
            if i > start && repeat_at(rgba, i, pixels) >= 4 {
                break;
            }
            i += 1;
            len += 1;
        }
        out.push(TOKEN_LITERAL);
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&rgba[start * 4..i * 4]);
    }
    out
}

/// How many identical pixels start at `at`, capped at [`MAX_RUN`].
fn repeat_at(rgba: &[u8], at: usize, pixels: usize) -> usize {
    let first = &rgba[at * 4..at * 4 + 4];
    let mut run = 1usize;
    while at + run < pixels && run < MAX_RUN && &rgba[(at + run) * 4..(at + run) * 4 + 4] == first {
        run += 1;
    }
    run
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, VideoError> {
    let pair =
        at.checked_add(2).and_then(|end| bytes.get(at..end)).ok_or_else(|| VideoError::new("Spark Video is cut off inside the header"))?;
    Ok(u16::from_le_bytes([pair[0], pair[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, VideoError> {
    let word = at
        .checked_add(4)
        .and_then(|end| bytes.get(at..end))
        .ok_or_else(|| VideoError::new("Spark Video is cut off inside the header or frame table"))?;
    Ok(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
}
