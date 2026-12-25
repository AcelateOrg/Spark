//! The `Renderer` type: construction, window surface, device recovery and the per-frame entry points.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use spark_core::{ImageData, Mat4, World};

use crate::consts::*;
use crate::init::*;
use crate::limits::GpuProfile;
use crate::resources::*;
use crate::stats::*;
/// Draws a [`World`] to a window or to an image.
/// Texture bind group key of materials with maps: (base texture, normal map, orm map, emissive map, fine maps, nearest).
pub(crate) type MaterialMapsKey =
    (Option<usize>, Option<usize>, Option<usize>, Option<usize>, FineMaps, spark_core::material::MapUvs, bool);

pub struct Renderer {
    pub(crate) instance: wgpu::Instance,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) info: GpuInfo,
    /// The device profile the renderer actually runs with (see [`crate::limits::GpuProfile`]).
    pub(crate) gpu_profile: GpuProfile,
    pub(crate) surface: Option<SurfaceState>,
    pub(crate) surface_factory: Option<SurfaceFactory>,
    /// The other windows of the game.
    pub(crate) windows: crate::windows::WindowSurfaces,
    pub(crate) hdr: crate::hdr::Output,
    pub(crate) width: u32,
    pub(crate) height: u32,

    pub(crate) frame_buffer: wgpu::Buffer,
    /// Per-frame light list for shaders (group 0, binding 6), 64 B per entry.
    pub(crate) lights_buffer: wgpu::Buffer,
    /// The frame's clustered light grid (group 0, binding 10), an `array<u32>` see [`crate::clusters`]. Uploaded
    /// every frame: its header carries the grid size, so it is never left as an unwritten buffer.
    pub(crate) clusters_buffer: wgpu::Buffer,
    pub(crate) frame_bind_group: wgpu::BindGroup,
    /// The same with the layers in it, while see-through surfaces are kept as layers.
    pub(crate) layered_bind_group: Option<wgpu::BindGroup>,
    pub(crate) object_layout: wgpu::BindGroupLayout,
    pub(crate) object_buffer: wgpu::Buffer,
    /// One u32 per draw reference, not per object (group 1 binding 1).
    pub(crate) object_visible_buffer: wgpu::Buffer,
    pub(crate) object_bind_group: wgpu::BindGroup,
    /// One object allocation and its whole-buffer storage binding must both fit the device.
    pub(crate) instance_binding_limit: u64,
    pub(crate) frame_layout: wgpu::BindGroupLayout,
    pub(crate) adapter_formats: HashMap<wgpu::TextureFormat, wgpu::TextureFormatFeatureFlags>,
    pub(crate) shadow_sampler: wgpu::Sampler,
    /// 1x1 map bound when shadows are off.
    pub(crate) shadow_dummy: ShadowMap,
    pub(crate) shadow: Option<ShadowMap>,
    /// Trilinear sampler of sky cubemaps.
    pub(crate) sky_sampler: wgpu::Sampler,
    /// 1x1 white cube bound when the sky has no cubemap.
    pub(crate) sky_dummy: GpuCube,
    pub(crate) cubemaps: Vec<GpuCube>,
    /// Irradiance / prefiltered specular cubes and the split-sum BRDF LUT of the scene sky
    /// (group 0, bindings 7, 8 and 9).
    pub(crate) ibl: crate::ibl::Ibl,
    /// Screen-space reflection history (group 0, bindings 11 and 12; see `ssr.rs`).
    pub(crate) ssr: crate::ssr::Ssr,
    /// The post effects of this frame: the game's own with the zones around the camera over them.
    pub(crate) postfx: spark_core::render::PostProcessing,
    /// What is special about the picture being drawn (see `views.rs`).
    pub(crate) shot: crate::views::Shot,
    /// State of the cameras besides the main one, by view id.
    pub(crate) views: HashMap<u64, crate::views::ViewState>,
    /// The level changed since the main camera last drew.
    pub(crate) level_fresh: bool,
    /// Large textures are on the GPU only as fine as they are seen.
    pub(crate) streaming: bool,
    pub(crate) stream: crate::texture_stream::Stream,
    pub(crate) outlines: Option<crate::outline::Outlines>,
    /// View-projection of this picture without the shift of temporal antialiasing, and whether it is orthographic.
    pub(crate) plain_view_proj: Mat4,
    pub(crate) plain_ortho: bool,
    /// Uid of the texture the color table effect is bound to.
    pub(crate) lut_bound: Option<u64>,
    pub(crate) resolution: crate::resolution::ResolutionControl,
    pub(crate) decals: crate::decals::Decals,
    /// Pictures of decals, light cookies and light profiles.
    pub(crate) images: crate::images::ImageLayers,
    /// Lamp faces and decals the surface shader looks up by number.
    pub(crate) records_buffer: wgpu::Buffer,
    pub(crate) ssgi: crate::ssgi::Ssgi,
    /// The opaque scene copy transmissive surfaces refract (group 0, binding 16; see `transmission.rs`).
    pub(crate) transmission: crate::transmission::Transmission,
    /// Diffuse irradiance probe volume (group 0, binding 17; see `gi_probes.rs`).
    pub(crate) gi_probes: crate::gi_probes::GiProbes,
    /// Reflection probes: their records (group 0, binding 18), prefiltered cubes (binding 19) and capture scratch
    /// target (see `probes.rs`).
    pub(crate) probes: crate::probes::Probes,
    /// Frame uniform of a probe capture pass, written per cube face (a second frame bind group points here).
    pub(crate) probe_frame_buffer: wgpu::Buffer,
    pub(crate) probe_frame_bind_group: wgpu::BindGroup,
    /// What `frame_bind_group` was built with: shadow map size * 8 + cascades (None = dummy), sky cubemap,
    /// light shadow face size, IBL generation, SSR + GI generation, transmission generation.
    pub(crate) frame_group_key: FrameGroupKey,
    /// One-layer map bound when no light casts shadows.
    pub(crate) light_shadow_dummy: ShadowMap,
    pub(crate) lamp_shadows: crate::lamp_shadows::LampShadows,
    /// View-projections of the lamp tiles drawn this frame, `light_shadow_stride` bytes apart (dynamic offsets).
    pub(crate) light_shadow_buffer: wgpu::Buffer,
    pub(crate) light_shadow_stride: u64,
    pub(crate) light_shadow_bind_group: wgpu::BindGroup,
    pub(crate) light_shadow_pipeline: wgpu::RenderPipeline,
    pub(crate) tile_clear_pipeline: wgpu::RenderPipeline,
    pub(crate) masked_shadow_pipeline: wgpu::RenderPipeline,
    pub(crate) light_batches: Vec<Batch3>,
    /// Which rendered light (index into this frame's render list) each of `light_batches` belongs to.
    pub(crate) light_batch_owner: Vec<usize>,
    /// Cube faces (bit per face, `cube_face_mask`) each of `light_batches` can reach.
    pub(crate) light_batch_faces: Vec<u8>,
    pub(crate) sky_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) sky_shader: wgpu::ShaderModule,
    /// Skybox pipelines per MSAA sample count.
    pub(crate) sky_pipelines: HashMap<u32, wgpu::RenderPipeline>,
    pub(crate) shadow_buffer: wgpu::Buffer,
    pub(crate) shadow_bind_group: wgpu::BindGroup,
    pub(crate) depth_resolve_layout: wgpu::BindGroupLayout,
    pub(crate) depth_resolve_layout_p: wgpu::PipelineLayout,
    pub(crate) depth_resolve_shader: wgpu::ShaderModule,
    pub(crate) depth_resolve_pipelines: HashMap<u32, wgpu::RenderPipeline>,
    pub(crate) texture_layout: wgpu::BindGroupLayout,
    /// nearest / linear with Repeat (meshes), then nearest / linear with ClampToEdge (2D canvas, post input).
    pub(crate) texture_samplers: [wgpu::Sampler; 4],
    /// Group 3 (surface) / group 1 (post): params, texture1, texture2, linear + nearest samplers.
    pub(crate) shader_layout: wgpu::BindGroupLayout,
    pub(crate) mesh_pipeline_layout: wgpu::PipelineLayout,
    /// `None` where the GPU has no room for them.
    pub(crate) layers: Option<crate::layers::Layers>,
    /// `None` on a device without ray queries.
    pub(crate) tracer: Option<crate::raytrace::Tracer>,
    /// Said once that a game asked for rays in vain.
    pub(crate) rays_missed: bool,
    /// The mirrors of the camera that is drawn now.
    pub(crate) mirrors: crate::mirrors::Mirrors,
    /// Those of the other cameras, by the number of the view.
    pub(crate) view_mirrors: std::collections::HashMap<u64, crate::mirrors::Mirrors>,
    pub(crate) lightmaps: crate::lightmap::Lightmaps,
    /// Made when a game first turns the clouds on.
    pub(crate) clouds: Option<crate::clouds::Kit>,
    pub(crate) cloud_view: crate::clouds::CloudView,
    /// A white pixel: no cloud takes light away.
    pub(crate) cloud_shadow_off: wgpu::TextureView,
    pub(crate) compute: crate::compute::Compute,
    pub(crate) post_layout: wgpu::BindGroupLayout,
    pub(crate) post_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) default_surface: GpuShader,
    pub(crate) copy_post: GpuShader,
    /// Built-in post-processing effect shaders (indexed by PostFxKind).
    pub(crate) built_in_post: Vec<GpuShader>,
    /// ShaderData for built-in post effects (for param value management).
    pub(crate) built_in_post_data: Vec<spark_core::shader::ShaderData>,
    pub(crate) shaders: Vec<GpuShader>,
    pub(crate) post_targets: Vec<PostTarget>,
    pub(crate) pass_buffers: Vec<wgpu::Buffer>,
    /// Result of this scene's TAA preflight. Both post encodes (display and F12) use the same decision.
    pub(crate) taa_output_size: Option<(u32, u32)>,
    pub(crate) taa: Option<TaaHistory>,
    /// Draws the mip chains of uploaded textures (see `mips.rs`).
    pub(crate) mip_gen: crate::mips::MipGen,
    pub(crate) skinning: Option<crate::skinning::Skinning>,
    pub(crate) particle_compute: Option<crate::particle_compute::ParticleCompute>,
    /// Strands of hair and fur; made with the first of them.
    pub(crate) hair: Option<Box<crate::hair::HairPass>>,

    pub(crate) canvas_buffer: wgpu::Buffer,
    /// Occluder segments as `vec4` (ax, ay, bx, by), read by the canvas shadow compute shader.
    pub(crate) canvas_occluders: wgpu::Buffer,
    pub(crate) canvas_bind_group: wgpu::BindGroup,
    pub(crate) canvas_layout: wgpu::BindGroupLayout,
    pub(crate) canvas_shadow_view: wgpu::TextureView,
    /// Looks of the shaped boxes of the frame (`spark_core::shape::ShapeRecord`).
    pub(crate) canvas_shapes: wgpu::Buffer,
    /// Records of the particles the canvas shader moves.
    pub(crate) canvas_particles: wgpu::Buffer,
    /// This frame's particle draws and how many each of their runs holds.
    pub(crate) canvas_draws: Vec<(spark_core::canvas::ParticleDraw, Vec<u32>)>,
    pub(crate) backdrop: crate::backdrop::Backdrop,
    pub(crate) canvas_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) canvas_shader: wgpu::ShaderModule,
    pub(crate) canvas_pipelines: HashMap<wgpu::TextureFormat, crate::canvas::CanvasPipelines>,
    /// 512 x 64 `R32Float`: a polar shadow map per 2D light row (see `canvas.wgsl`).
    pub(crate) canvas_shadow_pipeline: wgpu::ComputePipeline,
    pub(crate) canvas_shadow_bind_group: wgpu::BindGroup,
    pub(crate) canvas_vertices: wgpu::Buffer,
    /// First vertex of the "ui" layer in `canvas_vertices` (the "scene" layer comes first).
    pub(crate) canvas_ui_base: u32,
    pub(crate) glyphs: Option<GpuTexture>,
    pub(crate) glyph_version: u64,

    pub(crate) scene_target: Option<SceneTarget>,
    pub(crate) capture: Option<Capture>,
    /// Frames of a recording that are not here yet.
    pub(crate) reads: Vec<crate::capture::FrameRead>,
    /// The previous frame's depth as a Hi-Z grid, with the GPU reduce and the readback that keep it current
    /// (see `occlusion.rs`, culling phase 2).
    pub(crate) occlusion: crate::occlusion::Occlusion,
    /// Automatic exposure: this frame's GPU meter and the CPU adaptation (see `exposure.rs`).
    pub(crate) exposure: crate::exposure::Exposure,
    /// GPU-driven culling: the compute pass, its indirect arguments and the compacted visible lists (see `gpu_cull.rs`).
    pub(crate) gpu_cull: crate::gpu_cull::GpuCull,
    pub(crate) meshlets: crate::meshlet_lod::Meshlets,
    /// `None` = the device cannot draw virtual geometry.
    pub(crate) virtual_layouts: Option<crate::virtual_geometry::Layouts>,
    pub(crate) virtual_geometry: Option<Box<crate::virtual_geometry::VirtualGeometry>>,
    pub(crate) virtual_plan: crate::virtual_geometry::Plan,
    /// The depth of this camera's last picture, for virtual geometry.
    pub(crate) depth_pyramid: Option<crate::virtual_geometry::Pyramid>,
    /// A picture that may wait for the GPU.
    pub(crate) still: bool,
    pub(crate) meshes: Vec<Option<GpuMesh>>,
    /// Only while the wireframe view is active; keyed by the selected LOD mesh, not by instance.
    pub(crate) wire_edges: HashMap<usize, crate::diagnostics::WireEdges>,
    pub(crate) textures: Vec<GpuTexture>,
    /// `Assets::*_uid` of the entries above and of `cubemaps` (what a reload keeps).
    pub(crate) mesh_uids: Vec<u64>,
    pub(crate) texture_uids: Vec<u64>,
    pub(crate) cubemap_uids: Vec<u64>,
    /// Meshes, textures and cubemaps uploaded so far.
    pub(crate) uploads: u64,
    /// Raised when every frame bind group must be rebuilt although the rest of its key is the same.
    pub(crate) frame_group_epoch: u64,
    pub(crate) white: GpuTexture,
    /// Flat tangent-space normal (bound as `normal_texture` when a material has no normal map).
    pub(crate) flat_normal: crate::resources::FlatMaps,
    /// Texture bind groups of normal-mapped materials: (base texture, normal map, nearest).
    /// Coordinates of the maps: one buffer for every different mapping drawn so far.
    pub(crate) uv_map_buffers: HashMap<spark_core::material::MapUvs, wgpu::Buffer>,
    pub(crate) normal_mapped_groups: HashMap<MaterialMapsKey, wgpu::BindGroup>,
    /// Optional group 3 for the built-in surface, only when either sheen texture is present.
    pub(crate) sheen_groups: HashMap<SheenMaps, wgpu::BindGroup>,
    /// Textures with special mips, by texture uid and role (the plain copy is sRGB with color mips).
    pub(crate) data_textures: HashMap<(u64, MapRole), wgpu::TextureView>,
    /// Last (asset generation, binding rollback) seen by sync_assets.
    pub(crate) asset_binding_key: (u64, u64),
    /// `Assets::mesh_edits` already applied.
    pub(crate) mesh_edits: u64,
    /// `Assets::texture_edits` already applied.
    pub(crate) texture_edits: u64,
    pub(crate) candidates: Vec<Candidate>,
    pub(crate) order: Vec<u32>,
    pub(crate) batches: Vec<Batch3>,
    pub(crate) shadow_batches: Vec<Batch3>,
    /// Which of `shadow_batches` belong to each cascade.
    pub(crate) cascade_batches: Vec<(usize, usize)>,
    pub(crate) object_slots: crate::residency::ObjectSlots,
    pub(crate) instance_store: crate::instancing::InstanceStore,
    pub(crate) set_batches: crate::instancing::SetBatches,
    pub(crate) object_mirror: Vec<u8>,
    pub(crate) index_mirror: Vec<u8>,
    /// Bytes at the start of the visible list the last GPU dispatch might have overwritten.
    pub(crate) compacted_bytes: usize,
    pub(crate) world_matrices: Vec<Mat4>,
    pub(crate) world_visible: Vec<bool>,
    pub(crate) device_lost: Arc<AtomicBool>,
    /// Format of the 3D scene image and intermediate post images: HDR (Rgba16Float) when supported.
    pub(crate) scene_format: wgpu::TextureFormat,
    /// (frame number, view_proj) of the last drawn frame and the view_proj before it (motion blur).
    /// Where the origin of the world was in the last frame.
    pub(crate) origin: spark_core::Vec3,
    pub(crate) camera_history: Option<(u64, Mat4, Mat4)>,
    pub(crate) prev_view_proj: Mat4,
    /// The view-projection the previous frame's image and depth were rendered with (jitter included).
    pub(crate) history_view_proj: Mat4,
    /// Collection epoch and level generation the shadow slots, probes and temporal history belong to.
    pub(crate) seen_level: (u64, u64),
    /// Position and direction of the camera last drawn (camera cuts).
    pub(crate) last_camera: Option<(spark_core::Vec3, spark_core::Vec3)>,
    /// Numbers about the last frame drawn by [`Renderer::render`] (shown by the debug overlay).
    pub(crate) last_stats: FrameStats,
    /// The passes of the frame being recorded: `FrameGraph::scene` declares the 3D ones, `draw_post` appends the post
    /// stages. Execution follows this list, so a pass is added, disabled or reordered here and nowhere else.
    pub(crate) graph: crate::pass_graph::FrameGraph,
    /// Names of the passes executed this frame, in execution order (what `FrameStats::passes` reports).
    pub(crate) executed: Vec<&'static str>,
    /// Passes a debug toggle took out of the frame (see [`Renderer::set_pass_enabled`]).
    pub(crate) disabled_passes: Vec<&'static str>,
    /// Effects a plain copy pass is inserted after (see [`Renderer::insert_copy_after`]).
    pub(crate) copies_after: Vec<&'static str>,
    /// GPU timestamps of the passes; records nothing while `pass_timing` is off.
    pub(crate) pass_clock: crate::pass_graph::PassClock,
    /// Per-pass GPU timings are recorded (the debug flag, see [`Renderer::set_pass_timings`]).
    pub(crate) pass_timing: bool,
    /// GPU milliseconds of each pass of the previous submitted frame, aligned with `executed`.
    /// The executed pass names of the frame `last_pass_ms` was measured on, so a time is never shown under another
    /// pass's name when the pass list changes between frames.
    pub(crate) last_pass_names: Vec<&'static str>,
    pub(crate) last_pass_ms: Vec<f32>,
    /// The last `render*` call presented a frame (see [`Renderer::presented`]).
    pub(crate) presented: bool,
}

