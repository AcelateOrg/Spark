//! Render settings of a game: internal resolution, texture sampling, custom shaders, post passes.
//!
//! The engine has no looks of its own: the default surface shader is plain Lambert lighting + fog and every built-in
//! effect ([`PostProcessing`]) is off. Looks (retro, toon, VHS, CRT, ...) are WGSL shaders written by the game, see
//! [`crate::shader`].

use crate::Vec3;
use crate::shader::{PostFxKind, ShaderId};

/// Texture / upscale sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextureFilter {
    /// Sharp pixels.
    Nearest,
    /// Smooth.
    #[default]
    Linear,
}

impl TextureFilter {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "nearest" | "pixel" => Some(Self::Nearest),
            "linear" | "smooth" => Some(Self::Linear),
            _ => None,
        }
    }
}

/// How the 3D image gets to the size of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Upscale {
    /// Sharp pixels.
    Nearest,
    /// Smooth.
    #[default]
    Linear,
    /// Along the edges, then sharpened (FSR 1).
    Fsr,
}

impl Upscale {
    pub const ALL: [(&'static str, Self); 3] = [("linear", Self::Linear), ("nearest", Self::Nearest), ("fsr", Self::Fsr)];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "pixel" => Some(Self::Nearest),
            "smooth" => Some(Self::Linear),
            _ => Self::ALL.iter().find(|(n, _)| *n == name).map(|(_, u)| *u),
        }
    }

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, u)| *u == self).map_or("linear", |(n, _)| n)
    }
}

/// Resolution a post pass renders at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PassSize {
    /// Window / screenshot resolution.
    #[default]
    Screen,
    /// Internal 3D resolution (see [`RenderSettings::height`] / [`RenderSettings::scale`]).
    Scene,
}

/// One full-screen pass of a post shader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostPass {
    pub shader: ShaderId,
    pub size: PassSize,
}

/// A grid of diffuse irradiance probes (`graphics.gi_probes`): light bounced by nearby geometry, including geometry
/// that is off screen, sampled trilinearly by PBR surfaces. Each frame a budget of probes is traced against a coarse
/// voxelization of the scene (see `crates/spark-render/src/gi_probes.rs`), so a red wall keeps tinting the floor after
/// the camera turns away from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GiProbes {
    /// Lower corner of the volume in meters (ignored while `auto`).
    pub min: Vec3,
    /// Upper corner of the volume in meters (ignored while `auto`).
    pub max: Vec3,
    /// Distance between probes in meters (0.25..16).
    pub spacing: f32,
    /// How much of the gathered bounce is added to the sky's indirect light (0 = nothing, 1 = all of it).
    pub strength: f32,
    /// Follow the camera (snapped to the probe grid) instead of using `min` / `max`.
    pub auto: bool,
}

impl Default for GiProbes {
    fn default() -> Self {
        // A 32 m cube around the origin works without knowing the level bounds; `auto` follows the camera instead.
        Self { min: Vec3::splat(-16.0), max: Vec3::splat(16.0), spacing: 2.0, strength: 1.0, auto: false }
    }
}

/// Output to a monitor in HDR mode (`graphics.hdr`), in nits. What is `None` comes from the monitor and the system.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hdr {
    /// How bright white is: a menu, a page, a lit white wall.
    pub white: Option<f32>,
    /// The brightest highlight.
    pub peak: Option<f32>,
}

/// Clouds with volume (`graphics.clouds`): a layer of air around the whole world, lit by the scene sun and the sky.
/// Heights are absolute (y = 0 is the ground), lengths in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clouds {
    /// How much of the sky they cover, 0..1.
    pub coverage: f32,
    /// How thick they are to look through; 1 = a summer cloud.
    pub density: f32,
    pub bottom: f32,
    pub top: f32,
    /// After this distance the pattern of the billows repeats: smaller = smaller clouds.
    pub scale: f32,
    /// How frayed the edges are, 0..1.
    pub detail: f32,
    /// Where they drift (x and z, m/s).
    pub wind: crate::Vec2,
    /// Clouds farther than this melt into the sky.
    pub distance: f32,
    /// How dark their shadow on the ground is, 0..1.
    pub shadows: f32,
    pub brightness: f32,
    /// Most steps along a ray. The graphics level scales it.
    pub steps: u32,
}

impl Default for Clouds {
    fn default() -> Self {
        Self {
            coverage: 0.5,
            density: 1.0,
            bottom: 1500.0,
            top: 4000.0,
            scale: 6000.0,
            detail: 1.0,
            wind: crate::Vec2::new(12.0, 5.0),
            distance: 40_000.0,
            shadows: 0.7,
            brightness: 1.0,
            steps: 64,
        }
    }
}

/// Fixed boxes for diffuse GI. Validate the entire layout before replacing a live set: all boxes
/// share the same probe capacity, even if an author temporarily mutes one with zero strength.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GiVolumes(Vec<GiProbes>);

impl RenderSettings {
    pub(crate) fn shift(&mut self, by: Vec3) {
        for b in self.gi_volumes.0.iter_mut().chain(&mut self.gi_probes) {
            b.min += by;
            b.max += by;
        }
    }
}

