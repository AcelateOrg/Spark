//! Pipelines and buffers of virtual geometry. Everything here is made when the first mesh with clusters is drawn.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use bytemuck::{Pod, Zeroable};

use crate::gpu_util::{bind_group_layout, uniform_entry};

/// Matches `Params` in virtual_cull.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(super) struct Params {
    pub(super) now: [[f32; 4]; 4],
    pub(super) before: [[f32; 4]; 4],
    pub(super) eye: [f32; 4],
    pub(super) pyramid: [f32; 4],
    pub(super) counts: [u32; 4],
    pub(super) room: [u32; 4],
    pub(super) step: [u32; 4],
}

/// Matches `View` in virtual_cull.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct ViewRecord {
    pub(super) planes: [[f32; 4]; 6],
    pub(super) eye: [f32; 4],
    pub(super) scale: [f32; 4],
}

/// Bytes of one placed copy (`Copy` in the shader).
const COPY_BYTES: u64 = 64;
/// Words in front of the batches in the state buffer.
const HEAD_WORDS: u64 = 16;
/// Room for one [`Params`] with every device's offset alignment.
const STEP_BYTES: u64 = 256;
/// Both times around, both queues.
const STEPS: u64 = 4;
/// Storage buffers the busiest stage reads or writes.
const STORAGE_BUFFERS: u32 = 12;

/// What the counters of a frame said, in the order of the shader.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Counters {
    /// The most nodes and clusters that wanted into a list.
    pub(super) nodes: u32,
    pub(super) clusters: u32,
    pub(super) visible: u32,
    pub(super) triangles: u32,
    pub(super) camera: [u32; 2],
    pub(super) shadows: [u32; 2],
    pub(super) late: u32,
    pub(super) copies: u32,
}

impl Counters {
    fn read(words: &[u32]) -> Self {
        let w = |i: usize| words.get(i).copied().unwrap_or(0);
        Self {
            nodes: w(2).max(w(14)),
            clusters: w(3).max(w(4)),
            visible: w(5),
            triangles: w(7),
            camera: [w(8), w(9)],
            shadows: [w(10), w(11)],
            late: w(12),
            copies: w(13),
        }
    }
}

/// Entries the lists can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Room {
    pub(super) nodes: u32,
    pub(super) clusters: u32,
    pub(super) visible: u32,
    pub(super) triangles: u32,
}

const PENDING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

struct Readback {
    buffer: wgpu::Buffer,
    pages: usize,
    /// Which numbering of the pages it counts in.
    epoch: u64,
    main: bool,
    state: Arc<AtomicU8>,
    asked: bool,
}

/// One readback that has come in.
pub(super) struct Answer {
    pub(super) counters: Counters,
    /// The error without each page, as bits.
    pub(super) wanted: Vec<u32>,
    pub(super) epoch: u64,
    /// From the main camera.
    pub(super) main: bool,
}

pub(super) struct Buffers {
    params: wgpu::Buffer,
    pub(super) items: wgpu::Buffer,
    pub(super) views: wgpu::Buffer,
    copies: wgpu::Buffer,
    pub(super) state: wgpu::Buffer,
    work: wgpu::Buffer,
    pub(super) visible: wgpu::Buffer,
    pub(super) indices: wgpu::Buffer,
    pub(super) args: wgpu::Buffer,
}

/// What a step binds, by the numbers of the shader.
const PLACE: &[u32] = &[0, 1, 2, 3, 5, 6, 7, 10, 11];
const CULL: &[u32] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 11];
const PREPARE: &[u32] = &[0, 6, 12];
const LIST: &[u32] = &[0, 1, 4, 6, 8, 9];

struct Step {
    layout: wgpu::BindGroupLayout,
    bindings: &'static [u32],
}

struct Compute {
    place: wgpu::ComputePipeline,
    walk: wgpu::ComputePipeline,
    again: wgpu::ComputePipeline,
    cull: wgpu::ComputePipeline,
    list: wgpu::ComputePipeline,
    before_walk: wgpu::ComputePipeline,
    before_again: wgpu::ComputePipeline,
    before_cull: wgpu::ComputePipeline,
    before_indices: wgpu::ComputePipeline,
    steps: [Step; 4],
}

struct PyramidPipelines {
    first: (wgpu::BindGroupLayout, wgpu::ComputePipeline),
    samples: (wgpu::BindGroupLayout, wgpu::ComputePipeline),
    next: (wgpu::BindGroupLayout, wgpu::ComputePipeline),
}

