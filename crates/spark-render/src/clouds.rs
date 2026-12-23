//! Clouds with volume (`graphics.clouds`).
//!
//! A layer of air between two heights is filled with a density made of three repeating textures ([`noise`]): a map of
//! where the clouds are, their big billows and the small wisps at their edges. After the solid objects of a picture are
//! drawn, a pass at half resolution marches rays through the layer and mixes the result with that of the last frame;
//! a second pass lays it over the scene, behind what stands in front of it. A small map of the light that gets through
//! is drawn first, so surfaces and the haze are darker under a cloud (`cloud_shadow` in `sky.wgsl`).

mod noise;

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use spark_core::glam::{DVec2, DVec3};
use spark_core::render::Clouds as Settings;
use spark_core::{Vec3, World};

use crate::gpu_util::*;
use crate::resources::SceneTarget;

/// Group-0 binding of the map of light that gets through the clouds.
pub(crate) const CLOUD_SHADOW_BINDING: u32 = 25;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const SHADOW_TEXELS: u32 = 512;
/// Side of the square the shadow map covers (m).
const SHADOW_SIZE: f32 = 16_000.0;
/// Light lost per metre in the thickest part of a cloud at density 1.
const EXTINCTION: f32 = 0.035;
/// Scene pixels for each pixel of the clouds; `CLOUD_SCALE` in the shader.
const SCALE: u32 = 2;
/// How often the first picture after a cut is drawn: the later ones lean on those before them.
const FIRST_ROUNDS: u32 = 12;
/// The weather map and the small noise in relation to the big one.
const WEATHER_PERIODS: f64 = 7.0;
const FINE_PERIODS: f64 = 1.0 / 7.0;

/// Matches `struct Clouds` in `clouds_density.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct CloudsUniform {
    camera: [f32; 4],
    layer: [f32; 4],
    look: [f32; 4],
    shape: [f32; 4],
    fine: [f32; 4],
    weather: [f32; 4],
    to_sun: [f32; 4],
    sun_color: [f32; 4],
    shadow: [f32; 4],
    drift: [f32; 4],
}

/// What all cameras share: made when a game first turns the clouds on.
pub(crate) struct Kit {
    layout: wgpu::BindGroupLayout,
    shadow_layout: wgpu::BindGroupLayout,
    march: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    over_layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    /// Laying the clouds over the scene, for each number of samples.
    over: HashMap<u32, wgpu::RenderPipeline>,
    textures: [wgpu::TextureView; 3],
    repeat: wgpu::Sampler,
    clamp: wgpu::Sampler,
    pub(crate) shadow_view: wgpu::TextureView,
    /// How far the wind carried the clouds, and the game time it was counted to.
    wind: (DVec2, f64),
}

/// The clouds of one camera.
#[derive(Default)]
pub(crate) struct CloudView {
    size: (u32, u32),
    uniform: Option<wgpu::Buffer>,
    shadow_group: Option<wgpu::BindGroup>,
    pictures: Vec<wgpu::TextureView>,
    /// `march[i]` draws picture `i` and reads the other one; `over[i]` reads picture `i`.
    march: Vec<wgpu::BindGroup>,
    over: Vec<wgpu::BindGroup>,
    /// Pictures drawn so far. Not the frames of the game: a paused game still gets a smooth picture.
    drawn: u32,
    /// The picture drawn last.
    latest: usize,
    /// It shows the frame before this one.
    filled: bool,
    /// Where the wind had the clouds in it.
    wind: DVec2,
    /// Which scene depth the groups read.
    depth: Option<wgpu::TextureView>,
    /// The clouds are drawn in this frame, not just their shadow.
    pub(crate) seen: bool,
}

/// What a frame needs to know to draw the clouds.
pub(crate) struct Sky {
    pub(crate) camera: Vec3,
    pub(crate) to_sun: Vec3,
    /// Linear, with the intensity.
    pub(crate) sun: [f32; 3],
    /// A camera that sees the sky, above water and in perspective.
    pub(crate) visible: bool,
}