impl GiVolumes {
    /// Simultaneously resident boxes, also the shader's uniform array length.
    pub const MAX_VOLUMES: usize = 4;
    /// Maximum number of probe centres along any axis.
    pub const MAX_AXIS: usize = 32;
    /// Probe storage shared between all boxes (the capacity of the original single grid).
    pub const CAPACITY: usize = Self::MAX_AXIS.pow(3);

    /// Each volume has finite, ordered corners and uses the single-grid spacing and strength ranges.
    /// Reject overfull layouts rather than silently truncating the last room or clipping one axis.
    pub fn new(boxes: Vec<GiProbes>) -> Result<Self, String> {
        if boxes.len() > Self::MAX_VOLUMES {
            return Err(format!("expected at most {} volumes", Self::MAX_VOLUMES));
        }
        let mut total = 0;
        for (index, b) in boxes.iter().enumerate() {
            let at = index + 1;
            if b.auto || !b.min.is_finite() || !b.max.is_finite() || !b.min.cmplt(b.max).all() {
                return Err(format!("volume {at}: use fixed bounds with min below max on every axis"));
            }
            if !(0.25..=16.0).contains(&b.spacing) || !(0.0..=1.0).contains(&b.strength) {
                return Err(format!("volume {at}: spacing must be 0.25..16 and strength 0..1"));
            }
            // Use the same scalar division as the renderer even on SIMD targets: a one-cell
            // rounding difference at a multiple of spacing could overrun the shared atlas.
            let steps = (b.max - b.min).to_array().map(|extent| extent / b.spacing);
            if steps.iter().any(|&n| n >= Self::MAX_AXIS as f32) {
                return Err(format!("volume {at}: at most {} probes per axis; increase spacing", Self::MAX_AXIS));
            }
            total += steps.map(|n| n.floor() as usize + 1).iter().product::<usize>();
            if total > Self::CAPACITY {
                return Err(format!("volume {at}: combined layout exceeds {} probes; increase spacing", Self::CAPACITY));
            }
        }
        Ok(Self(boxes))
    }

    /// In authoring order. Empty means the renderer uses `RenderSettings::gi_probes` instead.
    pub fn as_slice(&self) -> &[GiProbes] {
        &self.0
    }
}

/// Virtual geometry in the last frame. What the GPU counted comes back a few frames later.
#[derive(Clone, Copy, Debug, Default)]
pub struct VirtualStats {
    /// Meshes with clusters on the GPU.
    pub meshes: u32,
    /// Copies the camera could see, and the triangles they have in full detail.
    pub objects: u32,
    pub full_triangles: u64,
    /// What the camera drew.
    pub clusters: u32,
    pub triangles: u32,
    /// The part of `clusters` that the depth of the last frame had hidden and the new one did not.
    pub late_clusters: u32,
    /// All shadow maps of the frame together.
    pub shadow_clusters: u32,
    pub shadow_triangles: u32,
    pub pages: u32,
    pub resident_pages: u32,
    /// Pages asked for lately, and those of them that are not there yet.
    pub wanted_pages: u32,
    pub missing_pages: u32,
    pub page_bytes: u64,
    pub budget_bytes: u64,
    /// All buffers, the lists of a frame included.
    pub buffer_bytes: u64,
    pub upload_bytes: u64,
    /// Pixels a cluster may be off: `virtual_error`, more while a frame would not fit the largest buffers.
    pub pixel_error: f32,
}

