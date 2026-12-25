//! The scene's object records are addressed by lifetime, not by draw order. Only the small index
//! list is sorted, duplicated across passes or compacted by the GPU. Slots survive until the object
//! leaves the drawable set; neither empty scene nodes nor dead ObjectId generations consume VRAM.

use std::ops::Range;

use spark_core::ObjectId;

/// Hashes the small keys of a frame, which nobody outside chooses: several times faster than the default.
pub(crate) type Mixed = std::hash::BuildHasherDefault<Mixer>;

#[derive(Default)]
pub(crate) struct Mixer(u64);

impl std::hash::Hasher for Mixer {
    fn finish(&self) -> u64 {
        // The table takes its place from the low bits and its tag from the high ones.
        self.0 ^ (self.0 >> 32)
    }
    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            self.write_u64(u64::from_le_bytes(word));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(n.into());
    }
    fn write_u16(&mut self, n: u16) {
        self.write_u64(n.into());
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n.into());
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(23) ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

/// An object and which of its records: a second one while levels of detail swap, one per level for an instance set.
pub(crate) type SlotKey = (ObjectId, u8);

/// In Scene::iter order (strictly increasing object index), also the order of the candidate array.
/// The free list and the live rows together always cover 0..high_water with no gaps or duplicates.
#[derive(Default)]
pub(crate) struct ObjectSlots {
    rows: Vec<(SlotKey, u32)>,
    next: Vec<(SlotKey, u32)>,
    free: Vec<u32>,
}

impl ObjectSlots {
    pub(crate) fn high_water(&self) -> usize {
        self.rows.len() + self.free.len()
    }

    pub(crate) fn slot(&self, candidate: u32) -> u32 {
        self.rows[candidate as usize].1
    }

    /// Keep surviving generations in place. Retire *all* old rows before assigning new ones:
    /// replacing a high-index node with a low-index node must not temporarily double the allocation.
    pub(crate) fn sync(&mut self, ids: impl ExactSizeIterator<Item = SlotKey> + Clone) {
        if self.rows.len() == ids.len() && self.rows.iter().map(|r| r.0).eq(ids.clone()) {
            return;
        }
        let mut high = self.high_water() as u32;
        let mut old = self.rows.iter().copied().peekable();
        self.next.clear();
        self.next.reserve(ids.len());
        let place = |k: SlotKey| (k.0.index(), k.1);
        for id in ids {
            debug_assert!(self.next.last().is_none_or(|r| place(r.0) < place(id)));
            while old.peek().is_some_and(|r| place(r.0) < place(id)) {
                if let Some((_, slot)) = old.next() {
                    self.free.push(slot);
                }
            }
            // Compare the full handle. Reusing the scene index after destruction is a new allocation.
            let slot = old.next_if(|r| r.0 == id).map_or(u32::MAX, |r| r.1);
            self.next.push((id, slot));
        }
        self.free.extend(old.map(|r| r.1));
        for (_, slot) in &mut self.next {
            if *slot == u32::MAX {
                *slot = self.free.pop().unwrap_or_else(|| {
                    high += 1;
                    high - 1
                });
            }
        }
        std::mem::swap(&mut self.rows, &mut self.next);
        debug_assert_eq!(high as usize, self.high_water());
    }
}

// Bound the number of GPU queue writes even for randomly scattered edits. Use several regions, not
// one dirty envelope: touching the first and last object of a big scene need not upload all of it.
const REGIONS: usize = 16;

pub(crate) struct InstanceWrites<'a> {
    mirror: &'a mut Vec<u8>,
    valid: Range<usize>,
    stride: usize,
    dirty: [Range<usize>; REGIONS],
}

impl<'a> InstanceWrites<'a> {
    pub(crate) fn new(mirror: &'a mut Vec<u8>, needed: usize) -> Self {
        let valid = 0..mirror.len().min(needed);
        mirror.resize(needed, 0);
        Self { mirror, valid, stride: needed.div_ceil(REGIONS).max(4096), dirty: [const { 0..0 }; REGIONS] }
    }

    /// The compute pass can overwrite the color prefix of the list. A probe, CPU draw or a shadow
    /// that moved into that range must restore its addresses even if the CPU mirror did not change.
    pub(crate) fn invalidate_prefix(&mut self, bytes: usize) {
        self.valid.start = bytes;
    }

    /// Each row is staged once, in any order. Byte equality includes material, motion and skin edits.
    #[inline]
    pub(crate) fn stage(&mut self, slot: usize, record: &[u8]) {
        let start = slot * record.len();
        let end = start + record.len();
        let previous = &mut self.mirror[start..end];
        if start >= self.valid.start && end <= self.valid.end && previous == record {
            return;
        }
        previous.copy_from_slice(record);
        let range = &mut self.dirty[start / self.stride];
        range.start = if range.start == range.end { start } else { range.start.min(start) };
        range.end = range.end.max(end);
    }

    /// Merge adjacent regions into one write on growth or animation. Report bytes actually sent,
    /// including any unchanged rows in a merged range, not a count of logically changed objects.
    pub(crate) fn upload(self, mut write: impl FnMut(usize, &[u8])) -> u64 {
        let mut bytes = 0;
        let mut flush = |range: Range<usize>| {
            if !range.is_empty() {
                bytes += range.len() as u64;
                write(range.start, &self.mirror[range]);
            }
        };
        let mut pending = 0..0;
        for range in self.dirty.into_iter().filter(|r| !r.is_empty()) {
            if pending.end == range.start {
                pending.end = range.end;
            } else {
                flush(pending);
                pending = range;
            }
        }
        flush(pending);
        bytes
    }
}