pub(super) struct Gpu {
    compute: Compute,
    pyramid: PyramidPipelines,
    /// Stands in where a view has no pyramid yet.
    blank: wgpu::TextureView,
    objects: wgpu::BindGroupLayout,
    pub(super) buffers: Buffers,
    pub(super) room: Room,
    most: Room,
    max_bytes: u64,
    readbacks: Vec<Readback>,
    spare: Vec<wgpu::Buffer>,
}

/// Whether the device can do it at all. Everything else, the browser too, draws the stand-in meshes.
pub(crate) fn supported(limits: &wgpu::Limits) -> bool {
    !cfg!(target_arch = "wasm32")
        && limits.max_storage_buffers_per_shader_stage >= STORAGE_BUFFERS
        && limits.max_compute_invocations_per_workgroup >= 64
        && limits.max_compute_workgroup_size_x >= 64
        && limits.max_compute_workgroups_per_dimension >= 65535
        && limits.max_storage_textures_per_shader_stage >= 1
}

fn storage_entry(binding: u32, read_only: bool, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn sampled(binding: u32, sample_type: wgpu::TextureSampleType, multisampled: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled },
        count: None,
    }
}

const PLAIN: wgpu::TextureSampleType = wgpu::TextureSampleType::Float { filterable: false };

fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::ComputePipeline {
    let label = Some("spark virtual geometry");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label, bind_group_layouts: layouts, immediate_size: 0 });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label,
        layout: Some(&layout),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

impl Compute {
    fn new(device: &wgpu::Device, objects: &wgpu::BindGroupLayout) -> Self {
        let source = format!("{}{}", spark_core::shader::OBJECT, include_str!("../shaders/virtual_cull.wgsl"));
        let module = crate::gpu_util::wgsl(device, "spark virtual geometry", source);
        let step = |bindings: &'static [u32]| {
            let compute = wgpu::ShaderStages::COMPUTE;
            let entries: Vec<_> = bindings
                .iter()
                .map(|&b| match b {
                    0 => uniform_entry(0, true, size_of::<Params>() as u64, compute),
                    1..=4 => storage_entry(b, true, compute),
                    11 => sampled(b, PLAIN, false),
                    _ => storage_entry(b, false, compute),
                })
                .collect();
            Step { layout: bind_group_layout(device, "spark virtual geometry", &entries), bindings }
        };
        let steps = [step(PLACE), step(CULL), step(PREPARE), step(LIST)];
        let [place, cull, prepare, list] = &steps;
        let make = |entry, step: &Step| pipeline(device, &module, entry, &[Some(&step.layout)]);
        Self {
            place: pipeline(device, &module, "place", &[Some(&place.layout), Some(objects)]),
            walk: make("walk", place),
            again: make("again", place),
            cull: make("cull", cull),
            list: make("list", list),
            before_walk: make("before_walk", prepare),
            before_again: make("before_again", prepare),
            before_cull: make("before_cull", prepare),
            before_indices: make("before_indices", prepare),
            steps,
        }
    }
}

impl PyramidPipelines {
    fn new(device: &wgpu::Device) -> Self {
        let module = crate::gpu_util::wgsl(device, "spark depth pyramid", include_str!("../shaders/virtual_pyramid.wgsl"));
        let out = wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::R32Float,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let make = |entry: &str, input| {
            let layout = bind_group_layout(device, "spark depth pyramid", &[input, out]);
            let pipeline = pipeline(device, &module, entry, &[Some(&layout)]);
            (layout, pipeline)
        };
        Self {
            first: make("first", sampled(0, wgpu::TextureSampleType::Depth, false)),
            samples: make("first_samples", sampled(1, wgpu::TextureSampleType::Depth, true)),
            next: make("next", sampled(2, PLAIN, false)),
        }
    }
}

fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: size.max(256), usage, mapped_at_creation: false })
}

const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_DST);

/// Makes a buffer large enough. What was in it is lost.
fn reserve(device: &wgpu::Device, held: &mut wgpu::Buffer, label: &str, size: u64) {
    if held.size() < size {
        *held = buffer(device, label, size.next_power_of_two(), held.usage());
    }
}

/// The buffers of the residency a step reads.
pub(super) struct Tables<'a> {
    pub(super) tables: &'a wgpu::Buffer,
    pub(super) pages: &'a wgpu::Buffer,
    pub(super) wanted: &'a wgpu::Buffer,
}

/// What a frame needs of the lists.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) copies: u32,
    pub(super) items: u32,
    pub(super) batches: u32,
    /// Indices per triangle.
    pub(super) words: u32,
    /// Levels of nodes below the root.
    pub(super) depth: u32,
}