/// How the frame is produced. Frame = 3D scene at the internal resolution -> 2D "scene" layer ->
/// post passes in order (or a plain upscale when there are none) -> 2D "ui" layer.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderSettings {
    /// Internal 3D height in pixels (e.g. 240). `None` = use `scale`.
    pub height: Option<u32>,
    /// Internal resolution relative to the window when `height` is `None` (1 = native).
    pub scale: f32,
    /// Part of the screen the main camera draws to (`None` = all of it): split screen.
    pub viewport: Option<crate::view::ScreenRect>,
    /// Follow the GPU's load with the internal resolution (`None` = always `scale`). Not used with a fixed `height`.
    pub dynamic_resolution: Option<DynamicResolution>,
    /// How the internal image is sampled when it is stretched to the window (and by post passes).
    pub upscale: Upscale,
    /// Sharpening after an upscale (`Upscale::Fsr` and the temporal one), 0..1.
    pub sharpness: f32,
    /// How mesh textures are sampled.
    pub filter: TextureFilter,
    /// Surface shader for every material that has none of its own. `None` = the engine default.
    pub shader: Option<ShaderId>,
    /// Post passes, run in order.
    pub post: Vec<PostPass>,
    /// Built-in post-processing effects (bloom, SSAO, FXAA, etc.).
    /// These run before user-defined `post` passes.
    pub postfx: PostProcessing,
    /// Multisample anti-aliasing of the 3D scene: 1 (off), 2, 4 or 8 (falls back to what the GPU supports).
    pub msaa: u32,
    /// Allow terrain and supported static imports to mix independently culled detail levels.
    /// Off by default so existing projects keep the exact authored whole-mesh selection.
    pub meshlet_lod: bool,
    /// Draw meshes that have clusters as virtual geometry (off: their coarse stand-ins).
    pub virtual_geometry: bool,
    /// Largest error of virtual geometry on the screen, in pixels.
    pub virtual_error: f32,
    /// Megabytes of GPU memory for clusters. What does not fit is drawn coarser.
    pub virtual_memory: u32,
    /// Sun shadows (shadow map around the camera).
    pub shadows: bool,
    /// How far from the camera shadows are drawn, meters.
    pub shadow_distance: f32,
    /// Shadow map resolution in pixels (square).
    pub shadow_size: u32,
    /// How many shadow maps share the shadow distance, 1 to 4: near ones cover less ground and are sharper. Each one draws
    /// its casters again. With more than one the distance can be far larger.
    pub shadow_cascades: u32,
    /// How many point / spot lights with `shadows = true` get a shadow map (the ones closest to the camera), 0 = off.
    pub light_shadows: u32,
    /// Resolution of each face of a light's cube shadow map, pixels.
    pub light_shadow_size: u32,
    /// How many shadowed lights re-render their maps per frame (round robin), 0 = all of them every frame.
    /// A light that is new to the set, moved or changed range is always re-rendered at once.
    pub light_shadow_updates: u32,
    /// Light shadow edges: 12 filtered taps on a rotated disk (soft) or 4 (cheaper, a little harder edge).
    pub light_shadow_soft: bool,
    /// Strength of sun light scattered by the fog, with shafts where the sun is shadowed (0 = off). Needs `fog` and
    /// sun shadows; 0.3 is a light haze, 1 strong god rays.
    pub volumetric_light: f32,
    /// Screen-space reflections, 0..1 (0 = off): glossy surfaces reflect what is on screen, traced through the previous
    /// frame and blended with the sky reflection by roughness.
    pub ssr: f32,
    /// How far, in metres, a reflection ray is traced before it falls back to the sky.
    pub ssr_distance: f32,
    /// Screen-space global illumination, 0..1 (0 = off): light bounced off nearby surfaces that are on screen (colour
    /// bleeding, darker creases), gathered from the previous frame like [`Self::ssr`].
    pub ssgi: f32,
    /// How far, in metres, a bounce ray looks for a surface.
    pub ssgi_distance: f32,
    /// Diffuse irradiance probes off screen (`None` = off). See [`GiProbes`].
    pub gi_probes: Option<GiProbes>,
    /// Pictures brighter than white on a monitor in HDR mode (`None` = off).
    pub hdr: Option<Hdr>,
    /// Clouds with volume (`None` = off).
    pub clouds: Option<Clouds>,
    /// Bounded local volumes. A nonempty layout replaces the single grid without changing its settings.
    pub gi_volumes: GiVolumes,
    /// Optional CPU-baked initial irradiance. A box without a matching source is traced normally.
    pub gi_bake: Option<crate::gi_bake::GiBake>,
    /// Light worked out ahead of time for what stands still (`None` = none). See [`crate::lightmap`].
    pub lightmap: Option<std::sync::Arc<crate::lightmap::Lightmap>>,
    /// Optional per-room background caches. Configured slots take precedence over `gi_bake`.
    pub gi_stream: Option<crate::gi_bake::GiStream>,
    /// Screen-space contact shadows from the sun, 0..1 (0 = off): the small shadows where objects touch the ground and
    /// each other, which the shadow map is too coarse for. Traced through the previous frame's depth.
    pub contact_shadows: f32,
    /// How far, in metres, a contact shadow ray looks for an occluder towards the sun.
    pub contact_shadow_length: f32,
    /// Ray traced reflections, 0..1 (0 = off): what a glossy surface shows is found in the scene itself, off screen too.
    /// Like every `rt_*` setting it does nothing on a device without ray queries ([`crate::World::ray_tracing`]), where
    /// [`Self::ssr`] and the other settings stay in force.
    pub rt_reflections: f32,
    /// Ray traced shadows of the sun and of the nearest lamps, soft by the size of the light.
    pub rt_shadows: bool,
    /// Ray traced ambient occlusion, 0..1 (0 = off).
    pub rt_ao: f32,
    /// How far, in metres, a surface still darkens another.
    pub rt_ao_distance: f32,
    /// Ray traced diffuse light bounced once off the scene, 0..1 (0 = off).
    pub rt_gi: f32,
    /// How far from the camera, in metres, the scene is in reach of rays.
    pub rt_distance: f32,
    /// Width of the sun in the sky, in degrees: how soft its traced shadows get.
    pub rt_sun_size: f32,
    /// Radius of point and spot lights for traced shadows, in metres.
    pub rt_light_size: f32,
    /// One ray for every four pixels instead of one per pixel.
    pub rt_half_resolution: bool,
    /// Height fog: how fast the fog thins out above [`Self::fog_height`], per metre (0 = the same fog at every height;
    /// 0.1 thins it to a third 10 m up). Low valleys stay misty, hilltops clear.
    pub fog_falloff: f32,
    /// The height (m) below which the fog has its full `fog(...)` strength.
    pub fog_height: f32,
    /// The wind over the scene, along x and z: how far it bends what gives way to it, per metre of height
    /// (`Material::wind` = 1).
    pub wind: crate::Vec2,
    /// How softly levels of detail swap: both are drawn, dithered, over this share of the distance where the next one
    /// begins (0 = a hard swap).
    pub lod_fade: f32,
    /// How many see-through surfaces over each pixel are put in the right order, on average (0 = whole objects are
    /// sorted by distance instead). Each takes 16 bytes per pixel.
    pub transparent_layers: u32,
    /// How many flat mirrors (`Material::mirror`) are drawn per frame, 0 to 4. Each draws the scene once more; mirrors in
    /// one plane share a picture, and the largest on the screen come first.
    pub mirrors: u32,
    /// Size of the picture in a mirror as a share of the 3D image, 0.1 to 1.
    pub mirror_resolution: f32,
    /// Megabytes of GPU memory for textures. Large ones are there only as fine as they are seen, and levels nobody needs
    /// go when the budget is full. 0 = every texture is always whole.
    pub texture_budget: u32,
    /// Characters that are small on the screen change their pose every second to fourth frame.
    pub animation_lod: bool,
    /// Shows one input of the lighting instead of the lit image (see [`DebugView`]).
    pub debug_view: DebugView,
    /// The graphics level the player chose (see [`RenderSettings::set_quality`]).
    pub(crate) quality: crate::quality::QualityState,
}

