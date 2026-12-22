//! Screen-space global illumination (`graphics.ssgi`).
//!
//! Right after a frame's 3D passes are copied into the SSR history (`ssr.rs`), three half-resolution passes run on that
//! history: `fs_gather` shoots a few cosine-weighted bounce rays per pixel and averages the light of what they hit, and
//! two `fs_blur` passes smooth it along X and Y without bleeding across depth edges. The next frame's surfaces read the
//! result at group 0 binding [`GI_BINDING`] where their point was in the history (`frame.prev_view_proj`). A separate
//! pass keeps the noise out of the image: the per-pixel version traced in the surface shader was too noisy for TAA,
//! whose neighbourhood clamp keeps noise instead of averaging it.

use bytemuck::{Pod, Zeroable};
use spark_core::Mat4;

/// Group 0 binding of the blurred GI (rgb = bounce light times a, a = share of bounce rays that hit).
pub(crate) const GI_BINDING: u32 = 15;
/// The GI target: half precision keeps the HDR light of the bounce.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// GI is gathered at 1 / DOWNSCALE of the scene size per axis: diffuse light has no fine detail worth the cost.
const DOWNSCALE: u32 = 2;

/// Matches `struct Params` in shaders/ssgi.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    gi: [f32; 4],
    blur: [f32; 4],
}

struct Targets {
    size: (u32, u32),
    /// The generation of the history the bind groups read.
    history: u64,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    gather: wgpu::BindGroup,
    blur_x: wgpu::BindGroup,
    blur_y: wgpu::BindGroup,
}

pub(crate) struct Ssgi {
    layout: wgpu::BindGroupLayout,
    gather: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// One uniform buffer per pass: gather, blur X, blur Y.
    buffers: [wgpu::Buffer; 3],
    dummy: wgpu::TextureView,
    targets: Option<Targets>,
    /// Whether the GI target holds a result (false until the first gather, and after a cut).
    filled: bool,
    /// Changes whenever the bound GI view changes (part of the frame bind group key).
    pub(crate) generation: u64,
}

fn target(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

impl Ssgi {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let fs = wgpu::ShaderStages::FRAGMENT;
        let texture = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: fs,
            ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark ssgi"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: fs,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(1, float),
                texture(2, wgpu::TextureSampleType::Depth),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: fs,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(4, float),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spark ssgi"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/ssgi.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark ssgi"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spark ssgi"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let buffer = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("spark ssgi params"),
                size: std::mem::size_of::<Params>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("spark ssgi"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            gather: pipeline("fs_gather"),
            blur: pipeline("fs_blur"),
            layout,
            sampler,
            buffers: [buffer(), buffer(), buffer()],
            dummy: target(device, "spark ssgi dummy", (1, 1)),
            targets: None,
            filled: false,
            generation: 0,
        }
    }

    /// The view group 0 binds at [`GI_BINDING`]: the blurred GI, or a black 1x1 stand-in.
    pub(crate) fn view(&self) -> &wgpu::TextureView {
        match &self.targets {
            Some(t) if self.filled => &t.a,
            _ => &self.dummy,
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.filled && self.targets.is_some()
    }

    /// Forgets the result (a camera cut or a new scene).
    pub(crate) fn forget(&mut self) {
        if self.filled {
            self.filled = false;
            self.generation += 1;
        }
    }

    /// Turned off: drops the targets.
    pub(crate) fn off(&mut self) {
        if self.targets.take().is_some() || self.filled {
            self.filled = false;
            self.generation += 1;
        }
    }

    /// Gathers and blurs GI from the history that was just recorded. `view_proj` and `camera_pos` are the frame's own.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        history: (&wgpu::TextureView, &wgpu::TextureView, u64, (u32, u32)),
        view_proj: Mat4,
        camera_pos: spark_core::Vec3,
        orthographic: bool,
        near_far: (f32, f32),
        distance: f32,
        frame: u64,
    ) {
        let (color, depth, history_generation, scene_size) = history;
        let size = ((scene_size.0 / DOWNSCALE).max(1), (scene_size.1 / DOWNSCALE).max(1));
        if !self.targets.as_ref().is_some_and(|t| t.size == size && t.history == history_generation) {
            let a = target(device, "spark ssgi a", size);
            let b = target(device, "spark ssgi b", size);
            let group = |buffer: &wgpu::Buffer, input: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("spark ssgi"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(color) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(depth) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(input) },
                    ],
                })
            };
            // gather: -> a (reads b, unused); blur X: a -> b; blur Y: b -> a.
            let gather = group(&self.buffers[0], &b);
            let blur_x = group(&self.buffers[1], &a);
            let blur_y = group(&self.buffers[2], &b);
            self.targets = Some(Targets { size, history: history_generation, a, b, gather, blur_x, blur_y });
            self.filled = false;
            self.generation += 1;
        }
        let Some(t) = &self.targets else { return };
        let texel = [1.0 / size.0 as f32, 1.0 / size.1 as f32];
        let base = Params {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, if orthographic { 1.0 } else { 0.0 }],
            gi: [distance.max(0.1), (frame % 1024) as f32, near_far.0, near_far.1],
            blur: [0.0, 0.0, texel[0], texel[1]],
        };
        let dirs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        for (buffer, dir) in self.buffers.iter().zip(dirs) {
            let p = Params { blur: [dir[0], dir[1], texel[0], texel[1]], ..base };
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&p));
        }
        let passes = [(&self.gather, &t.gather, &t.a), (&self.blur, &t.blur_x, &t.b), (&self.blur, &t.blur_y, &t.a)];
        for (pipeline, group, out) in passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spark ssgi"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        if !self.filled {
            self.filled = true;
            self.generation += 1;
        }
    }
}
