//! Runs the compute shaders of a game (`spark_core::compute`): before the pictures of a frame, in the order asked for.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use spark_core::compute::{BufferId, Command, DRAWN_SLOTS, ELEMENT, Reply, Run, SLOTS};
use spark_core::{ShaderKind, TextureId, World};
use wgpu::util::DeviceExt;

use crate::consts::HDR_FORMAT;
use crate::gpu_util::*;
use crate::renderer::Renderer;

pub(crate) struct Compute {
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    buffers: HashMap<BufferId, wgpu::Buffer>,
    /// By shader: the version it was made of and the pipeline, `None` when the GPU refused it.
    pipelines: HashMap<u32, (u64, Option<wgpu::ComputePipeline>)>,
    /// What a slot without a buffer sees; one each, as two writable ones must not overlap.
    empty: [wgpu::Buffer; SLOTS],
    nowhere: wgpu::TextureView,
    reads: Vec<Pending>,
}

/// A copy on its way back to the game.
struct Pending {
    buffer: wgpu::Buffer,
    /// Mapped, or failed when the flag is set and the range is not there.
    ready: Arc<AtomicBool>,
    reply: Reply,
}

/// A picture a compute shader writes.
pub(crate) fn storage_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("spark compute texture"),
        size: extent((width, height)),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    })
}

fn storage(device: &wgpu::Device, elements: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark compute buffer"),
        size: (elements * ELEMENT) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

/// Layout entry of a storage buffer of the game.
pub(crate) fn data_entry(binding: u32, read_only: bool, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: std::num::NonZeroU64::new(ELEMENT as u64),
        },
        count: None,
    }
}

impl Compute {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let cs = wgpu::ShaderStages::COMPUTE;
        let mut entries = vec![
            uniform_entry(0, false, 0, cs),
            texture_entry(1, cs),
            texture_entry(2, cs),
            sampler_entry(3, cs),
            sampler_entry(4, cs),
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: cs,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: HDR_FORMAT,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            },
            uniform_entry(10, false, 32, cs),
        ];
        entries.extend((0..SLOTS as u32).map(|i| data_entry(5 + i, false, cs)));
        let layout = bind_group_layout(device, "spark compute", &entries);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark compute"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        Self {
            layout,
            pipeline_layout,
            buffers: HashMap::new(),
            pipelines: HashMap::new(),
            empty: std::array::from_fn(|_| storage(device, 1)),
            nowhere: storage_texture(device, 1, 1).create_view(&Default::default()),
            reads: Vec::new(),
        }
    }

    /// The buffers a surface or post shader reads.
    pub(crate) fn drawn(&self, ids: [Option<BufferId>; SLOTS]) -> [&wgpu::Buffer; DRAWN_SLOTS] {
        std::array::from_fn(|i| ids[i].and_then(|id| self.buffers.get(&id)).unwrap_or(&self.empty[i]))
    }
}

impl Renderer {
    /// Makes the buffers of the world and drops those it freed. Call before `sync_shaders`.
    pub(crate) fn sync_buffers(&mut self, world: &World) {
        let compute = &mut self.compute;
        compute.buffers.retain(|id, _| world.compute.len(*id).is_some());
        for (id, elements) in world.compute.buffers() {
            compute.buffers.entry(id).or_insert_with(|| storage(&self.device, elements));
        }
    }