/// What the default surface shader outputs instead of the lit color: for finding why a surface looks wrong.
/// Built-in post effects and dithering are bypassed. Custom shaders may change the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DebugView {
    /// The lit image (default).
    #[default]
    Off,
    /// Base color times texture, unlit.
    Albedo,
    /// World-space normal after the normal map, mapped from -1..1 to 0..1.
    Normals,
    /// PBR roughness after the ORM map, as gray.
    Roughness,
    /// PBR metallic after the ORM map, as gray.
    Metallic,
    /// All the light reaching the surface on a white material: lights, shadows, ambient.
    Lighting,
    /// Where screen-space reflections hit (gray = strength), on a black background.
    Reflections,
    /// The diffuse light the irradiance probe grid gathered at the surface (see `gi_probes.rs`).
    Probes,
    /// Per-pixel overlap of point and spot light volumes after cluster selection, before shading or shadows.
    LightComplexity,
    /// X-ray view of the current level of detail's triangle edges. No optional polygon-mode feature needed.
    Wireframe,
    /// Add one contribution for each covered mesh layer before depth rejection, after material cutouts.
    Overdraw,
    /// Effective diffuse probe support, independent of how much light the probes found.
    ProbeCoverage,
    /// Every cluster of virtual geometry in a color of its own.
    Clusters,
    /// Virtual geometry by level of detail: from red (full detail) over green to blue (coarse).
    ClusterLevels,
}

impl DebugView {
    /// Every view in shader order (index = the value the shader reads), with its script name.
    pub const ALL: [(DebugView, &'static str); 14] = [
        (DebugView::Off, "off"),
        (DebugView::Albedo, "albedo"),
        (DebugView::Normals, "normals"),
        (DebugView::Roughness, "roughness"),
        (DebugView::Metallic, "metallic"),
        (DebugView::Lighting, "lighting"),
        (DebugView::Reflections, "reflections"),
        (DebugView::Probes, "probes"),
        (DebugView::LightComplexity, "light_complexity"),
        (DebugView::Wireframe, "wireframe"),
        (DebugView::Overdraw, "overdraw"),
        (DebugView::ProbeCoverage, "probe_coverage"),
        (DebugView::Clusters, "clusters"),
        (DebugView::ClusterLevels, "cluster_levels"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(v, _)| *v == self).map_or("off", |(_, n)| n)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(v, _)| *v)
    }

    /// The value the surface shader reads (`frame.ibl.w`).
    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|(v, _)| *v == self).unwrap_or(0) as u32
    }
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            height: None,
            scale: 1.0,
            viewport: None,
            dynamic_resolution: None,
            upscale: Upscale::Linear,
            sharpness: 0.5,
            filter: TextureFilter::Linear,
            shader: None,
            post: Vec::new(),
            postfx: PostProcessing::default(),
            msaa: 4,
            meshlet_lod: false,
            virtual_geometry: true,
            virtual_error: 1.0,
            virtual_memory: 512,
            shadows: true,
            shadow_distance: 40.0,
            shadow_size: 2048,
            shadow_cascades: 1,
            light_shadows: 32,
            light_shadow_size: 512,
            light_shadow_updates: 0,
            light_shadow_soft: true,
            volumetric_light: 0.0,
            ssr: 0.0,
            ssr_distance: 30.0,
            ssgi: 0.0,
            ssgi_distance: 3.0,
            gi_probes: None,
            hdr: None,
            clouds: None,
            gi_volumes: GiVolumes::default(),
            gi_bake: None,
            lightmap: None,
            gi_stream: None,
            contact_shadows: 0.0,
            contact_shadow_length: 0.4,
            rt_reflections: 0.0,
            rt_shadows: false,
            rt_ao: 0.0,
            rt_ao_distance: 1.5,
            rt_gi: 0.0,
            rt_distance: 100.0,
            rt_sun_size: 1.0,
            rt_light_size: 0.05,
            rt_half_resolution: true,
            fog_falloff: 0.0,
            fog_height: 0.0,
            wind: crate::Vec2::new(0.16, 0.07),
            lod_fade: 0.1,
            texture_budget: 1024,
            animation_lod: true,
            transparent_layers: 0,
            mirrors: 2,
            mirror_resolution: 0.5,
            debug_view: DebugView::Off,
            quality: Default::default(),
        }
    }
}