/// The part of the frame block the surfaces read.
#[derive(Clone, Copy, Default)]
pub(crate) struct ShadowParams {
    pub(crate) map: [f32; 4],
    pub(crate) layer: [f32; 4],
}

/// Stands in for the shadow map while there are no clouds.
pub(crate) fn white(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    use wgpu::util::DeviceExt;
    let desc = wgpu::TextureDescriptor {
        label: Some("spark no clouds"),
        size: extent((1, 1)),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SHADOW_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    device.create_texture_with_data(queue, &desc, wgpu::util::TextureDataOrder::LayerMajor, &[255]).create_view(&Default::default())
}

fn texture_3d(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}

impl Kit {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, frame_layout: &wgpu::BindGroupLayout) -> Self {
        let fs = wgpu::ShaderStages::FRAGMENT;
        let first = [
            uniform_entry(0, false, size_of::<CloudsUniform>() as u64, fs),
            texture_3d(1),
            texture_3d(2),
            texture_entry(3, fs),
            sampler_entry(4, fs),
        ];
        let depth = wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: fs,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let all: Vec<_> = first.iter().copied().chain([depth, texture_entry(6, fs), sampler_entry(7, fs)]).collect();
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("spark clouds"), entries })
        };
        // The shadow map is itself part of the frame group, so its pass stays clear of that group.
        let (shadow_layout, layout) = (layout(&first), layout(&all));
        let module = |source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("spark clouds"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let pipeline_layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("spark clouds"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let shadow_module = module(spark_core::shader::cloud_shadow_source());
        let clouds = module(spark_core::shader::clouds_source());
        let over_layout = pipeline_layout(&[Some(frame_layout), Some(&layout)]);
        let pass = Pass { device, samples: 1, blend: None };
        let shadow = pass.pipeline(&pipeline_layout(&[None, Some(&shadow_layout)]), &shadow_module, "cloud_shadow_fs", SHADOW_FORMAT);
        let march = pass.pipeline(&over_layout, &clouds, "cloud_fs", FORMAT);
        let sampler = |mode: wgpu::AddressMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("spark clouds"),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let map = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark cloud shadow"),
            size: extent((SHADOW_TEXELS, SHADOW_TEXELS)),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Self {
            textures: noise::textures(device, queue),
            repeat: sampler(wgpu::AddressMode::Repeat),
            clamp: sampler(wgpu::AddressMode::ClampToEdge),
            shadow_view: map.create_view(&Default::default()),
            over: HashMap::new(),
            wind: (DVec2::ZERO, 0.0),
            module: clouds,
            layout,
            shadow_layout,
            march,
            shadow,
            over_layout,
        }
    }

    fn entries<'a>(&'a self, uniform: &'a wgpu::Buffer) -> Vec<wgpu::BindGroupEntry<'a>> {
        let view = |binding, view| wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) };
        vec![
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            view(1, &self.textures[0]),
            view(2, &self.textures[1]),
            view(3, &self.textures[2]),
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.repeat) },
        ]
    }

    /// The wind moves the clouds on by the game time since the last call.
    pub(crate) fn blow(&mut self, wind: spark_core::Vec2, now: f64) {
        let passed = (now - self.wind.1).clamp(0.0, 60.0);
        self.wind = (self.wind.0 + wind.as_dvec2() * passed, now);
    }

    pub(crate) fn prepare_over(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) {
        if !self.over.contains_key(&samples) {
            let pass = Pass { device, samples, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING) };
            let made = pass.pipeline(&self.over_layout, &self.module, "cloud_over_fs", format);
            self.over.insert(samples, made);
        }
    }
}

struct Pass<'a> {
    device: &'a wgpu::Device,
    samples: u32,
    blend: Option<wgpu::BlendState>,
}

