//! Compute shaders of a game: buffers on the GPU and the work it is told to do with them.
//!
//! The world only writes down what to do; the renderer does it, in order, before it draws the next picture. Without a
//! GPU (checks and tests) nothing runs and a read never arrives.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::{ShaderId, TextureId};

/// Buffers a compute shader sees, `buffer1` to `buffer4`.
pub const SLOTS: usize = 4;
/// Buffers a surface or post shader reads, `buffer1` and `buffer2`.
pub const DRAWN_SLOTS: usize = 2;
/// Bytes of one element: `vec4<f32>`.
pub const ELEMENT: usize = 16;
/// The largest buffer, in elements (128 MiB).
pub const MAX_ELEMENTS: usize = 8 * 1024 * 1024;
/// Work that waits for a picture. When none is drawn, the oldest is dropped.
const MAX_WAITING: usize = 4096;
const MAX_WAITING_BYTES: usize = 256 * 1024 * 1024;

/// A buffer on the GPU. Numbers are never used twice, in any world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferId(pub u64);

/// Where the bytes of a read arrive.
pub type Reply = Arc<Mutex<Option<Vec<u8>>>>;

/// One run of a compute shader with everything it was set to at that moment.
#[derive(Clone, Debug)]
pub struct Run {
    pub shader: ShaderId,
    pub params: Vec<u8>,
    /// How often `compute` is called along each axis.
    pub size: [u32; 3],
    pub groups: [u32; 3],
    pub buffers: [Option<BufferId>; SLOTS],
    pub textures: [Option<TextureId>; 2],
    pub output: Option<TextureId>,
    pub time: f32,
    pub delta: f32,
    pub frame: u32,
}

#[derive(Clone, Debug)]
pub enum Command {
    Write { buffer: BufferId, offset: u64, bytes: Vec<u8> },
    Read { buffer: BufferId, offset: u64, len: u64, reply: Reply },
    Run(Box<Run>),
}

/// The buffers of a world and what waits for the GPU.
#[derive(Debug, Default)]
pub struct Compute {
    buffers: HashMap<BufferId, usize>,
    waiting: Mutex<Vec<Command>>,
}

impl Compute {
    /// A buffer of `elements` zeroed `vec4<f32>`.
    pub fn add(&mut self, elements: usize) -> Result<BufferId, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if !(1..=MAX_ELEMENTS).contains(&elements) {
            return Err(format!("a buffer holds 1 to {MAX_ELEMENTS} elements, got {elements}"));
        }
        let id = BufferId(NEXT.fetch_add(1, Ordering::Relaxed));
        self.buffers.insert(id, elements);
        Ok(id)
    }

    /// Elements in the buffer; `None` once it was freed.
    pub fn len(&self, id: BufferId) -> Option<usize> {
        self.buffers.get(&id).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    pub fn buffers(&self) -> impl Iterator<Item = (BufferId, usize)> + '_ {
        self.buffers.iter().map(|(id, n)| (*id, *n))
    }

    pub fn free(&mut self, id: BufferId) -> bool {
        self.buffers.remove(&id).is_some()
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
        self.waiting.get_mut().unwrap_or_else(PoisonError::into_inner).clear();
    }

    fn check(&self, id: BufferId, first: usize, count: usize) -> Result<u64, String> {
        let len = self.len(id).ok_or("the buffer was freed")?;
        if count == 0 || first.checked_add(count).is_none_or(|end| end > len) {
            return Err(format!("elements {first} to {} are outside the buffer of {len}", first.saturating_add(count)));
        }
        Ok((first * ELEMENT) as u64)
    }

    /// Puts whole elements into the buffer, starting with element `first`.
    pub fn write(&mut self, id: BufferId, first: usize, bytes: Vec<u8>) -> Result<(), String> {
        if !bytes.len().is_multiple_of(ELEMENT) {
            return Err(format!("an element is 4 numbers ({ELEMENT} bytes), got {} bytes", bytes.len()));
        }
        let offset = self.check(id, first, bytes.len() / ELEMENT)?;
        self.push(Command::Write { buffer: id, offset, bytes });
        Ok(())
    }

    /// Asks for elements; they arrive some frames later.
    pub fn read(&mut self, id: BufferId, first: usize, count: usize) -> Result<Reply, String> {
        let offset = self.check(id, first, count)?;
        let reply = Reply::default();
        self.push(Command::Read { buffer: id, offset, len: (count * ELEMENT) as u64, reply: reply.clone() });
        Ok(reply)
    }

    pub fn run(&mut self, run: Run) {
        self.push(Command::Run(Box::new(run)));
    }

    fn push(&mut self, command: Command) {
        let waiting = self.waiting.get_mut().unwrap_or_else(PoisonError::into_inner);
        waiting.push(command);
        let size = |c: &Command| if let Command::Write { bytes, .. } = c { bytes.len() } else { 0 };
        let mut bytes: usize = waiting.iter().map(size).sum();
        let mut drop = waiting.len().saturating_sub(MAX_WAITING);
        for c in waiting.iter().skip(drop) {
            if bytes <= MAX_WAITING_BYTES {
                break;
            }
            bytes -= size(c);
            drop += 1;
        }
        waiting.drain(..drop);
    }

    /// What the renderer has to do now.
    pub fn take(&self) -> Vec<Command> {
        std::mem::take(&mut self.waiting.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
