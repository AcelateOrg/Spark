//! The scene's object records are addressed by lifetime, not by draw order. Only the small index
//! list is sorted, duplicated across passes or compacted by the GPU. Slots survive until the object
//! leaves the drawable set; neither empty scene nodes nor dead ObjectId generations consume VRAM.

use std::ops::Range;

use spark_core::ObjectId;

/// In Scene::iter order (strictly increasing object index), also the order of the candidate array.
/// The free list and the live rows together always cover 0..high_water with no gaps or duplicates.
#[derive(Default)]
pub(crate) struct ObjectSlots {
    rows: Vec<(ObjectId, u32)>,
    next: Vec<(ObjectId, u32)>,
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
    pub(crate) fn sync(&mut self, ids: impl ExactSizeIterator<Item = ObjectId> + Clone) {
        if self.rows.len() == ids.len() && self.rows.iter().map(|r| r.0).eq(ids.clone()) {
            return;
        }
        let mut high = self.high_water() as u32;
        let mut old = self.rows.iter().copied().peekable();
        self.next.clear();
        self.next.reserve(ids.len());
        for id in ids {
            debug_assert!(self.next.last().is_none_or(|r| r.0.index() < id.index()));
            while old.peek().is_some_and(|r| r.0.index() < id.index()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uniforms::ObjectUniform;

    /// The editor can share a device that supports the scene but not the six-buffer cull pass.
    /// Validation must stay clean both when the renderer is created and when it draws a frame.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shared_device_at_the_storage_floor_draws_without_gpu_culling() {
        use spark_core::{Color, Material, MeshData, Vec3, World};

        let _guard = crate::test_support::gpu_guard();
        let instance = wgpu::Instance::new(crate::init::with_backend_env(wgpu::InstanceDescriptor::new_without_display_handle_from_env()));
        let adapter = match crate::init::request_adapter(&instance, None) {
            Ok(adapter) => adapter,
            Err(error) => return crate::test_support::unavailable(&error),
        };
        let request = crate::limits::select(&crate::limits::AdapterCaps::of(&adapter));
        let mut limits = request.limits;
        limits.max_storage_buffers_per_shader_stage = limits.max_storage_buffers_per_shader_stage.min(crate::init::STORAGE_BUFFERS);
        if let Err(error) = crate::init::check_storage(&limits) {
            return crate::test_support::unavailable(&error);
        }
        let desc = wgpu::DeviceDescriptor { required_limits: limits, required_features: request.features, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let validation = crate::gpu_util::validation_scope(&device);
        let mut renderer = crate::Renderer::from_device(instance, &adapter, device, queue, 64, 64).unwrap();
        assert!(!renderer.gpu_culling());
        let mut world = World::default();
        world.scene.camera.position = Vec3::new(0.0, 0.0, 5.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.render.meshlet_lod = true;
        world.render.msaa = 1;
        let mesh = world.add_mesh(MeshData::cube(1.0));
        world.spawn(mesh, Material::unlit(Color::RED));
        let image = renderer.screenshot(&world);
        if let Some(error) = crate::gpu_util::scope_error(validation) {
            panic!("invalid CPU fallback: {error}");
        }
        let [red, green, blue, _] = image.unwrap().pixel(32, 32);
        assert!(red > green && red > blue, "expected the red cube in the middle");
        assert_eq!(renderer.last_stats().residency.cull_upload_bytes, 0);
    }

    #[test]
    fn object_slots_feed_sorted_colors_shadows_and_gpu_compaction() {
        use spark_core::{Color, Material, MeshData, Vec3, World};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(96, 64) else { return };
        renderer.set_occlusion(false);
        renderer.set_gpu_culling(false);
        let mut world = World::default();
        world.scene.camera.position = Vec3::new(0.0, 0.0, 5.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(2.0);
        world.scene.sun.intensity = 1.0;
        world.render.shadows = true;
        world.render.shadow_distance = 12.0;
        world.render.shadow_size = 256;
        world.render.shadow_cascades = 2;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let cube = world.add_mesh(MeshData::cube(0.8));
        let other = world.add_mesh(MeshData::cube(0.8));
        let left = world.spawn(cube, Material::unlit(Color::RED));
        let middle = world.spawn(other, Material::unlit(Color::GREEN));
        let right = world.spawn(cube, Material::unlit(Color::BLUE));
        world.scene[left].transform.position.x = -1.0;
        world.scene[right].transform.position.x = 1.0;
        let record = size_of::<ObjectUniform>() as u64;
        let cpu = renderer.screenshot(&world).unwrap();
        let cold = renderer.last_stats().residency;
        assert_eq!(cold.objects, 3);
        assert!(cold.draw_indices > 3, "the shadow passes must share these slots: {cold:?}");
        assert_eq!(cold.object_upload_bytes, 3 * record);
        assert_eq!(cold.index_upload_bytes, u64::from(cold.draw_indices) * 4);
        for (i, x) in [16, 48, 80].into_iter().enumerate() {
            let pixel = cpu.pixel(x, 32);
            assert!(pixel[i] > pixel[(i + 1) % 3] && pixel[i] > pixel[(i + 2) % 3], "wrong color at {x}: {pixel:?}");
        }

        // Geometry is identical. Re-batching moves the middle and right draw addresses only.
        world.scene[left].mesh = Some(other);
        assert!(renderer.screenshot(&world).unwrap() == cpu);
        let sorted = renderer.last_stats().residency;
        assert_eq!(sorted.object_upload_bytes, 0);
        assert!(sorted.index_upload_bytes > 0);
        renderer.set_gpu_culling(true);
        assert!(renderer.screenshot(&world).unwrap() == cpu);
        if renderer.gpu_culling() {
            assert!(renderer.last_stats().residency.cull_upload_bytes > 0);
            assert!(renderer.last_stats().residency.indirect_upload_bytes > 0);
        }
        assert!(renderer.screenshot(&world).unwrap() == cpu);
        let warm = renderer.last_stats().residency;
        assert_eq!((warm.object_upload_bytes, warm.index_upload_bytes, warm.cull_upload_bytes, warm.indirect_upload_bytes), (0, 0, 0, 0));

        // The visible prefix now points the left draw at the middle object. A direct draw on
        // returning to the CPU path must not trust an unchanged but GPU-overwritten index mirror.
        world.scene[left].transform.position.x = -99.0;
        let culled = renderer.screenshot(&world).unwrap();
        assert_ne!(culled.pixel(16, 32), cpu.pixel(16, 32));
        assert_eq!(culled.pixel(48, 32), cpu.pixel(48, 32));
        world.scene[left].transform.position.x = -1.0;
        renderer.set_gpu_culling(false);
        assert!(renderer.screenshot(&world).unwrap() == cpu);

        assert!(world.destroy_object(middle));
        let replacement = world.spawn(other, Material::unlit(Color::PURPLE));
        assert_eq!(middle.index(), replacement.index());
        assert_ne!(middle, replacement);
        let changed = renderer.screenshot(&world).unwrap();
        assert_ne!(changed.pixel(48, 32), cpu.pixel(48, 32));
        assert_eq!(changed.pixel(80, 32), cpu.pixel(80, 32));
        assert_eq!(renderer.last_stats().residency.object_upload_bytes, record);
    }

    #[test]
    fn level_transition_releases_peak_storage_but_visibility_changes_do_not() {
        use spark_core::{Color, Material, MeshData, Vec3, World};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(96, 64) else { return };
        renderer.set_occlusion(false);
        renderer.set_gpu_culling(true);
        let mut world = World::default();
        world.scene.camera.position = Vec3::new(0.0, 0.0, 9.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        let cube = world.add_mesh(MeshData::cube(1.0));
        world.spawn(cube, Material::unlit(Color::RED));
        let menu = renderer.screenshot(&world).unwrap();
        let initial = renderer.last_stats().residency;
        let dot = world.add_mesh(MeshData::cube(0.04));
        let mut crowd = Vec::new();
        for i in 1..8192 {
            let id = world.spawn(dot, Material::unlit(Color::BLUE));
            world.scene[id].transform.position = Vec3::new(((i % 128) as f32 - 64.0) * 0.08, ((i / 128) as f32 - 32.0) * 0.08, 0.5);
            crowd.push(id);
        }
        let festival = renderer.screenshot(&world).unwrap();
        let peak = renderer.last_stats().residency;
        assert!(peak.object_buffer_bytes >= 4 << 20);
        for &id in &crowd {
            world.scene[id].visible = false;
        }
        assert!(renderer.screenshot(&world).unwrap() == menu);
        assert_eq!(renderer.last_stats().residency.object_buffer_bytes, peak.object_buffer_bytes);
        world.note_scene_loaded("menu.scene", true);
        assert!(renderer.screenshot(&world).unwrap() == menu);
        let small = renderer.last_stats().residency;
        assert_eq!(small.object_buffer_bytes, initial.object_buffer_bytes);
        assert_eq!(small.index_buffer_bytes, initial.index_buffer_bytes);
        assert_eq!(small.cull_buffer_bytes, initial.cull_buffer_bytes);
        assert!(renderer.screenshot(&world).unwrap() == menu);
        let warm = renderer.last_stats().residency;
        assert_eq!((warm.object_upload_bytes, warm.index_upload_bytes, warm.cull_upload_bytes), (0, 0, 0));
        for id in crowd {
            world.scene[id].visible = true;
        }
        world.note_scene_loaded("festival.scene", true);
        assert!(renderer.screenshot(&world).unwrap() == festival);
    }

    #[test]
    fn stable_slots_track_generations_without_reserving_sparse_scene_indices() {
        let mut slots = ObjectSlots::default();
        let a = ObjectId::from_raw(10, 0);
        let b = ObjectId::from_raw(40, 0);
        let c = ObjectId::from_raw(1_000_000, 0);
        slots.sync([a, b, c].into_iter());
        assert_eq!(slots.high_water(), 3);
        slots.sync([b, c].into_iter());
        assert_eq!((slots.slot(0), slots.slot(1)), (1, 2));
        let next = ObjectId::from_raw(40, 1);
        let d = ObjectId::from_raw(2, 0);
        slots.sync([d, next, c].into_iter());
        assert_eq!(slots.rows, [(d, 1), (next, 0), (c, 2)]);
        assert_eq!(slots.high_water(), 3);
        slots.sync([].into_iter());
        slots.sync([a, b].into_iter());
        assert_ne!(slots.slot(0), slots.slot(1));
        assert_eq!(slots.high_water(), 3);
    }

    #[test]
    fn resident_instances_survive_edits_reordering_shrink_and_reallocation() {
        const SIZE: usize = size_of::<ObjectUniform>();
        let mut mirror = Vec::new();
        let mut device = Vec::new();
        let mut frame = |values: &[u8], replaced| {
            let needed = values.len() * SIZE;
            if replaced {
                mirror.clear();
                device.clear();
            }
            device.resize(needed, 0);
            let mut writes = InstanceWrites::new(&mut mirror, needed);
            for (slot, &value) in values.iter().enumerate().rev() {
                writes.stage(slot, &[value; SIZE]);
            }
            let mut ranges = Vec::new();
            writes.upload(|at, bytes| {
                device[at..at + bytes.len()].copy_from_slice(bytes);
                ranges.push((at, at + bytes.len()));
            });
            assert_eq!(device, values.iter().flat_map(|&v| [v; SIZE]).collect::<Vec<_>>());
            ranges
        };
        assert_eq!(frame(&[1, 2, 3, 4], false), [(0, 4 * SIZE)]);
        assert!(frame(&[1, 2, 3, 4], false).is_empty());
        assert_eq!(frame(&[1, 5, 3, 4], false), [(SIZE, 2 * SIZE)]);
        assert_eq!(frame(&[1, 4, 3, 5], false), [(SIZE, 4 * SIZE)]);
        assert!(frame(&[1, 4], false).is_empty());
        assert_eq!(frame(&[1, 4, 3], false), [(2 * SIZE, 3 * SIZE)]);
        assert_eq!(frame(&[1, 4, 3], true), [(0, 3 * SIZE)]);
        assert!(frame(&[], false).is_empty());
        let mut large = vec![1; 2048];
        assert_eq!(frame(&large, false), [(0, 2048 * SIZE)]);
        large[0] = 2;
        large[2047] = 3;
        assert_eq!(frame(&large, false), [(0, SIZE), (2047 * SIZE, 2048 * SIZE)]);
    }
}