impl RenderSettings {
    /// Temporal upscaling ratio: the same value as [`Self::scale`] when it lies in 0.5..1, the range where TAA
    /// reconstructs a smaller frame instead of stretching it. Outside that range the alias reports the nearest bound.
    pub fn render_scale(&self) -> f32 {
        self.scale.clamp(0.5, 1.0)
    }

    /// Sets [`Self::scale`] from the temporal upscaling knob, clamped to 0.5..1.
    pub fn set_render_scale(&mut self, scale: f32) {
        if scale.is_finite() {
            self.scale = scale.clamp(0.5, 1.0);
        }
    }

    /// Internal render size for an output of `width` x `height`.
    pub fn internal_size(&self, width: u32, height: u32) -> (u32, u32) {
        self.internal_size_at(width, height, self.scale)
    }

    /// [`Self::internal_size`] with another scale (dynamic resolution).
    pub fn internal_size_at(&self, width: u32, height: u32, scale: f32) -> (u32, u32) {
        let (w, h) = (width.max(1) as f32, height.max(1) as f32);
        let (iw, ih) = match self.height {
            Some(ph) => {
                let ih = (ph as f32).min(h).max(1.0);
                (w * ih / h, ih)
            }
            None => {
                let s = scale.clamp(0.05, 2.0);
                (w * s, h * s)
            }
        };
        ((iw.round() as u32).max(1), (ih.round() as u32).max(1))
    }
}

// ── Built-in post-processing effects ─────────────────────────────────────────

/// Tonemapping operator: maps the HDR scene (values above 1) into the displayable range.
///
/// The pass runs after exposure (color grading) and before the sRGB encode of the final target, so
/// a curve here sees the exposed linear image. `Off` stays the default: an existing project keeps
/// its current clipped look until it opts in, while a new project should set
/// `graphics.tonemap = "aces"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tonemap {
    /// No tonemapping: values above 1 are clipped (default, unchanged look of existing games).
    #[default]
    Off,
    /// ACES: the fitted RRT + ODT curve (Hill) with the ACEScg input and output matrices.
    /// Cinematic contrast and a smooth roll-off into white; the recommended curve for a lit scene.
    Aces,
    /// Reinhard — simple, gentle.
    Reinhard,
    /// Hejl-Burgess-Dawson filmic.
    Hejl,
}

/// Bloom settings.
///
/// The renderer thresholds and downsamples to half resolution, blurs there (two separable passes on
/// the desktop profile, one diagonal pass on the downlevel profile) and composites at full
/// resolution, so a wide radius costs a half-res pass instead of a full-res wide kernel.
#[derive(Clone, Debug, PartialEq)]
pub struct Bloom {
    /// Brightness where bloom starts: the middle of the soft-knee ramp
    /// `[threshold - knee, threshold + knee]` (linear; the HDR scene can go above 1).
    pub threshold: f32,
    /// Soft knee width for smooth threshold transition (0 = hard cutoff).
    pub knee: f32,
    /// Bloom intensity multiplier in the composite.
    pub strength: f32,
    /// Blur radius in full-resolution pixels (larger = softer, wider bloom). The blur runs at half
    /// resolution, so its kernel uses `radius * 0.5` texels.
    pub radius: f32,
}

impl Default for Bloom {
    fn default() -> Self {
        Self { threshold: 0.8, knee: 0.2, strength: 0.4, radius: 8.0 }
    }
}

/// Screen-space ambient occlusion settings.
///
/// AO is computed at half resolution from the scene depth buffer, then upsampled bilinearly with a
/// depth-aware (bilateral) weight and multiplied into the image.
#[derive(Clone, Debug, PartialEq)]
pub struct Ssao {
    /// Sampling radius in world units.
    pub radius: f32,
    /// Number of hemisphere samples (1–64, more = higher quality). The downlevel profile clamps this
    /// to 8 and logs why.
    pub samples: u32,
    /// Effect strength (0–2).
    pub strength: f32,
    /// Depth bias in meters against self-occlusion on flat surfaces.
    pub bias: f32,
}

impl Default for Ssao {
    fn default() -> Self {
        Self { radius: 0.5, samples: 16, strength: 1.0, bias: 0.05 }
    }
}

/// Motion blur settings.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionBlur {
    /// Fraction of the frame time the "shutter" is open (1 = blur over the whole camera motion).
    pub strength: f32,
    /// Number of blur samples (1–32).
    pub samples: u32,
}

impl Default for MotionBlur {
    fn default() -> Self {
        Self { strength: 1.0, samples: 8 }
    }
}

/// Depth of field settings.
#[derive(Clone, Debug, PartialEq)]
pub struct DepthOfField {
    /// Focus distance in world units.
    pub focus: f32,
    /// Aperture / blur strength.
    pub aperture: f32,
    /// Focal range (distance over which everything is in focus).
    pub focal_range: f32,
    /// Bokeh blur samples.
    pub samples: u32,
}

impl Default for DepthOfField {
    fn default() -> Self {
        Self { focus: 10.0, aperture: 2.0, focal_range: 3.0, samples: 16 }
    }
}

