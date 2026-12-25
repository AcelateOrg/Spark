//! Ray traced reflections, shadows, ambient occlusion and bounced light (`graphics.rt_*`).
//!
//! wgpu's ray queries are experimental and only on some graphics cards. Without them [`Tracer::new`] is never called and
//! every `rt_*` setting leaves the classic path (`ssr.rs`, `ssgi.rs`, the shadow maps) as it is.
//!
//! A frame with rays: the solid objects are drawn once more, only depth, normal and roughness (`Surface`); changed
//! meshes and all objects in reach go into acceleration structures (`scene.rs`); full-screen passes shoot rays from the
//! surfaces (`shaders/raytrace.wgsl`), by default one for four pixels; `smooth.rs` averages the result over time and
//! over neighbours. The color pass then draws solid surfaces with a variant that reads the result
//! (`shaders/surface_raytrace.wgsl`). Pixels without one, see-through surfaces, probes, mirrors and other cameras are
//! shaded the classic way.

use bytemuck::{Pod, Zeroable};
use spark_core::render::RenderSettings;
use spark_core::{ObjectId, World};

use crate::consts::*;
use crate::renderer::*;
use crate::resources::*;

mod coats;
mod fine;
mod scene;
mod smooth;
mod store;

pub(crate) const INFO_BINDING: u32 = 27;
pub(crate) const IMAGE_BINDING: u32 = 28;
/// Rounds of rays before a still.
const STILL_FRAMES: u32 = 32;
/// Appended to every surface shader on a device that traces.
pub(crate) const SURFACE: &str = include_str!("../shaders/surface_raytrace.wgsl");
/// Pictures the materials in reach may use together, white included. Ten bits of a record name one.
const PICTURES: u32 = 512;
/// Lamps with traced shadows; `spark_traced_lamps` in surface.wgsl.
const LAMPS: usize = 7;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// What the device must have for any of it.
pub(crate) fn features() -> wgpu::Features {
    wgpu::Features::EXPERIMENTAL_RAY_QUERY
        | wgpu::Features::TEXTURE_BINDING_ARRAY
        | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
}

pub(crate) fn supported(features: wgpu::Features, limits: &wgpu::Limits) -> bool {
    features.contains(self::features())
        && limits.max_binding_array_elements_per_shader_stage >= PICTURES
        && limits.max_acceleration_structures_per_shader_stage >= 1
        && limits.max_tlas_instance_count > 0
        && limits.max_sampled_textures_per_shader_stage > crate::init::SAMPLED_TEXTURES
        && limits.max_storage_buffers_per_shader_stage >= crate::init::STORAGE_BUFFERS + 3
}

/// The steps of a frame, in order. Each is a pass of the frame graph and has its own time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Surface,
    Scene,
    Shadows,
    Reflections,
    Light,
    Smooth,
}

/// What a frame traces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) reflections: bool,
    pub(crate) shadows: bool,
    /// Ambient occlusion, bounced light or both.
    pub(crate) light: bool,
}

impl Wanted {
    fn of(rs: &RenderSettings) -> Self {
        Self { reflections: rs.rt_reflections > 0.0, shadows: rs.rt_shadows, light: rs.rt_ao > 0.0 || rs.rt_gi > 0.0 }
    }

    pub(crate) fn any(self) -> bool {
        self.reflections || self.shadows || self.light
    }
}

/// Matches `struct Trace` in raytrace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TraceUniform {
    size: [f32; 4],
    reach: [f32; 4],
    amount: [f32; 4],
    view: [f32; 4],
    lamps: [[u32; 4]; 2],
}

/// Matches `SparkTraceInfo` in surface_raytrace.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InfoUniform {
    size: [f32; 4],
    strength: [f32; 4],
    extra: [f32; 4],
    lamps: [[u32; 4]; 2],
}

pub(crate) struct Tracer {
    /// The frame group with what the rays found, for solid surfaces.
    pub(crate) frame_layout: wgpu::BindGroupLayout,
    pub(crate) mesh_layout: wgpu::PipelineLayout,
    pub(crate) frame_group: Option<wgpu::BindGroup>,
    /// What this frame traces; nothing = the classic path.
    pub(crate) wanted: Wanted,
    layout: wgpu::BindGroupLayout,
    pictures_layout: wgpu::BindGroupLayout,
    shadows: wgpu::RenderPipeline,
    reflections: wgpu::RenderPipeline,
    light: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    pub(crate) info: wgpu::Buffer,
    smooth: smooth::Smooth,
    targets: Option<smooth::Targets>,
    /// Made while something is traced.
    scene: Option<scene::Scene>,
    /// Lamps with traced shadows. One keeps its place while it is among the nearest: its past belongs to that place.
    slots: [Option<ObjectId>; LAMPS],
    /// Light index + 1 of each this frame, and which are new here.
    lamps: ([u32; LAMPS], [bool; LAMPS]),
    frames: u64,
    /// World -> clip of this picture and of the one before, jitter included; near and far plane.
    view: spark_core::Mat4,
    before: spark_core::Mat4,
    planes: (f32, f32),
    /// Changes with every view and buffer the frame group binds.
    pub(crate) generation: u64,
}