/// See [`Renderer::frame_group_key`]; the last number is [`Renderer::frame_group_epoch`].
pub(crate) type FrameGroupKey = (Option<u32>, Option<usize>, u64, u64, u64, u64, u64, (bool, u64));

/// The device-lost flag of a device that is shared with someone else: made, and the callbacks installed, once per
/// device. Devices that are dropped leave the list when nothing else holds their flag.
#[cfg(not(target_arch = "wasm32"))]
fn shared_lost_flag(device: &wgpu::Device) -> Arc<AtomicBool> {
    static SHARED: std::sync::Mutex<SharedDevices> = std::sync::Mutex::new(Vec::new());
    lost_flag_in(&mut SHARED.lock().unwrap_or_else(|e| e.into_inner()), device)
}

/// On the web a wgpu device is not `Send` (it wraps a JS object) and there is one thread, so the list is per thread.
#[cfg(target_arch = "wasm32")]
fn shared_lost_flag(device: &wgpu::Device) -> Arc<AtomicBool> {
    thread_local! {
        static SHARED: std::cell::RefCell<SharedDevices> = const { std::cell::RefCell::new(Vec::new()) };
    }
    SHARED.with(|list| lost_flag_in(&mut list.borrow_mut(), device))
}

/// Devices shared with someone else and the device-lost flag made for each.
type SharedDevices = Vec<(wgpu::Device, std::sync::Weak<AtomicBool>)>;