/// Color grading settings (simple color correction without LUT).
#[derive(Clone, Debug, PartialEq)]
pub struct ColorGrading {
    /// Exposure multiplier (1 = normal, >1 brighter).
    pub exposure: f32,
    /// Contrast multiplier (1 = normal).
    pub contrast: f32,
    /// Saturation multiplier (0 = grayscale, 1 = normal, >1 = vivid).
    pub saturation: f32,
    /// Temperature shift (-1 warm → +1 cool).
    pub temperature: f32,
    /// Tint shift (-1 green → +1 magenta).
    pub tint: f32,
    /// Lift/gamma/gain shadows/midtones/highlights.
    pub lift: [f32; 3],
    pub gamma: [f32; 3],
    pub gain: [f32; 3],
}

impl Default for ColorGrading {
    fn default() -> Self {
        Self { exposure: 1.0, contrast: 1.0, saturation: 1.0, temperature: 0.0, tint: 0.0, lift: [0.0; 3], gamma: [1.0; 3], gain: [1.0; 3] }
    }
}

/// Vignette settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Vignette {
    /// Vignette intensity (0–1).
    pub strength: f32,
    /// Inner radius where the vignette starts (0–1).
    pub inner: f32,
    /// Outer radius where it reaches full darkness (0–1).
    pub outer: f32,
    /// Color the edges fade to (usually black).
    pub color: crate::Color,
}

impl Default for Vignette {
    fn default() -> Self {
        Self { strength: 0.5, inner: 0.3, outer: 0.85, color: crate::Color::BLACK }
    }
}

/// Film grain settings.
#[derive(Clone, Debug, PartialEq)]
pub struct FilmGrain {
    /// Grain intensity (0–1).
    pub strength: f32,
    /// Grain size in pixels (1 = fine, 4 = coarse).
    pub size: f32,
}

impl Default for FilmGrain {
    fn default() -> Self {
        Self { strength: 0.05, size: 2.0 }
    }
}

/// Chromatic aberration settings.
#[derive(Clone, Debug, PartialEq)]
pub struct ChromaticAberration {
    /// Aberration amount in pixels.
    pub amount: f32,
    /// true = split outward from the screen center, false = horizontal split.
    pub radial: bool,
}

impl Default for ChromaticAberration {
    fn default() -> Self {
        Self { amount: 2.0, radial: true }
    }
}

/// Automatic exposure ("eye adaptation") settings.
///
/// The renderer meters the frame on the GPU as the geometric mean of its luminance (`exposure.wgsl`: 16 x 16
/// stratified taps, mean of log2), adapts the EV on the CPU at the speeds below and multiplies the linear scene by
/// `2^EV` before tonemapping. Off by default: with no settings the image is exactly as the lights made it.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoExposure {
    /// Darkest exposure the meter may reach, EV (stops from the metered target). A night scene cannot go below it.
    pub min_ev: f32,
    /// Brightest exposure the meter may reach, EV.
    pub max_ev: f32,
    /// How fast the exposure follows a brighter frame, EV per second.
    pub speed_up: f32,
    /// How fast it follows a darker frame, EV per second (usually slower, so a bright flash does not darken everything).
    pub speed_down: f32,
    /// Manual offset in stops added to the metered exposure (a positive value brightens the whole game).
    pub compensation: f32,
}

impl Default for AutoExposure {
    fn default() -> Self {
        Self { min_ev: -4.0, max_ev: 4.0, speed_up: 2.0, speed_down: 0.5, compensation: 0.0 }
    }
}

impl AutoExposure {
    /// Linear luminance an 18 % grey card reflects: the average the meter tries to expose to.
    pub const MIDDLE_GREY: f32 = 0.18;
    /// Largest |EV| the shader multiplier may reach. `2^20` saturates any HDR image the lights can make and keeps
    /// `2^EV` finite even for absurd settings.
    const MAX_EV_MAGNITUDE: f32 = 20.0;

    /// Exposure the meter asks for, given the mean of log2 luminance of the frame (the geometric mean luminance).
    /// A NaN (no measurement) falls back to the manual compensation; the result is clamped to `min_ev..max_ev`.
    pub fn target_ev(&self, average_log2_luminance: f32) -> f32 {
        let (lo, hi) = self.range();
        let compensation = if self.compensation.is_finite() { self.compensation } else { 0.0 };
        let raw = if average_log2_luminance.is_nan() {
            compensation
        } else {
            // `2^EV` turns the metered average into middle grey: a frame brighter than 0.18 gets a negative EV.
            Self::MIDDLE_GREY.log2() - average_log2_luminance + compensation
        };
        // `clamp` maps both infinities to the range; a NaN (a broken setting) falls back to no adaptation.
        if raw.is_nan() { compensation.clamp(lo, hi) } else { raw.clamp(lo, hi) }
    }

    /// Moves `ev` toward `target_ev` over `dt` seconds: at most `speed_up` EV/s when brightening and `speed_down`
    /// EV/s when darkening. A non-finite or negative `dt` changes nothing, so a paused frame cannot jump.
    pub fn adapt(&self, ev: f32, target_ev: f32, dt: f32) -> f32 {
        let (lo, hi) = self.range();
        if !ev.is_finite() {
            return if target_ev.is_finite() { target_ev.clamp(lo, hi) } else { 0.0 };
        }
        if !dt.is_finite() || dt <= 0.0 || !target_ev.is_finite() {
            return ev.clamp(lo, hi);
        }
        let rate = if target_ev > ev { self.speed_up.max(0.0) } else { self.speed_down.max(0.0) };
        let step = (target_ev - ev).clamp(-rate * dt, rate * dt);
        (ev + step).clamp(lo, hi)
    }