fn uniform(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn layout_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::FRAGMENT, ty, count: None }
}

fn uniform_type(dynamic: bool) -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: None }
}

fn storage_type() -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: true },
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

fn picture_type(dimension: wgpu::TextureViewDimension, filterable: bool) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable },
        view_dimension: dimension,
        multisampled: false,
    }
}

const DEPTH_TYPE: wgpu::BindingType = wgpu::BindingType::Texture {
    sample_type: wgpu::TextureSampleType::Depth,
    view_dimension: wgpu::TextureViewDimension::D2,
    multisampled: false,
};

/// The entries the frame group of solid surfaces has on top.
pub(crate) fn frame_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [layout_entry(INFO_BINDING, uniform_type(false)), layout_entry(IMAGE_BINDING, picture_type(wgpu::TextureViewDimension::D2Array, false))]
}

/// A full-screen pass that writes `targets`.
fn pipeline(
    device: &wgpu::Device,
    (layout, module): (&wgpu::PipelineLayout, &wgpu::ShaderModule),
    entry: &str,
    targets: &[wgpu::TextureFormat],
) -> wgpu::RenderPipeline {
    let targets: Vec<_> =
        targets.iter().map(|&format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })).collect();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("spark rays"),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Runs a full-screen pass over all of `targets`.
fn fill(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    groups: &[(&wgpu::BindGroup, &[u32])],
    targets: &[&wgpu::TextureView],
) {
    let attachments: Vec<_> = targets
        .iter()
        .map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })
        })
        .collect();
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    for (at, (group, offsets)) in groups.iter().enumerate() {
        pass.set_bind_group(at as u32, *group, offsets);
    }
    pass.draw(0..3, 0..1);
}

