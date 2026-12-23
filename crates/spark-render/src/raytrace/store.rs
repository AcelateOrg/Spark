//! One buffer with the triangles of everything a ray can hit: shading a hit reads any of them.

use std::collections::BTreeMap;

/// Everything starts on a whole vertex.
const UNIT: u64 = 64;
const FIRST_BYTES: u64 = 4 << 20;

pub(super) struct Store {
    pub(super) buffer: wgpu::Buffer,
    /// Start and length of what is free.
    free: BTreeMap<u64, u64>,
    most: u64,
}

fn buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark ray geometry"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::BLAS_INPUT,
        mapped_at_creation: false,
    })
}

impl Store {
    pub(super) fn new(device: &wgpu::Device, most: u64) -> Self {
        let limits = device.limits();
        let most = most.min(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size) / UNIT * UNIT;
        let size = FIRST_BYTES.min(most);
        Self { buffer: buffer(device, size), free: BTreeMap::from([(0, size)]), most }
    }

    pub(super) fn bytes(&self) -> u64 {
        self.buffer.size()
    }

    /// Room for `bytes`, or `None` when the buffer may not grow any more. A bigger buffer takes the old one's contents.
    pub(super) fn take(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, bytes: u64) -> Option<u64> {
        let bytes = bytes.max(1).next_multiple_of(UNIT);
        if let Some(at) = self.fit(bytes) {
            return Some(at);
        }
        let old = self.buffer.size();
        let size = (old * 2).max((old + bytes).next_power_of_two()).min(self.most);
        if size < old + bytes {
            return None;
        }
        let bigger = buffer(device, size);
        encoder.copy_buffer_to_buffer(&self.buffer, 0, &bigger, 0, old);
        self.buffer = bigger;
        self.give(old, size - old);
        self.fit(bytes)
    }

    fn fit(&mut self, bytes: u64) -> Option<u64> {
        // The tightest hole: big ones stay for big meshes.
        let (&at, &len) = self.free.iter().filter(|(_, len)| **len >= bytes).min_by_key(|(_, len)| **len)?;
        self.free.remove(&at);
        if len > bytes {
            self.free.insert(at + bytes, len - bytes);
        }
        Some(at)
    }

    pub(super) fn give(&mut self, mut at: u64, bytes: u64) {
        let mut len = bytes.max(1).next_multiple_of(UNIT);
        if let Some((&before, &size)) = self.free.range(..at).next_back()
            && before + size == at
        {
            self.free.remove(&before);
            at = before;
            len += size;
        }
        if let Some(size) = self.free.remove(&(at + len)) {
            len += size;
        }
        self.free.insert(at, len);
    }
}