impl Gpu {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let limits = device.limits();
        let max_bytes = limits.max_buffer_size.min(limits.max_storage_buffer_binding_size);
        let compute = wgpu::ShaderStages::COMPUTE;
        let read = |b| storage_entry(b, true, compute);
        let objects = bind_group_layout(device, "spark virtual objects", &[read(0), read(1), read(2)]);
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("spark no depth pyramid"),
                size: crate::gpu_util::extent((1, 1)),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let small = |label| buffer(device, label, 256, STORAGE);
        let buffers = Buffers {
            params: buffer(device, "spark virtual params", STEP_BYTES * STEPS, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST),
            items: small("spark virtual items"),
            views: small("spark virtual views"),
            copies: small("spark virtual copies"),
            state: buffer(device, "spark virtual state", 256, STORAGE | wgpu::BufferUsages::COPY_SRC),
            work: small("spark virtual work"),
            visible: small("spark virtual clusters"),
            indices: buffer(device, "spark virtual indices", 256, STORAGE | wgpu::BufferUsages::INDEX),
            args: buffer(device, "spark virtual args", 256, STORAGE | wgpu::BufferUsages::INDIRECT),
        };
        Self {
            compute: Compute::new(device, &objects),
            pyramid: PyramidPipelines::new(device),
            blank,
            objects,
            buffers,
            room: Room { nodes: 0, clusters: 0, visible: 0, triangles: 0 },
            most: Room {
                // One dispatch covers 65535 groups of 64.
                nodes: ((max_bytes / 8 / 8).min(4 << 20)) as u32,
                clusters: ((max_bytes / 8 / 8).min(4 << 20)) as u32,
                visible: ((max_bytes / 16).min(2 << 20)) as u32,
                // 192 MB of indices; the errors grow before a frame needs more.
                triangles: ((max_bytes / 24).min(16 << 20)) as u32,
            },
            max_bytes,
            readbacks: Vec::new(),
            spare: Vec::new(),
        }
    }

    pub(super) fn bytes(&self) -> u64 {
        let b = &self.buffers;
        [&b.items, &b.views, &b.copies, &b.state, &b.work, &b.visible, &b.indices, &b.args].iter().map(|b| b.size()).sum()
    }

    /// Makes the lists hold at least `wanted`, with room to grow. True when all of it fits this GPU.
    pub(super) fn grow(&mut self, device: &wgpu::Device, wanted: Room) -> bool {
        let next = |held: u32, wanted: u32, most: u32, least: u32| {
            if wanted <= held { held } else { (wanted + wanted / 4).max(least).checked_next_power_of_two().unwrap_or(most).min(most) }
        };
        let (now, most) = (self.room, self.most);
        let room = Room {
            nodes: next(now.nodes, wanted.nodes, most.nodes, 4096),
            clusters: next(now.clusters, wanted.clusters, most.clusters, 4096),
            visible: next(now.visible, wanted.visible, most.visible, 4096),
            triangles: next(now.triangles, wanted.triangles, most.triangles, 1 << 18),
        };
        if room != now {
            let b = &mut self.buffers;
            if (room.nodes, room.clusters) != (now.nodes, now.clusters) {
                let entries = u64::from(room.nodes) * 3 + u64::from(room.clusters) * 2;
                b.work = buffer(device, "spark virtual work", entries * 8, STORAGE);
            }
            if room.visible != now.visible {
                b.visible = buffer(device, "spark virtual clusters", u64::from(room.visible) * 16, STORAGE);
            }
            self.room = room;
        }
        wanted.nodes <= most.nodes
            && wanted.clusters <= most.clusters
            && wanted.visible <= most.visible
            && wanted.triangles <= most.triangles
    }

    /// Whether a frame is so far below the most that it can be finer again.
    pub(super) fn relaxed(&self, need: &Room) -> bool {
        let far = |need: u32, most: u32| need < most / 2;
        let m = &self.most;
        far(need.nodes, m.nodes) && far(need.clusters, m.clusters) && far(need.visible, m.visible) && far(need.triangles, m.triangles)
    }

    /// Uploads what is drawn this frame.
    pub(super) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, items: &[[u32; 4]], views: &[ViewRecord]) {
        let b = &mut self.buffers;
        reserve(device, &mut b.items, "spark virtual items", size_of_val(items) as u64);
        reserve(device, &mut b.views, "spark virtual views", size_of_val(views) as u64);
        queue.write_buffer(&b.items, 0, bytemuck::cast_slice(items));
        queue.write_buffer(&b.views, 0, bytemuck::cast_slice(views));
    }

    /// Copies one frame can place.
    pub(super) fn most_copies(&self) -> u32 {
        (self.max_bytes / COPY_BYTES).min(64 * 65535) as u32
    }

    /// Uploads the parameters and makes room for a frame.
    pub(super) fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, shape: &Shape, mut params: Params) {
        let copies = u64::from(shape.copies) * COPY_BYTES;
        let batches = u64::from(shape.batches);
        let b = &mut self.buffers;
        reserve(device, &mut b.copies, "spark virtual copies", copies);
        reserve(device, &mut b.state, "spark virtual state", (HEAD_WORDS + batches * 4) * 4);
        reserve(device, &mut b.args, "spark virtual args", (4 + batches * 2 * 5) * 4);
        reserve(device, &mut b.indices, "spark virtual indices", u64::from(self.room.triangles) * u64::from(shape.words) * 4);
        let r = self.room;
        params.counts = [shape.copies, shape.items, shape.batches, shape.words];
        params.room = [r.nodes, r.clusters, r.visible, r.triangles];
        for step in 0..STEPS as u32 {
            params.step = [step / 2, step % 2, 0, 0];
            queue.write_buffer(&self.buffers.params, u64::from(step) * STEP_BYTES, bytemuck::bytes_of(&params));
        }
    }

    /// Chooses what to draw: everything the last depth does not hide, or, `late`, what it hid and the new depth does not.
    pub(super) fn select(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        shape: &Shape,
        tables: &Tables,
        pyramid: Option<&wgpu::TextureView>,
        objects: Option<[&wgpu::Buffer; 3]>,
    ) {
        let late = objects.is_none();
        let b = &self.buffers;
        let c = &self.compute;
        let group = |step: &Step| {
            let entries: Vec<_> = step
                .bindings
                .iter()
                .map(|&binding| {
                    let resource = match binding {
                        0 => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &b.params,
                            offset: 0,
                            size: std::num::NonZeroU64::new(size_of::<Params>() as u64),
                        }),
                        1 => b.items.as_entire_binding(),
                        2 => b.views.as_entire_binding(),
                        3 => tables.tables.as_entire_binding(),
                        4 => tables.pages.as_entire_binding(),
                        5 => b.copies.as_entire_binding(),
                        6 => b.state.as_entire_binding(),
                        7 => b.work.as_entire_binding(),
                        8 => b.visible.as_entire_binding(),
                        9 => b.indices.as_entire_binding(),
                        10 => tables.wanted.as_entire_binding(),
                        11 => wgpu::BindingResource::TextureView(pyramid.unwrap_or(&self.blank)),
                        _ => b.args.as_entire_binding(),
                    };
                    wgpu::BindGroupEntry { binding, resource }
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark virtual geometry"),
                layout: &step.layout,
                entries: &entries,
            })
        };
        let [walk, cull, prepare, list] = c.steps.each_ref().map(group);
        if !late {
            encoder.clear_buffer(&b.state, 0, Some((HEAD_WORDS + u64::from(shape.batches) * 4) * 4));
        }
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark virtual geometry"), timestamp_writes: None });
        let offset = |queue: u32| [((u32::from(late) * 2 + queue) as u64 * STEP_BYTES) as u32];
        let step = |pass: &mut wgpu::ComputePass<'_>, [before, main]: [&wgpu::ComputePipeline; 2], group: &wgpu::BindGroup, queue: u32| {
            pass.set_pipeline(before);
            pass.set_bind_group(0, &prepare, &offset(queue));
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(main);
            pass.set_bind_group(0, group, &offset(queue));
            pass.dispatch_workgroups_indirect(&b.args, 0);
        };
        if let Some([objects, slots, instances]) = objects {
            let objects = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark virtual objects"),
                layout: &self.objects,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: objects.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: slots.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: instances.as_entire_binding() },
                ],
            });
            pass.set_pipeline(&c.place);
            pass.set_bind_group(0, &walk, &offset(0));
            pass.set_bind_group(1, &objects, &[]);
            pass.dispatch_workgroups(shape.copies.div_ceil(64), 1, 1);
        } else {
            step(&mut pass, [&c.before_again, &c.again], &walk, 0);
        }
        for level in 0..shape.depth {
            step(&mut pass, [&c.before_walk, &c.walk], &walk, level % 2);
        }
        step(&mut pass, [&c.before_cull, &c.cull], &cull, 0);
        step(&mut pass, [&c.before_indices, &c.list], &list, 0);
    }

    // ─── The depth pyramid ───

    pub(super) fn build_pyramid(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        multisampled: bool,
        pyramid: &Pyramid,
    ) {
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("spark depth pyramid"), timestamp_writes: None });
        for (level, out) in pyramid.levels.iter().enumerate() {
            let ((layout, pipeline), binding, input) = match level {
                0 if multisampled => (&self.pyramid.samples, 1, depth),
                0 => (&self.pyramid.first, 0, depth),
                _ => (&self.pyramid.next, 2, &pyramid.levels[level - 1]),
            };
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark depth pyramid"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(input) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(out) },
                ],
            });
            let side = |v: u32| (v >> level).max(1).div_ceil(8);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(side(pyramid.texels.0), side(pyramid.texels.1), 1);
        }
    }

    // ─── What the GPU answers ───

    /// Copies the counters and the wanted pages for [`Gpu::answers`]. A slow GPU skips a frame.
    pub(super) fn ask(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        (wanted, pages): (&wgpu::Buffer, usize),
        epoch: u64,
        main: bool,
    ) {
        const MOST: usize = 8;
        if self.readbacks.len() >= MOST {
            return;
        }
        let head = HEAD_WORDS * 4;
        let size = head + pages as u64 * 4;
        let at = self.spare.iter().position(|b| b.size() >= size);
        let buffer = match at {
            Some(at) => self.spare.swap_remove(at),
            None => buffer(
                device,
                "spark virtual readback",
                size.next_power_of_two(),
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            ),
        };
        encoder.copy_buffer_to_buffer(&self.buffers.state, 0, &buffer, 0, head);
        if pages > 0 {
            encoder.copy_buffer_to_buffer(wanted, 0, &buffer, head, pages as u64 * 4);
            encoder.clear_buffer(wanted, 0, None);
        }
        self.readbacks.push(Readback { buffer, pages, epoch, main, state: Arc::new(AtomicU8::new(PENDING)), asked: false });
    }

    /// What has come back since. Call before the next frame is recorded; with `wait` everything that was submitted is waited for.
    pub(super) fn answers(&mut self, device: &wgpu::Device, wait: bool) -> Vec<Answer> {
        for r in self.readbacks.iter_mut().filter(|r| !r.asked) {
            r.asked = true;
            let state = Arc::clone(&r.state);
            r.buffer.slice(..HEAD_WORDS * 4 + r.pages as u64 * 4).map_async(wgpu::MapMode::Read, move |result| {
                state.store(if result.is_ok() { READY } else { FAILED }, Ordering::Release);
            });
        }
        if self.readbacks.is_empty() {
            return Vec::new();
        }
        let poll = if wait { wgpu::PollType::wait_indefinitely() } else { wgpu::PollType::Poll };
        if let Err(e) = device.poll(poll) {
            log::debug!("virtual geometry: {e}");
        }
        let mut out = Vec::new();
        for r in std::mem::take(&mut self.readbacks) {
            match r.state.load(Ordering::Acquire) {
                PENDING => self.readbacks.push(r),
                READY => {
                    if let Ok(data) = r.buffer.slice(..HEAD_WORDS * 4 + r.pages as u64 * 4).get_mapped_range() {
                        let words: Vec<u32> = data.as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)).collect();
                        let (head, wanted) = words.split_at(HEAD_WORDS as usize);
                        out.push(Answer { counters: Counters::read(head), wanted: wanted.to_vec(), epoch: r.epoch, main: r.main });
                    }
                    r.buffer.unmap();
                    self.spare.push(r.buffer);
                }
                _ => {}
            }
        }
        out
    }
}