impl Pass<'_> {
    fn pipeline(
        &self,
        layout: &wgpu::PipelineLayout,
        module: &wgpu::ShaderModule,
        entry: &str,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spark clouds"),
            layout: Some(layout),
            vertex: wgpu::VertexState { module, entry_point: Some("cloud_vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState { count: self.samples, ..Default::default() },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: self.blend, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// Draws a triangle over the whole of `view`.
fn fill(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    resolve: Option<&wgpu::TextureView>,
    load: wgpu::LoadOp<wgpu::Color>,
    round: u32,
    draw: impl FnOnce(&mut wgpu::RenderPass),
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("spark clouds"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: resolve,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    draw(&mut pass);
    pass.draw(0..3, round..round + 1);
}

impl CloudView {
    /// A cut, or another level: the last picture shows something else.
    pub(crate) fn forget(&mut self) {
        self.filled = false;
    }

    /// Writes the settings of this frame and returns what the surfaces need for the shadow.
    pub(crate) fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        kit: &Kit,
        world: &World,
        settings: &Settings,
        sky: &Sky,
    ) -> ShadowParams {
        self.seen = sky.visible && settings.coverage > 0.0 && settings.density > 0.0;
        let s = settings;
        let bottom = s.bottom;
        let top = s.top.max(bottom + 50.0);
        // The absolute place: the origin of a big world moves, the clouds do not.
        let at = world.origin.at().as_dvec3() + sky.camera.as_dvec3();
        let (wind, period) = (kit.wind.0, f64::from(s.scale.max(100.0)));
        let still = at - DVec3::new(wind.x, 0.0, wind.y);
        let place = |period: f64| {
            let p = still / period;
            [p.x.rem_euclid(1.0) as f32, p.y.rem_euclid(1.0) as f32, p.z.rem_euclid(1.0) as f32, (1.0 / period) as f32]
        };
        let map = place(period * WEATHER_PERIODS);
        let up = smooth(-0.06, 0.08, sky.to_sun.y);
        // The map stands on whole texels, so the edges of the shadows do not crawl when the camera moves.
        let texel = SHADOW_SIZE / SHADOW_TEXELS as f32;
        let middle = |v: f32| (v / texel).round() * texel;
        let (mx, mz) = (middle(sky.camera.x), middle(sky.camera.z));
        let shade = s.shadows.clamp(0.0, 1.0) * smooth(0.03, 0.15, sky.to_sun.y);
        let steps = s.steps.clamp(8, 256) as f32
            * match world.render.quality() {
                spark_core::quality::Quality::Low => 0.5,
                spark_core::quality::Quality::Medium => 0.75,
                spark_core::quality::Quality::High => 1.0,
                spark_core::quality::Quality::Ultra => 1.5,
            };
        let moved = wind - self.wind;
        self.wind = wind;
        let data = CloudsUniform {
            camera: [sky.camera.x, sky.camera.y, sky.camera.z, at.y as f32],
            layer: [bottom, top, s.coverage.clamp(0.0, 1.0), EXTINCTION * s.density.max(0.0)],
            look: [s.detail.clamp(0.0, 1.0), s.distance.max(1000.0), steps.round(), s.brightness.max(0.0)],
            shape: place(period),
            fine: place(period * FINE_PERIODS),
            weather: [map[0], map[2], map[3], (self.drawn % 1024) as f32],
            to_sun: sky.to_sun.extend(up).to_array(),
            sun_color: [sky.sun[0], sky.sun[1], sky.sun[2], flag(self.filled)],
            shadow: [mx - sky.camera.x, mz - sky.camera.z, SHADOW_SIZE, shade],
            drift: [moved.x as f32, 0.0, moved.y as f32, 0.93],
        };
        let uniform = self.uniform.get_or_insert_with(|| uniform_buffer(device, "spark clouds", size_of::<CloudsUniform>() as u64));
        queue.write_buffer(uniform, 0, bytemuck::bytes_of(&data));
        if self.shadow_group.is_none() {
            self.shadow_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark cloud shadow"),
                layout: &kit.shadow_layout,
                entries: &kit.entries(uniform),
            }));
        }
        let ground = world.origin.at().y;
        ShadowParams { map: [mx, mz, 1.0 / SHADOW_SIZE, shade], layer: [bottom - ground, top - ground, 0.0, 0.0] }
    }

    /// The map of light that gets through, before anything reads it.
    pub(crate) fn draw_shadow(&self, encoder: &mut wgpu::CommandEncoder, kit: &Kit) {
        let Some(group) = &self.shadow_group else { return };
        fill(encoder, &kit.shadow_view, None, wgpu::LoadOp::Clear(wgpu::Color::WHITE), 0, |pass| {
            pass.set_pipeline(&kit.shadow);
            pass.set_bind_group(1, group, &[]);
        });
    }

    fn reserve(&mut self, device: &wgpu::Device, kit: &Kit, target: &SceneTarget) {
        let size = (target.size.0.div_ceil(SCALE), target.size.1.div_ceil(SCALE));
        let Some(uniform) = &self.uniform else { return };
        if self.size == size && self.depth.as_ref() == Some(&target.depth_view) {
            return;
        }
        if self.size != size || self.pictures.is_empty() {
            let make = |_| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("spark clouds"),
                        size: extent(size),
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            self.pictures = (0..2).map(make).collect();
            self.filled = false;
        }
        let group = |picture: &wgpu::TextureView| {
            let mut entries = kit.entries(uniform);
            entries.extend([
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&target.depth_view) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(picture) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(&kit.clamp) },
            ]);
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("spark clouds"), layout: &kit.layout, entries: &entries })
        };
        self.over = self.pictures.iter().map(group).collect();
        self.march = self.pictures.iter().rev().map(group).collect();
        self.size = size;
        self.depth = Some(target.depth_view.clone());
    }

    /// Draws the clouds over the solid scene. Its single-sample depth has to be ready.
    pub(crate) fn draw(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        kit: &Kit,
        frame: &wgpu::BindGroup,
        target: &SceneTarget,
    ) {
        self.reserve(device, kit, target);
        for round in 0..if self.filled { 1 } else { FIRST_ROUNDS } {
            let next = 1 - self.latest;
            let Some(march) = self.march.get(next) else { return };
            fill(encoder, &self.pictures[next], None, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), round, |pass| {
                pass.set_pipeline(&kit.march);
                pass.set_bind_group(0, frame, &[]);
                pass.set_bind_group(1, march, &[]);
            });
            self.latest = next;
            self.drawn = self.drawn.wrapping_add(1);
        }
        let (Some(over), Some(pipeline)) = (self.over.get(self.latest), kit.over.get(&target.samples)) else { return };
        let (view, resolve) = match &target.msaa {
            Some((_, color, _, _)) => (color, Some(&target.color_view)),
            None => (&target.color_view, None),
        };
        fill(encoder, view, resolve, wgpu::LoadOp::Load, 0, |pass| {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, frame, &[]);
            pass.set_bind_group(1, over, &[]);
        });
        self.filled = true;
    }
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl crate::renderer::Renderer {
    /// Before the frame block is written: the clouds of the picture being drawn, or nothing when they are off.
    pub(crate) fn prepare_clouds(&mut self, world: &World, sky: &Sky, geometry: bool) -> ShadowParams {
        let Some(settings) = world.render.clouds.as_ref().filter(|_| !geometry) else {
            self.cloud_view = CloudView::default();
            return ShadowParams::default();
        };
        if self.clouds.is_none() {
            self.clouds = Some(Kit::new(&self.device, &self.queue, &self.frame_layout));
            self.frame_group_epoch += 1;
        }
        let Some(kit) = &mut self.clouds else { return ShadowParams::default() };
        kit.blow(settings.wind, world.time.elapsed);
        self.cloud_view.prepare((&self.device, &self.queue), kit, world, settings, sky)
    }

    pub(crate) fn draw_cloud_shadow(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(kit) = &self.clouds {
            self.cloud_view.draw_shadow(encoder, kit);
        }
    }

    pub(crate) fn draw_clouds(&mut self, encoder: &mut wgpu::CommandEncoder, samples: u32) {
        self.resolve_depth_now(encoder, samples);
        if let (Some(kit), Some(target)) = (&mut self.clouds, &self.scene_target) {
            kit.prepare_over(&self.device, self.scene_format, target.samples);
            self.cloud_view.draw(&self.device, encoder, kit, &self.frame_bind_group, target);
        }
    }
}