    /// Does what the game asked for since the last picture.
    pub(crate) fn run_compute(&mut self, world: &World) {
        self.answer_reads();
        let commands = world.compute.take();
        if commands.is_empty() {
            return;
        }
        self.streaming = world.render.texture_budget > 0;
        self.sync_assets(&world.assets, world.time.frame);
        self.sync_buffers(world);
        self.sync_shaders(&world.assets);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark compute") });
        let mut asked = Vec::new();
        for command in commands {
            match command {
                Command::Write { buffer, offset, bytes } => {
                    let Some(target) = self.compute.buffers.get(&buffer) else { continue };
                    // Through the encoder, so that it stays in order with the runs around it.
                    let from = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("spark compute write"),
                        contents: &bytes,
                        usage: wgpu::BufferUsages::COPY_SRC,
                    });
                    encoder.copy_buffer_to_buffer(&from, 0, target, offset, bytes.len() as u64);
                }
                Command::Read { buffer, offset, len, reply } => {
                    let Some(source) = self.compute.buffers.get(&buffer) else { continue };
                    let to = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("spark compute read"),
                        size: len,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    encoder.copy_buffer_to_buffer(source, offset, &to, 0, len);
                    asked.push(Pending { buffer: to, ready: Arc::default(), reply });
                }
                Command::Run(run) => self.dispatch(&mut encoder, world, &run),
            }
        }
        self.queue.submit([encoder.finish()]);
        for read in asked {
            let ready = read.ready.clone();
            read.buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| ready.store(true, Ordering::Release));
            self.compute.reads.push(read);
        }
    }

    fn answer_reads(&mut self) {
        if self.compute.reads.is_empty() {
            return;
        }
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.compute.reads.retain(|read| {
            if !read.ready.load(Ordering::Acquire) {
                return true;
            }
            match read.buffer.slice(..).get_mapped_range() {
                Ok(bytes) => *read.reply.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bytes.to_vec()),
                Err(e) => log::error!("reading a compute buffer failed: {e:?}"),
            }
            false
        });
    }

    fn dispatch(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World, run: &Run) {
        let index = run.shader.0 as usize;
        let Some(shader) = self.shaders.get(index).filter(|s| s.kind == ShaderKind::Compute) else { return };
        let made = self.compute.pipelines.get(&run.shader.0).is_some_and(|p| p.0 == shader.version);
        if !made {
            let scope = validation_scope(&self.device);
            let pipeline = shader.module.as_ref().map(|module| {
                self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(&shader.name),
                    layout: Some(&self.compute.pipeline_layout),
                    module,
                    entry_point: Some("compute"),
                    compilation_options: Default::default(),
                    cache: None,
                })
            });
            let error = scope_error(scope);
            if let Some(e) = &error {
                log::error!("shader {}: the GPU rejected it: {e}", shader.name);
            }
            self.compute.pipelines.insert(run.shader.0, (shader.version, pipeline.filter(|_| error.is_none())));
        }
        let Some((_, Some(pipeline))) = self.compute.pipelines.get(&run.shader.0) else { return };
        let uniform = |label, contents: &[u8]| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let params = uniform("spark compute params", &run.params);
        let mut info = Vec::with_capacity(32);
        for x in [run.size[0], run.size[1], run.size[2], 0, run.time.to_bits(), run.delta.to_bits(), run.frame, 0] {
            info.extend_from_slice(&x.to_le_bytes());
        }
        let info = uniform("spark compute run", &info);
        let view = |t: Option<TextureId>| t.and_then(|t| self.textures.get(t.0 as usize)).map_or(&self.white.view, |g| &g.view);
        let output = run
            .output
            .filter(|&t| world.assets.is_storage_texture(t))
            .and_then(|t| self.textures.get(t.0 as usize))
            .map(|g| g.texture.create_view(&Default::default()));
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view(run.textures[0])) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(view(run.textures[1])) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[1]) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[0]) },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(output.as_ref().unwrap_or(&self.compute.nowhere)),
            },
            wgpu::BindGroupEntry { binding: 10, resource: info.as_entire_binding() },
        ];
        for (i, id) in run.buffers.iter().enumerate() {
            let buffer = id.and_then(|id| self.compute.buffers.get(&id)).unwrap_or(&self.compute.empty[i]);
            entries.push(wgpu::BindGroupEntry { binding: 5 + i as u32, resource: buffer.as_entire_binding() });
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark compute"),
            layout: &self.compute.layout,
            entries: &entries,
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(&shader.name), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(run.groups[0], run.groups[1], run.groups[2]);
    }
}
