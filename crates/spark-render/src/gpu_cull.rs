//! GPU-driven culling: the frustum and Hi-Z phases run on the instance records the frame would draw, and the pass
//! writes the compacted per-batch instance lists and `DrawIndexedIndirect` arguments the color pass consumes.
//!
//! The CPU maintains one cull record per drawable (bounds, batch, object slot, opaque flag), uploading
//! only changed spans. The GPU rejects opaque records outside the frustum or behind the previous
//! frame's Hi-Z pyramid and appends survivors. Blended batches instead reuse CPU frustum visibility
//! and stable depth-sorted destinations. Both bump the same indirect instance count.
//!
//! `occlusion.rs` remains the source of the pyramid: the CPU decodes last frame's depth into eye distances along the
//! camera axis and uploads level 0 as a plain `array<f32>`, so the GPU never decodes a depth texture and cannot
//! disagree with the CPU about what a tile holds. A frame with no pyramid (the first frame, a camera cut) runs the
//! frustum phase only, exactly as the CPU path does.
//!
//! The pass never waits: its counters are copied into a staging buffer and polled at the start of the next frame,
//! so `gpu_visible` / `gpu_culled` are one frame old and no frame pays for another's GPU latency.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use spark_core::Mat4;

use crate::limits::GpuProfile;
use crate::occlusion::{MARGIN_BASE, MARGIN_FRACTION, Pyramid};
use crate::uniforms::*;

/// Invocations per workgroup of the cull shader.
const WORKGROUP: u32 = 64;
/// Storage buffers the cull bind group binds: records, counts, visible, args, objects, grid. The uniform params are a
/// seventh binding. A device that cannot bind them all runs the CPU path.
const STORAGE_BINDINGS: u32 = 6;
/// First size of every cull buffer; a frame that needs more grows it to the next power of two.
const INITIAL_BYTES: u64 = 256;
/// Visible and culled objects, then visible meshlets, coarse meshlets and emitted triangles.
const RESULT_COUNTERS: u64 = 5;
const STATS_BYTES: u64 = RESULT_COUNTERS * std::mem::size_of::<u32>() as u64;

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

/// GPU culling state: the switch, the compute pipeline, the buffers of one frame and the counters of the last one.
pub(crate) struct GpuCull {
    /// The game switch, on by default (see `Renderer::set_gpu_culling`).
    enabled: bool,
    /// What the device can actually do: desktop profile, indirect draws with a first-instance offset, and enough
    /// compute / storage limits for the cull bind group. A device without them uses the CPU path.
    layout: Option<wgpu::BindGroupLayout>,
    max_groups: u32,
    pipeline: Option<wgpu::ComputePipeline>,
    params: wgpu::Buffer,
    records: wgpu::Buffer,
    records_capacity: u64,
    records_mirror: Vec<u8>,
    /// One atomic per batch, then RESULT_COUNTERS frame counters.
    counts: wgpu::Buffer,
    counts_capacity: u64,
    args: wgpu::Buffer,
    args_capacity: u64,
    grid: wgpu::Buffer,
    grid_capacity: u64,
    /// Buffer the counters are copied into at the end of a dispatch and mapped at the start of the next frame.
    staging: wgpu::Buffer,
    mapped: bool,
    /// A copy into `staging` was encoded and has not been read yet.
    pending_copy: bool,
    map_state: Arc<AtomicU8>,
    /// Whether `prepare` encoded the dispatch for the frame being recorded.
    active: bool,
    last_culled: u32,
    last_visible: u32,
    last_meshlets: (u32, u32, u32),
    /// The compute pass modifies indirect counts. Reset its writable arguments from this resident
    /// template so a static scene never has to resend the same draw commands from the CPU.
    arg_seed: wgpu::Buffer,
    seed_capacity: u64,
    seed_mirror: Vec<u8>,
}