fn lost_flag_in(list: &mut SharedDevices, device: &wgpu::Device) -> Arc<AtomicBool> {
    list.retain(|(_, f)| f.strong_count() > 0);
    if let Some(flag) = list.iter().find(|(d, _)| d == device).and_then(|(_, f)| f.upgrade()) {
        return flag;
    }
    let flag = crate::init::watch_device(device);
    list.push((device.clone(), Arc::downgrade(&flag)));
    flag
}

/// Whether a frame of the window is also wanted as an image.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    Nothing,
    Now,
    /// Under this number, see [`Renderer::recorded`].
    Later(u64),
}

impl Renderer {
    /// Renderer that presents to a window.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_windowed<W>(window: Arc<W>, width: u32, height: u32, vsync: bool) -> Result<Self, String>
    where
        W: wgpu::rwh::HasWindowHandle + wgpu::rwh::HasDisplayHandle + std::fmt::Debug + Send + Sync + 'static,
    {
        let instance =
            wgpu::Instance::new(with_backend_env(wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(window.clone()))));
        let surface = instance.create_surface(window.clone()).map_err(|e| format!("cannot create window surface: {e}"))?;
        let adapter = request_adapter(&instance, Some(&surface))?;
        let (device, queue) = request_device(&adapter)?;

        let caps = surface.get_capabilities(&adapter);
        let Some(&first) = caps.formats.first() else {
            return Err("the GPU cannot present to this window".into());
        };
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(first);
        let view_format = format.add_srgb_suffix();
        let config = wgpu::SurfaceConfiguration {
            // Read back for panels that blur what is behind them.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | (caps.usages & wgpu::TextureUsages::COPY_SRC),
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: if view_format != format { vec![view_format] } else { vec![] },
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            width: width.max(1),
            height: height.max(1),
            desired_maximum_frame_latency: 2,
            present_mode: if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
        };
        surface.configure(&device, &config);