impl Tracer {
    /// `plain` = the frame group of the surfaces, `frame_layout` = the same with [`frame_entries`].
    pub(crate) fn new(
        device: &wgpu::Device,
        plain: &wgpu::BindGroupLayout,
        frame_layout: wgpu::BindGroupLayout,
        mesh_layout: wgpu::PipelineLayout,
    ) -> Self {
        let flat = wgpu::TextureViewDimension::D2;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spark rays"),
            entries: &[
                layout_entry(0, uniform_type(false)),
                layout_entry(1, DEPTH_TYPE),
                layout_entry(2, picture_type(flat, false)),
                layout_entry(3, wgpu::BindingType::AccelerationStructure { vertex_return: false }),
                layout_entry(4, storage_type()),
                layout_entry(5, storage_type()),
                layout_entry(6, storage_type()),
                layout_entry(7, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let mut list = layout_entry(0, picture_type(flat, true));
        list.count = std::num::NonZeroU32::new(PICTURES);
        let pictures_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("spark ray pictures"), entries: &[list] });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spark rays"),
            bind_group_layouts: &[Some(plain), Some(&layout), Some(&pictures_layout)],
            immediate_size: 0,
        });
        let source = include_str!("../shaders/raytrace.wgsl").replace("SPARK_PICTURES", &PICTURES.to_string());
        let source = format!("enable wgpu_ray_query;\nenable wgpu_binding_array;\n{}{source}", spark_core::shader::sky_prelude());
        let module = crate::gpu_util::wgsl(device, "spark rays", source);
        let made = |entry, targets: &[_]| pipeline(device, (&pipeline_layout, &module), entry, targets);
        Self {
            shadows: made("fs_shadows", &[FORMAT, FORMAT]),
            reflections: made("fs_reflections", &[FORMAT]),
            light: made("fs_light", &[FORMAT]),
            frame_layout,
            mesh_layout,
            frame_group: None,
            wanted: Wanted::default(),
            layout,
            pictures_layout,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("spark ray pictures"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            }),
            params: uniform(device, "spark rays", size_of::<TraceUniform>()),
            info: uniform(device, "spark traced info", size_of::<InfoUniform>()),
            smooth: smooth::Smooth::new(device),
            targets: None,
            scene: None,
            slots: [None; LAMPS],
            lamps: Default::default(),
            frames: 0,
            view: spark_core::Mat4::IDENTITY,
            before: spark_core::Mat4::IDENTITY,
            planes: (0.1, 1000.0),
            generation: 0,
        }
    }

    /// The picture surfaces read, once there is one.
    pub(crate) fn image(&self) -> Option<&wgpu::TextureView> {
        self.targets.as_ref().map(|t| &t.image)
    }

    /// Decides what this frame traces and makes the images for it, or drops everything.
    fn begin(&mut self, device: &wgpu::Device, rs: &RenderSettings, on: bool, size: (u32, u32)) {
        self.wanted = if on { Wanted::of(rs) } else { Wanted::default() };
        if !self.wanted.any() {
            if self.targets.take().is_some() {
                self.scene = None;
                self.frame_group = None;
                self.slots = [None; LAMPS];
                self.generation += 1;
            }
            return;
        }
        let scale = if rs.rt_half_resolution { 2 } else { 1 };
        if !self.targets.as_ref().is_some_and(|t| t.fits(size, scale, self.wanted)) {
            self.targets = Some(smooth::Targets::new(device, size, scale, self.wanted));
            self.generation += 1;
        }
    }

    /// The past shows another place: a cut or a new level.
    pub(crate) fn forget(&mut self) {
        if let Some(targets) = &mut self.targets {
            targets.forget();
        }
    }

    /// Gives the nearest lamps with shadows a place each. `asked` = lamps and their index in the light list, nearest first.
    fn assign_lamps(&mut self, asked: &[(ObjectId, u32)]) {
        let asked = &asked[..asked.len().min(LAMPS)];
        for slot in &mut self.slots {
            if slot.is_some_and(|id| !asked.iter().any(|a| a.0 == id)) {
                *slot = None;
            }
        }
        let mut new = [false; LAMPS];
        for &(id, _) in asked {
            if !self.slots.contains(&Some(id))
                && let Some(free) = self.slots.iter().position(Option::is_none)
            {
                self.slots[free] = Some(id);
                new[free] = true;
            }
        }
        let index = |slot: Option<ObjectId>| slot.and_then(|id| asked.iter().find(|a| a.0 == id)).map_or(0, |a| a.1 + 1);
        self.lamps = (self.slots.map(index), new);
    }
}

fn lamp_words(lamps: &[u32; LAMPS]) -> [[u32; 4]; 2] {
    [[lamps[0], lamps[1], lamps[2], lamps[3]], [lamps[4], lamps[5], lamps[6], 0]]
}

impl Renderer {
    /// Whether `graphics.rt_*` works on this device.
    pub fn ray_tracing(&self) -> bool {
        self.tracer.is_some()
    }

    /// Called once per picture before the frame group is made. Other cameras and mirrors see no rays.
    pub(crate) fn begin_rays(&mut self, world: &World, on: bool, other_view: bool, size: (u32, u32)) {
        let wanted = Wanted::of(&world.render).any();
        match &mut self.tracer {
            // What the main camera has stays for its next picture.
            Some(tracer) if other_view => tracer.wanted = Wanted::default(),
            Some(tracer) => tracer.begin(&self.device, &world.render, on, size),
            None if wanted && !self.rays_missed => {
                self.rays_missed = true;
                log::info!("ray tracing: this device has no ray queries; graphics.rt_* stay off and the screen-space effects are used");
            }
            None => {}
        }
    }