impl GpuCull {
    pub(crate) fn new(device: &wgpu::Device, profile: GpuProfile) -> Self {
        let limits = device.limits();
        // The shader needs the six storage bindings above and one 64-wide workgroup; the color pass then needs
        // `first_instance` in an indirect draw to point at a batch's list base.
        let available = profile == GpuProfile::Desktop
            && device.features().contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && limits.max_storage_buffers_per_shader_stage >= STORAGE_BINDINGS
            && limits.max_compute_invocations_per_workgroup >= WORKGROUP
            && limits.max_compute_workgroup_size_x >= WORKGROUP
            && limits.max_compute_workgroups_per_dimension > 0;
        if !available {
            log::info!(
                "GPU culling off: the device cannot run the cull pass (desktop profile, indirect first instance and {STORAGE_BINDINGS} storage buffers are required)"
            );
        }
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        // A shared device can run the three-buffer scene pass without granting six compute
        // bindings. wgpu validates layouts at creation, even when no dispatch will use them.
        let layout = available.then(|| {
            crate::gpu_util::bind_group_layout(
                device,
                "spark gpu cull",
                &[
                    crate::gpu_util::uniform_entry(0, false, size_of::<GpuCullParams>() as u64, wgpu::ShaderStages::COMPUTE),
                    storage(1, true),
                    storage(2, false),
                    storage(3, false),
                    storage(4, false),
                    storage(5, true),
                    storage(6, true),
                ],
            )
        });
        let storage_buffer = |label: &str, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: INITIAL_BYTES,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            enabled: true,
            layout,
            max_groups: limits.max_compute_workgroups_per_dimension,
            pipeline: None,
            params: crate::gpu_util::uniform_buffer(device, "spark gpu cull params", size_of::<GpuCullParams>() as u64),
            records: storage_buffer("spark gpu cull records", wgpu::BufferUsages::STORAGE),
            records_capacity: INITIAL_BYTES,
            records_mirror: Vec::new(),
            // COPY_SRC: the frame counters are copied to staging after both dispatches.
            counts: storage_buffer("spark gpu cull counts", wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
            counts_capacity: INITIAL_BYTES,
            args: storage_buffer("spark gpu cull args", wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT),
            args_capacity: INITIAL_BYTES,
            grid: storage_buffer("spark gpu cull grid", wgpu::BufferUsages::STORAGE),
            grid_capacity: INITIAL_BYTES,
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("spark gpu cull readback"),
                size: STATS_BYTES,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            mapped: false,
            pending_copy: false,
            map_state: Arc::new(AtomicU8::new(MAP_PENDING)),
            active: false,
            last_culled: 0,
            last_visible: 0,
            last_meshlets: (0, 0, 0),
            arg_seed: storage_buffer("spark gpu cull template", wgpu::BufferUsages::COPY_SRC),
            seed_capacity: INITIAL_BYTES,
            seed_mirror: Vec::new(),
        }
    }

    /// The switch and the device together: both must allow the pass.
    pub(crate) fn is_effective(&self) -> bool {
        self.enabled && self.layout.is_some()
    }