    /// Linear multiplier of an exposure value: `2^EV`, clamped to a finite range.
    pub fn multiplier(ev: f32) -> f32 {
        ev.clamp(-Self::MAX_EV_MAGNITUDE, Self::MAX_EV_MAGNITUDE).exp2()
    }

    /// `(min_ev, max_ev)` in ascending order, so a game that swaps them still gets a usable range.
    fn range(&self) -> (f32, f32) {
        let lo = if self.min_ev.is_finite() { self.min_ev } else { -Self::MAX_EV_MAGNITUDE };
        let hi = if self.max_ev.is_finite() { self.max_ev } else { Self::MAX_EV_MAGNITUDE };
        if lo <= hi { (lo, hi) } else { (hi, lo) }
    }
}

/// A color table (LUT): the look an artist made in an image editor or a grading tool, applied after tonemapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lut {
    /// A strip of N slices of N x N pixels (`.cube` files are loaded as one). `None` = no table.
    pub texture: Option<crate::TextureId>,
    /// 0 = no effect, 1 = the table's colors.
    pub strength: f32,
}

impl Default for Lut {
    fn default() -> Self {
        Self { texture: None, strength: 1.0 }
    }
}

/// Lens flare settings: ghosts and a ring that bright spots leave in a camera lens.
#[derive(Clone, Debug, PartialEq)]
pub struct LensFlare {
    /// Brightness of the flare.
    pub strength: f32,
    /// Brightness where it starts (linear; the HDR scene can go above 1).
    pub threshold: f32,
    /// Number of ghosts (0 to 12).
    pub ghosts: u32,
    /// Distance between the ghosts, as a part of the way to the middle of the screen.
    pub spacing: f32,
    /// Radius of the ring as a part of the screen height (0 = no ring).
    pub halo: f32,
    /// How far the colors split (0 = not).
    pub dispersion: f32,
    /// Color of the glass coating.
    pub tint: crate::Color,
}

impl Default for LensFlare {
    fn default() -> Self {
        Self { strength: 0.15, threshold: 2.0, ghosts: 5, spacing: 0.35, halo: 0.45, dispersion: 1.0, tint: crate::Color::WHITE }
    }
}

/// Lets the renderer lower the internal resolution while the GPU is too slow and raise it again when it has time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicResolution {
    /// Frames per second to hold.
    pub fps: f32,
    /// Lowest part of [`RenderSettings::scale`] it may go to.
    pub min: f32,
    /// Highest part.
    pub max: f32,
}

impl Default for DynamicResolution {
    fn default() -> Self {
        Self { fps: 60.0, min: 0.5, max: 1.0 }
    }
}

impl DynamicResolution {
    /// Steps of the scale: a new size means new images on the GPU, so it does not follow every millisecond.
    const STEP: f32 = 0.05;

    /// The next scale after frames that took `gpu_ms` at `scale`. The cost follows the number of pixels.
    pub fn next(&self, scale: f32, gpu_ms: f32) -> f32 {
        let (min, max) = (self.min.clamp(0.1, 1.0), self.max.clamp(0.1, 2.0));
        let (min, max) = (min.min(max), max.max(min));
        let budget = 1000.0 / self.fps.max(1.0);
        if !gpu_ms.is_finite() || gpu_ms <= 0.0 {
            return scale.clamp(min, max);
        }
        // Aim at 85% of the budget and leave everything between 70% and 95% alone, so it does not swing.
        let load = gpu_ms / budget;
        if (0.7..=0.95).contains(&load) {
            return scale.clamp(min, max);
        }
        let wanted = scale * (0.85 / load).sqrt().clamp(0.7, 1.15);
        ((wanted / Self::STEP).floor() * Self::STEP).clamp(min, max)
    }
}

/// All built-in post-processing effects. Effects run in this order:
/// TAA → SSAO → Motion blur → DoF → Lens flare → Bloom → Auto exposure → Color grading → Tonemap → LUT → FXAA →
/// Chromatic aberration → Film grain → Vignette.
#[derive(Clone, Debug, PartialEq)]
pub struct PostProcessing {
    pub tonemap: Tonemap,
    pub bloom: Option<Bloom>,
    /// Automatic exposure: meters the frame and scales it before color grading and tonemapping.
    pub auto_exposure: Option<AutoExposure>,
    pub ssao: Option<Ssao>,
    pub motion_blur: Option<MotionBlur>,
    pub dof: Option<DepthOfField>,
    pub color_grading: Option<ColorGrading>,
    pub fxaa: bool,
    /// Dither the final 8-bit image by one display step so smooth gradients do not band. On by default; a pixel-art
    /// game that wants exact palette colours turns it off.
    pub dither: bool,
    /// Temporal antialiasing: jitters the scene by a sub-pixel offset each frame and blends it with a
    /// reprojected, neighbourhood-clamped history (velocity from the depth buffer). Steadier edges and
    /// thin lines over several frames; a camera cut starts over.
    pub taa: bool,
    pub chromatic_aberration: Option<ChromaticAberration>,
    pub film_grain: Option<FilmGrain>,
    pub vignette: Option<Vignette>,
    pub lut: Option<Lut>,
    pub lens_flare: Option<LensFlare>,
}