    /// A still is often the only picture of a run, and one round of rays is grainy: the same picture is drawn until the
    /// average of the rays is as smooth as in a running game.
    pub(crate) fn settle_rays(&mut self, world: &World) -> Result<(), String> {
        if self.tracer.is_none() || !Wanted::of(&world.render).any() {
            return Ok(());
        }
        for _ in 0..STILL_FRAMES {
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark rays of a still") });
            self.draw_scene(&mut encoder, world, true)?;
            self.queue.submit([encoder.finish()]);
            self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("GPU wait failed: {e}"))?;
        }
        Ok(())
    }

    /// What this picture traces.
    pub(crate) fn rays(&self) -> Wanted {
        self.tracer.as_ref().map_or_else(Wanted::default, |t| t.wanted)
    }

    /// The camera of this picture, once its matrices are final.
    pub(crate) fn view_rays(&mut self, view_proj: spark_core::Mat4, planes: [f32; 4]) {
        if let Some(tracer) = self.tracer.as_mut().filter(|t| t.wanted.any()) {
            tracer.before = std::mem::replace(&mut tracer.view, view_proj);
            tracer.planes = (planes[0], planes[1]);
        }
    }

    pub(crate) fn forget_rays(&mut self) {
        if let Some(tracer) = self.tracer.as_mut().filter(|t| t.wanted.any()) {
            tracer.forget();
        }
    }

    /// The origin of the world moved, and everything in it by `by`.
    pub(crate) fn shift_rays(&mut self, by: spark_core::Vec3) {
        if let Some(tracer) = &mut self.tracer {
            tracer.view *= spark_core::Mat4::from_translation(-by);
        }
    }

    pub(crate) fn assign_ray_lamps(&mut self, requests: &[crate::lamp_shadows::LampRequest]) {
        let wanted = self.rays().shadows;
        let Some(tracer) = self.tracer.as_mut().filter(|t| t.wanted.any()) else { return };
        // A lamp that works on some layers only is shadowed by those layers; rays know no layers.
        let asked = requests.iter().filter(|r| wanted && r.shape.layers == spark_core::material::ALL_LAYERS);
        let asked: Vec<_> = asked.take(LAMPS).map(|r| (r.id, r.light as u32)).collect();
        tracer.assign_lamps(&asked);
    }

    /// The pipelines of the frame's solid surfaces: with what the rays found, and for their normals.
    pub(crate) fn ensure_ray_pipelines(&mut self, samples: u32) {
        if !self.rays().any() {
            return;
        }
        let mut kinds: Vec<(ShaderRef, u16)> = Vec::new();
        for b in self.batches.iter().chain(&self.set_batches.color).filter(|b| b.variant & (VARIANT_ALPHA | VARIANT_ADDITIVE) == 0) {
            if !kinds.contains(&(b.shader, b.variant)) {
                kinds.push((b.shader, b.variant));
            }
        }
        for b in Self::virtual_color_batches(&self.virtual_plan) {
            let kind = (b.shader, b.variant | VARIANT_VIRTUAL);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        for (shader, variant) in kinds {
            self.ensure_shader_pipeline(shader, (self.scene_format, variant | VARIANT_TRACED, samples));
            self.ensure_shader_pipeline(shader, (FORMAT, variant | VARIANT_TRACE_SURFACE, 1));
        }
    }

    /// One step of the frame graph.
    pub(crate) fn trace_step(&mut self, encoder: &mut wgpu::CommandEncoder, world: &World, step: Step, all_now: bool) {
        // Taken out: the steps read the renderer beside it.
        let Some(mut tracer) = self.tracer.take() else { return };
        match step {
            Step::Surface => self.trace_surface(&tracer, encoder, world),
            Step::Scene => self.trace_prepare(&mut tracer, encoder, world, all_now),
            Step::Shadows | Step::Reflections | Step::Light => self.trace_rays(&tracer, encoder, step),
            Step::Smooth => self.trace_smooth(&mut tracer, encoder),
        }
        self.tracer = Some(tracer);
    }

    /// Depth, normal and roughness of the solid scene, one sample per pixel.
    fn trace_surface(&self, tracer: &Tracer, encoder: &mut wgpu::CommandEncoder, world: &World) {
        let Some(targets) = &tracer.targets else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spark ray surfaces"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.surface,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        let nearest = world.render.filter == spark_core::TextureFilter::Nearest;
        self.draw_solid_batches(&mut pass, nearest, (FORMAT, VARIANT_TRACE_SURFACE), true);
        self.draw_virtual_for_rays(&mut pass, nearest, FORMAT);
    }

    fn trace_prepare(&self, tracer: &mut Tracer, encoder: &mut wgpu::CommandEncoder, world: &World, all_now: bool) {
        let camera = self.shot.camera.unwrap_or(world.scene.camera);
        let scene = tracer.scene.get_or_insert_with(|| scene::Scene::new(&self.device));
        self.trace_scene(scene, encoder, world, &camera, all_now);
        let Some(targets) = &mut tracer.targets else { return };
        tracer.frames += 1;
        let rs = &world.render;
        let size = [targets.size.0 as f32, targets.size.1 as f32, targets.scale as f32];
        let ortho = self.plain_ortho;
        let height = targets.full.1.max(1) as f32;
        let texel = match camera.ortho {
            Some(span) => span / height,
            None => 2.0 * (camera.fov.clamp(1.0, 179.0).to_radians() * 0.5).tan() / height,
        };
        let reach = rs.rt_distance.max(1.0);
        let lamps = lamp_words(&tracer.lamps.0);
        let params = TraceUniform {
            size: [size[0], size[1], size[2], (tracer.frames % 4096) as f32],
            reach: [
                reach,
                (rs.rt_sun_size.clamp(0.0, 45.0).to_radians() * 0.5).tan(),
                rs.rt_light_size.max(0.0),
                rs.rt_ao_distance.max(0.05),
            ],
            amount: [rs.rt_reflections, rs.rt_ao.clamp(0.0, 1.0), rs.rt_gi.clamp(0.0, 1.0), scene.lamp_count as f32],
            view: [texel, f32::from(u8::from(ortho)), 0.0, 0.0],
            lamps,
        };
        self.queue.write_buffer(&tracer.params, 0, bytemuck::bytes_of(&params));
        let on = |v: bool| f32::from(u8::from(v));
        let info = InfoUniform {
            size: [size[0], size[1], size[2], reach],
            strength: [
                rs.rt_reflections.clamp(0.0, 1.0),
                on(tracer.wanted.light),
                on(tracer.wanted.shadows && rs.shadows && world.scene.sun.intensity > 0.0),
                rs.rt_gi.clamp(0.0, 1.0),
            ],
            extra: [on(scene.incomplete), 0.0, 0.0, 0.0],
            lamps,
        };
        self.queue.write_buffer(&tracer.info, 0, bytemuck::bytes_of(&info));
        if scene.pictures_group.is_none() {
            let views: Vec<&wgpu::TextureView> = scene.pictures().iter().collect();
            scene.pictures_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark ray pictures"),
                layout: &tracer.pictures_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureViewArray(&views) }],
            }));
        }
        if targets.group.as_ref().is_none_or(|g| g.0 != scene.generation) {
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spark rays"),
                layout: &tracer.layout,
                entries: &[
                    entry(0, tracer.params.as_entire_binding()),
                    entry(1, wgpu::BindingResource::TextureView(&targets.depth)),
                    entry(2, wgpu::BindingResource::TextureView(&targets.surface)),
                    entry(3, scene.tlas.as_binding()),
                    entry(4, scene.store.buffer.as_entire_binding()),
                    entry(5, scene.things.as_entire_binding()),
                    entry(6, scene.lamps.as_entire_binding()),
                    entry(7, wgpu::BindingResource::Sampler(&tracer.sampler)),
                ],
            });
            targets.group = Some((scene.generation, group));
        }
        if tracer.frames.is_multiple_of(600) || tracer.frames == 1 {
            let (meshes, triangles, bytes) = scene.weight();
            log::debug!("ray tracing: {meshes} meshes, {triangles} triangles, {} MB of geometry", bytes >> 20);
        }
    }

    fn trace_rays(&self, tracer: &Tracer, encoder: &mut wgpu::CommandEncoder, step: Step) {
        let (Some(targets), Some(scene)) = (&tracer.targets, &tracer.scene) else { return };
        let (Some((_, group)), Some(pictures)) = (&targets.group, &scene.pictures_group) else { return };
        let groups: [(&wgpu::BindGroup, &[u32]); 3] = [(&self.frame_bind_group, &[]), (group, &[]), (pictures, &[])];
        let raw = |at: usize| targets.signals[at].as_ref().map(|s| &s.raw);
        let (pipeline, views) = match step {
            Step::Shadows => (&tracer.shadows, vec![raw(smooth::SHADOWS), raw(smooth::SHADOWS + 1)]),
            Step::Reflections => (&tracer.reflections, vec![raw(smooth::REFLECTION)]),
            _ => (&tracer.light, vec![raw(smooth::LIGHT)]),
        };
        let views: Vec<_> = views.into_iter().flatten().collect();
        fill(encoder, "spark rays", pipeline, &groups, &views);
    }

    fn trace_smooth(&self, tracer: &mut Tracer, encoder: &mut wgpu::CommandEncoder) {
        let Some(targets) = &mut tracer.targets else { return };
        let view = smooth::ViewUniform {
            inv_view_proj: tracer.view.inverse().to_cols_array_2d(),
            before: tracer.before.to_cols_array_2d(),
            size: [targets.size.0 as f32, targets.size.1 as f32, targets.scale as f32, f32::from(u8::from(self.plain_ortho))],
            planes: [tracer.planes.0, tracer.planes.1, f32::from(u8::from(targets.has_past())), 0.0],
        };
        tracer.smooth.run((&self.device, &self.queue), encoder, targets, &view, &tracer.lamps);
    }
}