    pub(crate) fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.clear_frame();
        }
    }

    /// Did `prepare` encode the cull dispatch for the frame being recorded? Only then do its indirect arguments and
    /// compacted lists exist, and the draw loops may use them.
    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn dispatchable(&self, objects: usize) -> bool {
        (objects as u64).div_ceil(u64::from(WORKGROUP)) <= u64::from(self.max_groups).pow(2)
    }

    /// Called only when retiring a large scene. Keep the pipeline and any outstanding counter
    /// readback; the next dispatch must seed the replacement bounds even if the bytes match.
    pub(crate) fn trim_records(&mut self, device: &wgpu::Device, count: usize) {
        let needed = count * size_of::<GpuCullRecord>();
        if let Some(bytes) = crate::resources::reclaimed_capacity(self.records_capacity as usize, needed, INITIAL_BYTES as usize) {
            self.records = crate::gpu_util::object_storage(device, "spark gpu cull records", bytes);
            self.records_capacity = bytes as u64;
            self.records_mirror = Vec::new();
        }
    }

    pub(crate) fn capacities(&self) -> (u64, u64) {
        (self.records_capacity, self.seed_capacity + self.args_capacity)
    }

    pub(crate) fn args(&self) -> &wgpu::Buffer {
        &self.args
    }

    pub(crate) fn counts(&self) -> &wgpu::Buffer {
        &self.counts
    }

    pub(crate) fn meshlet_stats(&self) -> (u32, u32, u32) {
        self.last_meshlets
    }

    /// A frame with no color records: nothing to cull, and the counters honestly say so.
    pub(crate) fn clear_frame(&mut self) {
        self.active = false;
        self.last_culled = 0;
        self.last_visible = 0;
        self.last_meshlets = (0, 0, 0);
    }

    /// The last frame's counters: (culled, visible). 0 when the pass is off.
    pub(crate) fn stats(&self) -> (u32, u32) {
        if self.is_effective() { (self.last_culled, self.last_visible) } else { (0, 0) }
    }

    /// Read the counters of the previous frame's dispatch: one non-blocking poll, never a wait. A map still in
    /// flight leaves the last values in place; the pass keeps running, only the reported numbers lag.
    pub(crate) fn begin_frame(&mut self, device: &wgpu::Device) {
        if !self.pending_copy {
            return;
        }
        if !self.mapped {
            self.map_state.store(MAP_PENDING, Ordering::Release);
            let state = Arc::clone(&self.map_state);
            self.staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                state.store(if result.is_ok() { MAP_OK } else { MAP_FAILED }, Ordering::Release);
            });
            self.mapped = true;
        }
        if device.poll(wgpu::PollType::Poll).is_err() {
            self.staging.unmap();
            self.mapped = false;
            self.pending_copy = false;
            return;
        }
        if self.map_state.load(Ordering::Acquire) == MAP_PENDING {
            return;
        }
        if self.map_state.load(Ordering::Acquire) == MAP_FAILED {
            self.staging.unmap();
            self.mapped = false;
            self.pending_copy = false;
            return;
        }
        {
            let slice = self.staging.slice(..);
            if let Ok(data) = slice.get_mapped_range() {
                let word = |at: usize| u32::from_ne_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
                self.last_visible = word(0);
                self.last_culled = word(4);
                self.last_meshlets = (word(8), word(12), word(16));
            }
        }
        // The view must be dropped before the unmap: wgpu asserts on a buffer unmapped while a view is alive.
        self.staging.unmap();
        self.mapped = false;
        self.pending_copy = false;
    }

    /// Upload changed cull records, seed the indirect arguments, and encode the dispatch and its
    /// readback. Returns host bytes written to the cull records and indirect template respectively.
    ///
    /// `args` is one five-word block per batch, in the order color batches, sun batches, light batches: color batches
    /// start with an instance count of 0 (the pass fills it), the shadow batches with their CPU count (they are already
    /// culled by the CPU and only need the visible-list indirection).
    #[allow(clippy::too_many_arguments)] // one per GPU resource of the frame; a bundle struct would only move the list
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        objects: &wgpu::Buffer,
        visible: &wgpu::Buffer,
        view_proj: Mat4,
        pyramid: Option<&Pyramid>,
        record_count: usize,
        records: impl Iterator<Item = GpuCullRecord>,
        args: &[u32],
    ) -> (u64, u64) {
        self.active = false;
        let Some(layout) = self.layout.as_ref().filter(|_| self.enabled && record_count != 0) else {
            self.last_culled = record_count as u32;
            self.last_visible = 0;
            return (0, 0);
        };
        if self.pipeline.is_none() {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spark gpu cull"),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("spark gpu cull"),
                source: wgpu::ShaderSource::Wgsl(include_str!("shaders/gpu_cull.wgsl").into()),
            });
            self.pipeline = Some(device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("spark gpu cull"),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            }));
        }
        let Some(pipeline) = self.pipeline.as_ref() else { return (0, 0) };

        let batch_count = (args.len() / INDIRECT_ARGS_WORDS) as u32;
        // A very large depth target can outgrow a small device's storage binding. In that case
        // discard only the occlusion hint; the GPU's frustum decision remains valid.
        let limits = device.limits();
        let limit = limits.max_buffer_size.min(limits.max_storage_buffer_binding_size);
        let pyramid = pyramid.filter(|p| p.levels.first().is_none_or(|grid| size_of_val(grid.as_slice()) as u64 <= limit));
        let (params, grid) = frame_params(view_proj, pyramid, record_count as u32, batch_count);
        let records_bytes = (record_count * size_of::<GpuCullRecord>()) as u64;
        if records_bytes > self.records_capacity {
            self.records_mirror.clear();
        }
        ensure(device, &mut self.records, &mut self.records_capacity, records_bytes, "spark gpu cull records", wgpu::BufferUsages::STORAGE);
        let counts_bytes = (batch_count as u64 + RESULT_COUNTERS) * size_of::<u32>() as u64;
        ensure(
            device,
            &mut self.counts,
            &mut self.counts_capacity,
            counts_bytes,
            "spark gpu cull counts",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let args_bytes = size_of_val(args) as u64;
        if args_bytes > self.seed_capacity {
            self.seed_mirror.clear();
        }
        ensure(device, &mut self.arg_seed, &mut self.seed_capacity, args_bytes, "spark gpu cull template", wgpu::BufferUsages::COPY_SRC);
        ensure(
            device,
            &mut self.args,
            &mut self.args_capacity,
            args_bytes,
            "spark gpu cull args",
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
        );
        let grid_bytes = size_of_val(grid.as_slice()) as u64;
        ensure(device, &mut self.grid, &mut self.grid_capacity, grid_bytes, "spark gpu cull grid", wgpu::BufferUsages::STORAGE);

        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let mut writes = crate::residency::InstanceWrites::new(&mut self.records_mirror, records_bytes as usize);
        for (i, record) in records.enumerate() {
            writes.stage(i, bytemuck::bytes_of(&record));
        }
        let uploaded = writes.upload(|at, bytes| queue.write_buffer(&self.records, at as u64, bytes));
        let mut seeds = crate::residency::InstanceWrites::new(&mut self.seed_mirror, args_bytes as usize);
        for (i, record) in args.as_chunks::<INDIRECT_ARGS_WORDS>().0.iter().enumerate() {
            seeds.stage(i, bytemuck::cast_slice(record));
        }
        let seeded = seeds.upload(|at, bytes| queue.write_buffer(&self.arg_seed, at as u64, bytes));
        encoder.copy_buffer_to_buffer(&self.arg_seed, 0, &self.args, 0, args_bytes);
        encoder.clear_buffer(&self.counts, 0, Some(counts_bytes));
        queue.write_buffer(&self.grid, 0, bytemuck::cast_slice(&grid));

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark gpu cull"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.records.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.counts.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: visible.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.args.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: objects.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: self.grid.as_entire_binding() },
            ],
        });
        {
            let mut pass =
                encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark gpu cull"), timestamp_writes: None });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let groups = (record_count as u32).div_ceil(WORKGROUP);
            let columns = groups.min(self.max_groups);
            pass.dispatch_workgroups(columns, groups.div_ceil(columns), 1);
        }
        self.active = true;
        (uploaded, seeded)
    }

    pub(crate) fn finish(&mut self, encoder: &mut wgpu::CommandEncoder, batch_count: u32) {
        // Copy this frame's counters behind the last batch's atomic. A staging buffer cannot take a copy while a map
        // is in flight, so a slow readback skips one frame's counters instead of stalling the pass.
        if self.active && !self.mapped && !self.pending_copy {
            let offset = batch_count as u64 * size_of::<u32>() as u64;
            encoder.copy_buffer_to_buffer(&self.counts, offset, &self.staging, 0, STATS_BYTES);
            self.pending_copy = true;
        }
    }
}