impl Default for PostProcessing {
    /// Every effect off, dithering on.
    fn default() -> Self {
        Self {
            tonemap: Tonemap::default(),
            bloom: None,
            auto_exposure: None,
            ssao: None,
            motion_blur: None,
            dof: None,
            color_grading: None,
            fxaa: false,
            dither: true,
            taa: false,
            chromatic_aberration: None,
            film_grain: None,
            vignette: None,
            lut: None,
            lens_flare: None,
        }
    }
}

/// Parameter values of one built-in effect: `struct Params` field name -> numbers.
pub type PostFxParams = Vec<(&'static str, Vec<f32>)>;

impl PostProcessing {
    /// Enabled built-in effects in the order they run, each with its shader parameter values
    /// (`struct Params` field name -> numbers). The renderer runs exactly this list.
    pub fn passes(&self) -> Vec<(PostFxKind, PostFxParams)> {
        let mut out = Vec::new();
        if self.taa {
            // The renderer sets 1 for the first frame of a history.
            out.push((PostFxKind::Taa, vec![("blend", vec![0.1])]));
        }
        if let Some(s) = &self.ssao {
            out.push((
                PostFxKind::Ssao,
                vec![
                    ("radius", vec![s.radius]),
                    ("samples", vec![s.samples as f32]),
                    ("strength", vec![s.strength]),
                    ("bias", vec![s.bias]),
                ],
            ));
        }
        if let Some(m) = &self.motion_blur {
            out.push((PostFxKind::MotionBlur, vec![("strength", vec![m.strength]), ("samples", vec![m.samples as f32])]));
        }
        if let Some(d) = &self.dof {
            out.push((
                PostFxKind::Dof,
                vec![
                    ("focus", vec![d.focus]),
                    ("aperture", vec![d.aperture]),
                    ("focal_range", vec![d.focal_range]),
                    ("samples", vec![d.samples as f32]),
                ],
            ));
        }
        if let Some(f) = self.lens_flare.as_ref().filter(|f| f.strength > 0.0) {
            out.push((
                PostFxKind::LensFlare,
                vec![
                    ("strength", vec![f.strength]),
                    ("threshold", vec![f.threshold]),
                    ("ghosts", vec![f.ghosts as f32]),
                    ("spacing", vec![f.spacing]),
                    ("halo", vec![f.halo]),
                    ("dispersion", vec![f.dispersion]),
                    ("tint", f.tint.to_linear()[..3].to_vec()),
                ],
            ));
        }
        if let Some(b) = &self.bloom {
            out.push((
                PostFxKind::Bloom,
                vec![("threshold", vec![b.threshold]), ("knee", vec![b.knee]), ("strength", vec![b.strength]), ("radius", vec![b.radius])],
            ));
        }
        if self.auto_exposure.is_some() {
            // The multiplier lives in the frame block (`frame.fog_height.z`): the renderer adapts it on the CPU.
            out.push((PostFxKind::AutoExposure, Vec::new()));
        }
        if let Some(c) = &self.color_grading {
            out.push((
                PostFxKind::ColorGrade,
                vec![
                    ("exposure", vec![c.exposure]),
                    ("contrast", vec![c.contrast]),
                    ("saturation", vec![c.saturation]),
                    ("temperature", vec![c.temperature]),
                    ("tint", vec![c.tint]),
                    ("lift", c.lift.to_vec()),
                    ("gamma", c.gamma.to_vec()),
                    ("gain", c.gain.to_vec()),
                ],
            ));
        }
        let mode = match self.tonemap {
            Tonemap::Off => None,
            Tonemap::Aces => Some(0.0),
            Tonemap::Reinhard => Some(1.0),
            Tonemap::Hejl => Some(2.0),
        };
        if let Some(mode) = mode {
            out.push((PostFxKind::Tonemap, vec![("mode", vec![mode])]));
        }
        if let Some(l) = self.lut.as_ref().filter(|l| l.texture.is_some() && l.strength > 0.0) {
            out.push((PostFxKind::Lut, vec![("strength", vec![l.strength.min(1.0)])]));
        }
        if self.fxaa {
            out.push((PostFxKind::Fxaa, Vec::new()));
        }
        if let Some(c) = &self.chromatic_aberration {
            out.push((
                PostFxKind::ChromaticAberration,
                vec![("amount", vec![c.amount]), ("radial", vec![if c.radial { 1.0 } else { 0.0 }])],
            ));
        }
        if let Some(f) = &self.film_grain {
            out.push((PostFxKind::FilmGrain, vec![("strength", vec![f.strength]), ("size", vec![f.size])]));
        }
        if let Some(v) = &self.vignette {
            out.push((
                PostFxKind::Vignette,
                vec![
                    ("strength", vec![v.strength]),
                    ("inner", vec![v.inner]),
                    ("outer", vec![v.outer]),
                    ("color", v.color.to_linear()[..3].to_vec()),
                ],
            ));
        }
        out
    }

    /// True when at least one built-in effect is enabled.
    pub fn is_active(&self) -> bool {
        !self.passes().is_empty()
    }
}