        let mut renderer = Self::build(&instance, &adapter, device, queue, width, height)?;
        renderer.surface = Some(SurfaceState { surface, config, view_format, usual_format: format, adapter });
        renderer.surface_factory = Some(Box::new(move |instance| instance.create_surface(window.clone()).ok()));
        Ok(renderer)
    }

    /// Renderer without a window (tests, CI, AI screenshots).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_headless(width: u32, height: u32) -> Result<Self, String> {
        let instance = wgpu::Instance::new(with_backend_env(wgpu::InstanceDescriptor::new_without_display_handle_from_env()));
        let adapter = request_adapter(&instance, None)?;
        let (device, queue) = request_device(&adapter)?;
        Self::build(&instance, &adapter, device, queue, width, height)
    }

    /// Renderer for a browser canvas. The caller creates the WebGPU instance and its canvas surface and awaits this,
    /// because the browser grants an adapter and a device only asynchronously.
    #[cfg(target_arch = "wasm32")]
    pub async fn new_web(instance: wgpu::Instance, surface: wgpu::Surface<'static>, width: u32, height: u32) -> Result<Self, String> {
        let adapter = request_adapter_async(&instance, Some(&surface)).await?;
        let (device, queue) = request_device_async(&adapter).await?;
        let caps = surface.get_capabilities(&adapter);
        let Some(&first) = caps.formats.first() else {
            return Err("the GPU cannot present to this canvas".into());
        };
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(first);
        let view_format = format.add_srgb_suffix();
        let config = wgpu::SurfaceConfiguration {
            // Read back for panels that blur what is behind them.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | (caps.usages & wgpu::TextureUsages::COPY_SRC),
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: if view_format != format { vec![view_format] } else { vec![] },
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            width: width.max(1),
            height: height.max(1),
            desired_maximum_frame_latency: 2,
            present_mode: wgpu::PresentMode::AutoVsync,
        };
        surface.configure(&device, &config);
        let mut renderer = Self::build(&instance, &adapter, device, queue, width, height)?;
        renderer.surface = Some(SurfaceState { surface, config, view_format, usual_format: format, adapter });
        Ok(renderer)
    }

    /// Renderer on a GPU device owned by someone else (the editor shares egui's device so the
    /// game is drawn straight into a texture shown in the UI). Draw with [`Self::render_to_view`].
    ///
    /// Fails with `SPK-1501` (see `init::check_storage`) when the shared device cannot bind the storage buffers of
    /// the 3D pass; no GPU resource is built in that case.
    pub fn from_device(
        instance: wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        // A device has one error and one device-lost callback: every renderer on it shares the flag of the first one,
        // so all of them (not only the last made) know when the device is gone.
        let lost = shared_lost_flag(&device);
        Self::build_with(&instance, adapter, device, queue, width.max(1), height.max(1), Some(lost))
    }

    /// The GPU device (shared with the caller when built by [`Self::from_device`]).
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Draws the world into any texture view of `format` (sized like [`Self::size`]).
    pub fn render_to_view(&mut self, world: &World, view: &wgpu::TextureView, format: wgpu::TextureFormat) -> Result<FrameStats, String> {
        self.render_profiled_to_view(world, view, format, None).map(|(stats, _)| stats)
    }

    /// As render_to_view, optionally returning one earlier view's timestamp sample without a GPU wait.
    /// No sample is taken on an unsupported device; check pass_timings_supported to distinguish that from warmup.
    pub fn render_profiled_to_view(
        &mut self,
        world: &World,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        profiler: Option<&mut crate::ViewProfiler>,
    ) -> Result<(FrameStats, crate::ViewGpuSample), String> {
        if self.is_device_lost() {
            return Err("GPU device lost".into());
        }
        self.ensure_canvas_pipeline(format);
        self.draw_texture_views(world)?;
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark view") });
        let part = self.begin_main_part(world);
        let profiler = profiler.filter(|_| self.pass_timings_supported());
        self.pass_clock.profiling_view = profiler.is_some();
        let frame = self.draw_scene(&mut encoder, world, false).map(|mut stats| {
            stats.post_passes = self.draw_post(&mut encoder, view, format, world);
            stats
        });
        self.pass_clock.profiling_view = false;
        self.end_main_part(part);
        let mut stats = frame?;
        self.finish_pass_stats(&mut stats);
        self.last_stats = stats;
        let sample = if let Some(profiler) = profiler {
            profiler.submit(self, encoder)
        } else {
            self.resolve_pass_timings(&mut encoder);
            self.queue.submit([encoder.finish()]);
            crate::ViewGpuSample::default()
        };
        self.draw_screen_views(world, view, format)?;
        Ok((stats, sample))
    }

    pub fn info(&self) -> &GpuInfo {
        &self.info
    }

    /// The device profile this renderer runs with: [`GpuProfile::Desktop`] on a native adapter (WebGPU defaults,
    /// raised to the adapter maxima where it can be), [`GpuProfile::Downlevel`] on a GL adapter or on one that
    /// cannot even satisfy the WebGL2 baseline (the limited profile, not a web target: a device below the storage
    /// requirement is refused at init). Diagnostics print this; no draw decision reads it directly.
    pub fn gpu_profile(&self) -> GpuProfile {
        self.gpu_profile
    }

    /// Output size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.size() != (width, height) {
            self.forget_history();
        }
        self.width = width;
        self.height = height;
        if let Some(s) = &mut self.surface {
            s.config.width = width;
            s.config.height = height;
            s.surface.configure(&self.device, &s.config);
        }
    }

    /// Shows frames at the pace of the monitor, or as soon as they are ready. Nothing without a window.
    pub fn set_vsync(&mut self, on: bool) {
        let mode = if on { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        if let Some(s) = &mut self.surface
            && s.config.present_mode != mode
        {
            s.config.present_mode = mode;
            s.surface.configure(&self.device, &s.config);
        }
    }

    /// Turns Hi-Z occlusion culling on or off (on by default: a game never has to ask for it). With it off nothing is
    /// encoded, nothing is read back and no box is rejected, so a frame costs exactly what it did before phase 2.
    pub fn set_occlusion(&mut self, on: bool) {
        self.occlusion.set_enabled(on);
    }

    /// Whether the previous frame's depth may reject boxes (culling phase 2, see `occlusion.rs`).
    pub fn occlusion_enabled(&self) -> bool {
        self.occlusion.is_enabled()
    }

    /// Turns GPU-driven culling on or off. On by default where the device supports it (desktop profile, indirect
    /// first instance, six compute storage bindings): the color pass then draws from lists the GPU compacted, and the
    /// shadow passes consume indirect arguments. Off, or on a device without those capabilities, the CPU builds the
    /// batches and draws them directly, exactly as before (see `gpu_cull.rs`).
    pub fn set_gpu_culling(&mut self, on: bool) {
        self.gpu_cull.set_enabled(on);
    }

    /// Whether this renderer's device may run the GPU cull pass (see [`Renderer::set_gpu_culling`]).
    pub fn gpu_culling(&self) -> bool {
        self.gpu_cull.is_effective()
    }

    /// Numbers about the last rendered frame.
    pub fn last_stats(&self) -> FrameStats {
        self.last_stats
    }

    /// Meshes, textures and cubemaps uploaded to the GPU since the renderer was made.
    pub fn uploads(&self) -> u64 {
        self.uploads
    }

    /// The last `render*` call put a frame on the window. False when the window was occluded, minimized or its surface
    /// had to be reconfigured: nothing was drawn, and a frame or screenshot that was asked for did not happen.
    pub fn presented(&self) -> bool {
        self.presented
    }

    /// Whether the GPU device was lost (driver crash, TDR, etc.).
    pub fn is_device_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Recreates device, queue and GPU resources after a device loss (the window surface is
    /// reconfigured). Assets are re-uploaded on the next frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn recover(&mut self) -> Result<(), String> {
        log::info!("attempting GPU device recovery...");
        // Nothing is taken out of the renderer before the new device and the new renderer exist: a failed attempt (the
        // adapter is often not back yet right after a driver reset, or the replacement device cannot bind the storage
        // buffers) leaves the old instance, surface and resources as they were, still lost, so it can be tried again.
        let (adapter, device, queue) = {
            let surface = self.surface.as_ref().map(|s| &s.surface);
            let adapter = request_adapter(&self.instance, surface)?;
            let (device, queue) = request_device(&adapter)?;
            (adapter, device, queue)
        };
        let width = self.width;
        let height = self.height;

        // `build` borrows the instance and clones it into the new renderer, so a failure here keeps `self.instance`.
        let mut new = Self::build(&self.instance, &adapter, device, queue, width, height)?;
        new.surface = self.surface.take();
        new.surface_factory = self.surface_factory.take();
        new.windows = self.windows.take_surfaces(&new.device);

        if let Some(s) = &mut new.surface {
            s.adapter = adapter;
            s.surface.configure(&new.device, &s.config);
        }

        // The replacement already watches its own device. Peers still bound to the old one must stay lost.
        *self = new;
        Ok(())
    }

    /// The browser cannot block on a new adapter and device; a lost device means reloading the page.
    #[cfg(target_arch = "wasm32")]
    pub fn recover(&mut self) -> Result<(), String> {
        Err("GPU device lost: reload the page to restart the game (the browser build cannot recreate it in place)".into())
    }

    /// Draws the world to the window.
    pub fn render(&mut self, world: &World) -> Result<FrameStats, String> {
        self.render_frame(world, Take::Nothing).map(|(stats, _)| stats)
    }

    /// Draws the world to the window and also returns that frame as an image (F12): the scene
    /// is drawn once, only the cheap post chain runs a second time into the capture target.
    pub fn render_and_capture(&mut self, world: &World) -> Result<(FrameStats, Option<ImageData>), String> {
        self.render_frame(world, Take::Now)
    }

    /// [`Self::render`], plus the frame as an image when `capture` is true.
    pub fn render_and_capture_if(&mut self, world: &World, capture: bool) -> Result<Option<ImageData>, String> {
        self.render_frame(world, if capture { Take::Now } else { Take::Nothing }).map(|(_, image)| image)
    }

    /// [`Self::render`] for a recording: the frame comes out of [`Self::recorded`] under `number` a little later, so
    /// that the game does not wait for the GPU.
    pub fn render_recorded(&mut self, world: &World, number: u64) -> Result<(), String> {
        self.render_frame(world, Take::Later(number)).map(drop)
    }

    pub(crate) fn render_frame(&mut self, world: &World, take: Take) -> Result<(FrameStats, Option<ImageData>), String> {
        let capture = take != Take::Nothing;
        if self.is_device_lost() {
            return Err("GPU device lost".into());
        }
        self.update_hdr(world.render.hdr);
        let Some(state) = &self.surface else {
            return Err("render(): this renderer is headless, use screenshot()".into());
        };
        let view_format = state.view_format;
        self.presented = false;
        let frame = match state.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                drop(t);
                self.reconfigure();
                return Ok((FrameStats::default(), None));
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.reconfigure();
                return Ok((FrameStats::default(), None));
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.recreate_surface();
                return Ok((FrameStats::default(), None));
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err("window surface validation error".into()),
            #[allow(unreachable_patterns)]
            _ => return Ok((FrameStats::default(), None)),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(view_format), ..Default::default() });
        let window = view.clone();
        let (view, view_format) = self.hdr_target().unwrap_or((view, view_format));
        self.ensure_canvas_pipeline(view_format);
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark frame") });
        self.resolution.begin(&world.render, world.time.unscaled_dt);
        self.draw_texture_views(world)?;
        let part = self.begin_main_part(world);
        let measure = self.resolution.wants_gpu_time() && self.pass_timings_supported() && !self.pass_timing && !capture;
        self.pass_clock.profiling_view = measure;
        let drawn = self.draw_scene(&mut encoder, world, false);
        if drawn.is_err() {
            self.pass_clock.profiling_view = false;
            self.end_main_part(part);
            return drawn.map(|stats| (stats, None));
        }
        let mut stats = drawn?;
        stats.post_passes = self.draw_post(&mut encoder, &view, view_format, world);
        self.pass_clock.profiling_view = false;
        self.resolve_pass_timings(&mut encoder);
        self.finish_pass_stats(&mut stats);
        self.last_stats = stats;
        if !capture {
            self.end_main_part(part);
            if measure {
                let mut profiler = std::mem::take(&mut self.resolution.profiler);
                let sample = profiler.submit(self, encoder);
                self.resolution.profiler = profiler;
                self.resolution.sample(sample.passes_ms);
            } else {
                self.queue.submit([encoder.finish()]);
            }
            self.draw_screen_views(world, &view, view_format)?;
            self.finish_hdr(&window);
            self.present_windows(world);
            self.queue.present(frame);
            self.presented = true;
            return Ok((stats, None));
        }
        let size = (self.width, self.height);
        self.end_main_part(part);
        self.ensure_capture();
        self.ensure_canvas_pipeline(COLOR_FORMAT);
        // ensure_capture() was just called, so self.capture is Some.
        let target = self.capture.take().ok_or_else(|| "capture target was not ensured".to_string())?;
        let part = self.begin_main_part(world);
        debug_assert_eq!(size, (self.width, self.height));
        // The picture is drawn again for the capture target: declare the post tail once, not twice.
        self.rewind_post_graph();
        self.draw_post(&mut encoder, &target.view, COLOR_FORMAT, world);
        self.end_main_part(part);
        self.queue.submit([encoder.finish()]);
        let shot = self.shot.clone();
        let drawn = self.draw_screen_views(world, &view, view_format);
        self.shot = shot;
        let drawn = drawn.and_then(|()| self.draw_screen_views(world, &target.view, COLOR_FORMAT));
        self.capture = Some(target);
        drawn?;
        let encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("spark screenshot") });
        let image = match take {
            Take::Later(number) => self.copy_capture(encoder, number).map(|read| {
                self.reads.push(read);
                None
            }),
            _ => self.read_capture(encoder).map(Some),
        };
        self.finish_hdr(&window);
        self.present_windows(world);
        self.queue.present(frame);
        self.presented = true;
        Ok((stats, image?))
    }

    pub(crate) fn reconfigure(&mut self) {
        if let Some(s) = &self.surface {
            s.surface.configure(&self.device, &s.config);
        }
    }

    pub(crate) fn recreate_surface(&mut self) {
        if let (Some(factory), Some(state)) = (&self.surface_factory, &mut self.surface) {
            match factory(&self.instance) {
                Some(surface) => {
                    state.surface = surface;
                    state.surface.configure(&self.device, &state.config);
                }
                None => log::error!("window surface lost and could not be recreated"),
            }
        }
    }
}