/// Byte offset of the arguments of a batch.
pub(super) fn args_at(late: bool, batches: u32, batch: u32) -> u64 {
    (4 + (u64::from(late) * u64::from(batches) + u64::from(batch)) * 5) * 4
}

/// The farthest depth under every part of a picture, one for each camera.
pub(crate) struct Pyramid {
    pub(super) size: (u32, u32),
    /// Level 0: half the picture, up to a power of two.
    pub(super) texels: (u32, u32),
    pub(super) whole: wgpu::TextureView,
    pub(super) levels: Vec<wgpu::TextureView>,
    /// The matrix its depth was drawn with, once there is one.
    pub(super) matrix: Option<spark_core::Mat4>,
}

impl Pyramid {
    pub(super) fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let side = |v: u32| v.div_ceil(2).max(1).next_power_of_two();
        let texels = (side(size.0), side(size.1));
        let count = texels.0.max(texels.1).ilog2() + 1;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark depth pyramid"),
            size: crate::gpu_util::extent(texels),
            mip_level_count: count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let level = |base_mip_level| {
            texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level, mip_level_count: Some(1), ..Default::default() })
        };
        Self { size, texels, whole: texture.create_view(&Default::default()), levels: (0..count).map(level).collect(), matrix: None }
    }
}