/// Params and level-0 grid of the frame's cull. With no pyramid the occlusion switch is 0: the shader then runs only
/// the frustum test, exactly as `Renderer::occluded` returns false without a pyramid.
fn frame_params(view_proj: Mat4, pyramid: Option<&Pyramid>, records: u32, batches: u32) -> (GpuCullParams, Vec<f32>) {
    let mut params = GpuCullParams {
        view_proj: view_proj.to_cols_array_2d(),
        camera: [0.0; 4],
        forward: [0.0; 4],
        grid: [1.0, 1.0, 1.0, 1.0],
        flags: [0.0, f32::INFINITY, MARGIN_BASE, MARGIN_FRACTION],
        prev_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
        counters: [records, batches, 0, 0],
    };
    let mut grid = vec![f32::INFINITY];
    if let Some(p) = pyramid {
        params.camera = [p.camera.x, p.camera.y, p.camera.z, p.near];
        params.forward = [p.forward.x, p.forward.y, p.forward.z, p.far];
        params.grid = [p.scale.0, p.scale.1, p.tiles.0 as f32, p.tiles.1 as f32];
        params.flags = [1.0, p.nearest, MARGIN_BASE, MARGIN_FRACTION];
        params.prev_view_proj = p.vp.to_cols_array_2d();
        if let Some(level) = p.levels.first() {
            grid = level.clone();
        }
    }
    (params, grid)
}

/// Grow `buffer` to a power of two that holds `needed` bytes. A frame's records, batches and grid only ever grow
/// before the dispatch, so the same buffer is reused while the scene fits.
fn ensure(device: &wgpu::Device, buffer: &mut wgpu::Buffer, capacity: &mut u64, needed: u64, label: &str, usage: wgpu::BufferUsages) {
    if *capacity >= needed {
        return;
    }
    let limits = device.limits();
    let max = limits.max_buffer_size.min(limits.max_storage_buffer_binding_size);
    let size = needed.next_power_of_two().max(INITIAL_BYTES).min(max);
    debug_assert!(needed <= size);
    *buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    *capacity = size;
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::{Mat4, Vec3};

    /// Each stack straddles a 64-lane workgroup boundary: the rear red half is in one
    /// group and the front green half in the next. GPU scheduling must not pick the color.
    #[test]
    fn blended_batches_keep_depth_order_across_workgroups_and_culled_gaps() {
        use spark_core::{Color, Material, MeshData, World};

        let _guard = crate::test_support::gpu_guard();
        let Some(mut renderer) = crate::test_support::gpu_renderer(64, 64) else { return };
        if !renderer.gpu_culling() {
            return;
        }
        renderer.set_occlusion(false);
        let mut world = World::new();
        world.render.shadows = false;
        world.render.msaa = 1;
        world.render.postfx.dither = false;
        world.scene.camera.position = Vec3::new(0.0, 0.0, 9.0);
        world.scene.camera.look_at(Vec3::ZERO);
        world.scene.camera.ortho = Some(8.0);
        let quad = world.add_mesh(MeshData::quad(0.75, 0.75));
        let red = Material::unlit(Color::rgba(1.0, 0.0, 0.0, 0.65));
        let green = Material::unlit(Color::rgba(0.0, 1.0, 0.0, 0.65));
        for i in 0..4096u32 {
            let stack = i.saturating_sub(32) / 64;
            let (x, y) = ((stack % 8) as f32 - 3.5, 3.5 - (stack / 8) as f32);
            let id = world.spawn(quad, if i % 64 < 32 { green } else { red });
            let x = if i < 32 || i.is_multiple_of(19) { 99.0 } else { x };
            world.scene[id].transform.position = Vec3::new(x, y, i as f32 * 0.001);
        }
        renderer.set_gpu_culling(false);
        let reference = renderer.screenshot(&world).unwrap();
        let visible = renderer.last_stats().instances;
        assert!(visible > 0 && visible < 4096);
        for i in 0..63 {
            let [r, g, _, _] = reference.pixel(4 + (i % 8) * 8, 4 + (i / 8) * 8);
            assert!(g > r, "the front layer must cover the rear in stack {i}");
        }
        renderer.set_gpu_culling(true);
        let gpu = renderer.screenshot(&world).unwrap();
        assert_eq!(renderer.last_stats().draw_calls, 1, "preserve instancing");
        assert_eq!(renderer.last_stats().instances, visible);
        assert!(gpu == reference, "GPU compaction reversed transparent instances");
    }

    /// The params mirror a decoded pyramid field for field, so the shader reads what the CPU reads.
    #[test]
    fn a_param_frame_carries_the_pyramid() {
        let vp = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let pyramid = Pyramid {
            tiles: (30, 17),
            scale: (120.0, 68.0),
            levels: vec![vec![2.0, f32::INFINITY]],
            vp,
            camera: Vec3::new(0.0, 1.0, 2.0),
            forward: Vec3::NEG_Z,
            near: 0.1,
            far: 100.0,
            nearest: 2.0,
        };
        let (params, grid) = frame_params(Mat4::IDENTITY, Some(&pyramid), 9, 3);
        assert_eq!(params.flags, [1.0, 2.0, MARGIN_BASE, MARGIN_FRACTION]);
        assert_eq!(params.grid, [120.0, 68.0, 30.0, 17.0]);
        assert_eq!(params.camera, [0.0, 1.0, 2.0, 0.1]);
        assert_eq!(params.forward, [0.0, 0.0, -1.0, 100.0]);
        assert_eq!(grid, vec![2.0, f32::INFINITY]);
        assert_eq!(params.counters, [9, 3, 0, 0]);
    }

    /// Without a pyramid the occlusion phase is off and the grid is one background tile: the frustum phase still runs.
    #[test]
    fn a_frame_without_a_pyramid_turns_occlusion_off() {
        let (params, grid) = frame_params(Mat4::IDENTITY, None, 4, 1);
        assert_eq!(params.flags[0], 0.0);
        assert_eq!(grid, vec![f32::INFINITY]);
        assert_eq!(params.prev_view_proj, Mat4::IDENTITY.to_cols_array_2d());
    }
}
