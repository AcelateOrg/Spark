//! The frame's render passes as data: an ordered graph of passes, each with the resources it reads and writes.
//!
//! The renderer used to wire the frame by hand in three files: the sun cascade passes, the light shadow cubes and the
//! scene color pass in 'scene.rs' / 'lighting.rs', then the post chain in 'post.rs'. This module makes the order data:
//!
//! 1. [FrameGraph::scene] declares the 3D passes of the frame in the order they run (sun shadows, light cubes, scene
//!    color, depth resolve, occlusion record, 2D "scene" layer).
//! 2. [FrameGraph::extend_post] appends one pass per post stage, so the whole frame - 3D and post - is one list.
//! 3. [FrameGraph::validate] proves every pass reads a resource an earlier pass wrote (or an external image), and
//!    [FrameGraph::lifetimes] reports the live range of every transient image: first pass that writes it, last pass
//!    that reads it.
//!
//! Execution follows the list: scene.rs and post.rs iterate it, so a pass can be added, disabled or reordered here
//! (or through Renderer::set_pass_enabled / Renderer::insert_copy_after) without editing the three files.
//!
//! Per-pass GPU timings are behind a debug flag (SPARK_PASS_TIMINGS=1 or Renderer::set_pass_timings) and use the
//! timestamp queries the device profile already asks for (see limits.rs).

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use spark_core::shader::PostFxKind;

use crate::post::{Stage, StageEntry, TexRef};
use crate::renderer::*;
use crate::resources::ShaderRef;
use crate::stats::{FrameStats, MAX_PASS_TIMINGS, PassTiming};

/// An image or buffer a pass reads or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Resource {
    /// The sun cascade map (all cascades).
    SunShadow,
    /// The point / spot light shadow cube array.
    LightShadow,
    /// The light the clouds let through.
    CloudShadow,
    /// What rays found for the solid scene.
    Traced,
    /// The multisampled scene depth (only when MSAA is on). Made with the scene target: an input, never a pass output.
    MsaaDepth,
    /// The single-sample scene depth the post chain and culling phase 2 read.
    SceneDepth,
    /// Previous color, depth and optional reactive mask; a reset bypasses them all at resolve time.
    TemporalHistory,
    /// The single-sample scene color image.
    SceneColor,
    /// This frame's opaque scene copy for refraction and the temporal transparency mask.
    Transmission,
    /// One post target pool slot (intermediate image of the post chain).
    PostImage(usize),
    /// The previous frame's depth reduced to the Hi-Z pyramid (written by the occlusion record pass).
    OcclusionPyramid,
    /// The window / screenshot target.
    Output,
}

impl Resource {
    /// Images that exist before the first pass (made with the scene target or opened by the frame).
    fn is_external(self) -> bool {
        matches!(self, Self::MsaaDepth | Self::Output | Self::TemporalHistory)
    }
}

impl std::fmt::Display for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SunShadow => write!(f, "sun shadow map"),
            Self::LightShadow => write!(f, "light shadow cubes"),
            Self::CloudShadow => write!(f, "cloud shadow map"),
            Self::Traced => write!(f, "traced light"),
            Self::MsaaDepth => write!(f, "msaa depth"),
            Self::SceneDepth => write!(f, "scene depth"),
            Self::TemporalHistory => write!(f, "previous temporal color and depth"),
            Self::SceneColor => write!(f, "scene color"),
            Self::Transmission => write!(f, "transmission color"),
            Self::PostImage(slot) => write!(f, "post image {slot}"),
            Self::OcclusionPyramid => write!(f, "occlusion pyramid"),
            Self::Output => write!(f, "output"),
        }
    }
}

/// A 3D / scene-phase pass executed by `scene.rs`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ScenePassKind {
    /// Compute: every view chooses its clusters of virtual geometry.
    VirtualSelect,
    /// One depth-only pass per sun cascade.
    SunShadow,
    /// Six depth-only passes per light shadow cube.
    LightShadow,
    /// The light the clouds let through, seen from above.
    CloudShadow,
    /// Marches through the clouds and lays them over the solid scene.
    Clouds,
    /// Shoots rays from the solid scene and smooths what they find, for the color pass to read.
    Rays(crate::raytrace::Step),
    /// The main 3D color pass (sky, opaque, transparent).
    SceneColor,
    /// Copies the opaque scene color into the transmission image and builds its mip chain.
    Transmission,
    /// The transparent part of the 3D color pass (blended objects, glass refracting the opaque copy).
    SceneTransparent,
    /// Sorts the see-through layers of every pixel and lays them over the scene.
    Layers,
    /// Resolves the MSAA depth into the single-sample depth the post chain and culling read.
    DepthResolve,
    /// Records this frame's depth for the next frame's culling phase 2.
    OcclusionRecord,
    /// The 2D "scene" canvas layer over the scene image (no temporal antialiasing).
    SceneLayer,
}

/// A full-screen post-processing pass executed by `post.rs`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PostPassKind(pub(crate) Stage);

/// Typed union of scene-phase and post-phase passes in a [`FrameGraph`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum PassKind {
    Scene(ScenePassKind),
    Post(PostPassKind),
}

/// One pass of the frame: a name (stable, unique within a frame) and the images it needs and leaves behind.
#[derive(Clone, Debug)]
pub(crate) struct Pass {
    /// Stable name: the tests compare the executed order against it, and debug toggles address it.
    pub(crate) name: &'static str,
    pub(crate) kind: PassKind,
    pub(crate) inputs: Vec<Resource>,
    pub(crate) outputs: Vec<Resource>,
}

impl Pass {
    pub(crate) fn new(name: &'static str, kind: PassKind, inputs: Vec<Resource>, outputs: Vec<Resource>) -> Self {
        Self { name, kind, inputs, outputs }
    }
}

/// The frame facts that decide which 3D passes exist. scene.rs collects them; they are plain booleans so the graph
/// can be tested without a GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScenePasses {
    /// The sun shadow map exists and casts this frame.
    pub(crate) shadows: bool,
    /// At least one point / spot light cube is rendered this frame.
    pub(crate) light_shadows: bool,
    /// The scene target is multisampled.
    pub(crate) msaa: bool,
    /// Something reads the single-sample depth (post, depth-based effects) or culling does.
    pub(crate) depth_wanted: bool,
    /// Temporal antialiasing runs: the 2D scene layer is drawn after the resolve, inside post.
    pub(crate) taa: bool,
    /// Culling phase 2 records this frame's depth.
    pub(crate) occlusion: bool,
    /// Copy the opaque scene before the transparent phase for glass or temporal antialiasing.
    pub(crate) transmission: bool,
    /// See-through surfaces are kept as layers and put together after them. Needs `transmission`.
    pub(crate) layers: bool,
    /// Something is drawn from clusters.
    pub(crate) virtual_geometry: bool,
    /// Clouds darken the ground.
    pub(crate) cloud_shadow: bool,
    /// The camera sees the clouds. The color pass splits for them like for glass.
    pub(crate) clouds: bool,
    /// What rays look for.
    pub(crate) rays: crate::raytrace::Wanted,
}

/// Which pass first wrote a resource and which pass read it last (its live range in the frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiveRange {
    pub(crate) resource: Resource,
    /// Index of the pass that made the resource.
    pub(crate) first_write: usize,
    /// Index of the last pass that reads it; None when no pass reads it (the output image is written for the user).
    pub(crate) last_read: Option<usize>,
}

/// Why a graph cannot run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GraphError {
    /// A pass reads an image no earlier pass writes.
    MissingInput { pass: &'static str, index: usize, resource: Resource },
    /// insert_after / set_pass_enabled named a pass the graph does not have.
    #[allow(dead_code)]
    UnknownPass { name: String },
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingInput { pass, index, resource } => {
                write!(f, "pass {index} ({pass}) reads the {resource}, which no earlier pass writes")
            }
            Self::UnknownPass { name } => write!(f, "the pass graph has no pass named {name}"),
        }
    }
}

/// The ordered passes of one frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameGraph {
    passes: Vec<Pass>,
}

impl FrameGraph {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Declares the 3D passes of the frame, in the order they run today.
    pub(crate) fn scene(facts: ScenePasses) -> Self {
        let mut g = Self::new();
        if facts.virtual_geometry {
            g.push(Pass::new("virtual_geometry", PassKind::Scene(ScenePassKind::VirtualSelect), Vec::new(), Vec::new()));
        }
        if facts.shadows {
            g.push(Pass::new("sun_shadow", PassKind::Scene(ScenePassKind::SunShadow), Vec::new(), vec![Resource::SunShadow]));
        }
        if facts.light_shadows {
            g.push(Pass::new("light_shadow", PassKind::Scene(ScenePassKind::LightShadow), Vec::new(), vec![Resource::LightShadow]));
        }
        if facts.cloud_shadow {
            g.push(Pass::new("cloud_shadow", PassKind::Scene(ScenePassKind::CloudShadow), Vec::new(), vec![Resource::CloudShadow]));
        }
        if facts.rays.any() {
            use crate::raytrace::Step;
            let steps = [
                ("ray_surfaces", Step::Surface, true),
                ("ray_scene", Step::Scene, true),
                ("ray_shadows", Step::Shadows, facts.rays.shadows),
                ("ray_reflections", Step::Reflections, facts.rays.reflections),
                ("ray_light", Step::Light, facts.rays.light),
                ("ray_smoothing", Step::Smooth, true),
            ];
            for (name, step, _) in steps.into_iter().filter(|s| s.2) {
                let inputs = if facts.cloud_shadow { vec![Resource::CloudShadow] } else { Vec::new() };
                let inputs = if step == Step::Surface { inputs } else { [inputs, vec![Resource::Traced]].concat() };
                g.push(Pass::new(name, PassKind::Scene(ScenePassKind::Rays(step)), inputs, vec![Resource::Traced]));
            }
        }
        let mut inputs = Vec::new();
        if facts.rays.any() {
            inputs.push(Resource::Traced);
        }
        if facts.cloud_shadow {
            inputs.push(Resource::CloudShadow);
        }
        if facts.shadows {
            inputs.push(Resource::SunShadow);
        }
        if facts.light_shadows {
            inputs.push(Resource::LightShadow);
        }
        // The color pass writes the scene image; without MSAA it also writes the single-sample depth the post chain
        // and culling read. With MSAA it writes the multisampled depth, and the depth resolve pass makes the
        // single-sample one.
        let mut outputs = vec![Resource::SceneColor];
        outputs.push(if facts.msaa { Resource::MsaaDepth } else { Resource::SceneDepth });
        g.push(Pass::new("scene", PassKind::Scene(ScenePassKind::SceneColor), inputs, outputs));
        let depth = if facts.msaa { Resource::MsaaDepth } else { Resource::SceneDepth };
        if facts.clouds {
            g.push(Pass::new(
                "clouds",
                PassKind::Scene(ScenePassKind::Clouds),
                vec![Resource::SceneColor, depth],
                vec![Resource::SceneColor],
            ));
        }
        // Glass refracts the opaque scene: the color pass splits, and this copy (plus its mip chain) runs after the
        // opaque objects, before any blended pixel is composited over the image.
        if facts.transmission {
            g.push(Pass::new(
                "transmission",
                PassKind::Scene(ScenePassKind::Transmission),
                vec![Resource::SceneColor],
                vec![Resource::Transmission],
            ));
        }
        if facts.transmission || facts.clouds {
            let mut inputs = vec![Resource::SceneColor, depth];
            if facts.transmission {
                inputs.push(Resource::Transmission);
            }
            g.push(Pass::new(
                "scene_transparent",
                PassKind::Scene(ScenePassKind::SceneTransparent),
                inputs,
                vec![Resource::SceneColor, depth],
            ));
            if facts.layers {
                g.push(Pass::new(
                    "transparent_layers",
                    PassKind::Scene(ScenePassKind::Layers),
                    vec![Resource::SceneColor],
                    vec![Resource::SceneColor],
                ));
            }
        }
        if facts.msaa && facts.depth_wanted {
            g.push(Pass::new(
                "depth_resolve",
                PassKind::Scene(ScenePassKind::DepthResolve),
                vec![Resource::MsaaDepth],
                vec![Resource::SceneDepth],
            ));
        }
        if facts.occlusion {
            g.push(Pass::new(
                "occlusion",
                PassKind::Scene(ScenePassKind::OcclusionRecord),
                vec![Resource::SceneDepth],
                vec![Resource::OcclusionPyramid],
            ));
        }
        if !facts.taa {
            g.push(Pass::new(
                "scene_layer",
                PassKind::Scene(ScenePassKind::SceneLayer),
                vec![Resource::SceneColor],
                vec![Resource::SceneColor],
            ));
        }
        g
    }

    /// Appends one pass per post stage, in the plan's order, with that stage's declared images.
    pub(crate) fn extend_post(&mut self, stages: &[Stage]) {
        for stage in stages {
            let mut inputs = vec![stage_resource(stage.input)];
            if stage.entry == StageEntry::Velocity {
                inputs.push(Resource::SceneDepth);
            } else if stage.shader == ShaderRef::Fx(PostFxKind::Taa) && stage.entry == StageEntry::Spark {
                inputs.push(Resource::TemporalHistory);
                inputs.push(Resource::SceneDepth); // recorded together with this resolve for the next frame
                if self.passes.iter().any(|pass| pass.outputs.contains(&Resource::Transmission)) {
                    inputs.push(Resource::Transmission);
                }
            }
            if let Some(aux) = stage.aux_view {
                let aux = stage_resource(aux);
                if !inputs.contains(&aux) {
                    inputs.push(aux);
                }
            }
            self.push(Pass::new(stage_pass_name(stage), PassKind::Post(PostPassKind(*stage)), inputs, vec![stage_resource(stage.output)]));
        }
    }

    pub(crate) fn push(&mut self, pass: Pass) {
        self.passes.push(pass);
    }

    pub(crate) fn len(&self) -> usize {
        self.passes.len()
    }

    /// Returns all scene-phase passes with their graph indices (compile-time typed as [`ScenePassKind`]).
    pub(crate) fn scene_passes(&self) -> Vec<(usize, &'static str, ScenePassKind)> {
        self.passes
            .iter()
            .enumerate()
            .filter_map(|(i, p)| match p.kind {
                PassKind::Scene(kind) => Some((i, p.name, kind)),
                PassKind::Post(_) => None,
            })
            .collect()
    }

    /// Returns all post-phase passes from `first` onward with their graph indices (compile-time typed as [`PostPassKind`]).
    pub(crate) fn post_passes(&self, first: usize) -> Vec<(usize, &'static str, PostPassKind)> {
        self.passes
            .iter()
            .enumerate()
            .skip(first)
            .filter_map(|(i, p)| match p.kind {
                PassKind::Post(post) => Some((i, p.name, post)),
                PassKind::Scene(_) => None,
            })
            .collect()
    }

    /// The declared order as names (what the tests compare the executed order against, and what a debug build
    /// re-checks against the executed order every frame).
    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.passes.iter().map(|p| p.name).collect()
    }

    /// Where the post stages start: the index of the first [PassKind::Post], or the length when the frame declares
    /// no post pass yet. `draw_post` appends its tail there, and a second post draw of the same frame (the capture
    /// path) rewinds to it first so the tail is never declared twice.
    pub(crate) fn first_post(&self) -> usize {
        self.passes.iter().position(|pass| matches!(pass.kind, PassKind::Post(_))).unwrap_or(self.passes.len())
    }

    /// Drops every pass from `index` on (the post tail of a frame whose post chain is drawn again).
    pub(crate) fn truncate(&mut self, index: usize) {
        self.passes.truncate(index.min(self.passes.len()));
    }

    /// Proves every pass reads an image an earlier pass wrote (or an image that exists before the frame), so the
    /// executed list can never bind an uninitialized post target.
    pub(crate) fn validate(&self) -> Result<(), GraphError> {
        let mut written: HashMap<Resource, usize> = HashMap::new();
        for (index, pass) in self.passes.iter().enumerate() {
            for &input in &pass.inputs {
                if !written.contains_key(&input) && !input.is_external() {
                    return Err(GraphError::MissingInput { pass: pass.name, index, resource: input });
                }
            }
            for &output in &pass.outputs {
                written.insert(output, index);
            }
        }
        Ok(())
    }

    /// The live range of every image the frame touches: where it is first written and where it is read last.
    /// With SPARK_PASS_TIMINGS=1 a debug build re-checks it against the executed frame (see Renderer::finish_pass_stats).
    pub(crate) fn lifetimes(&self) -> Vec<LiveRange> {
        let mut first: HashMap<Resource, usize> = HashMap::new();
        let mut last: HashMap<Resource, usize> = HashMap::new();
        for (index, pass) in self.passes.iter().enumerate() {
            for &input in &pass.inputs {
                last.insert(input, index);
            }
            for &output in &pass.outputs {
                first.entry(output).or_insert(index);
                last.entry(output).or_insert(index);
            }
        }
        let mut out: Vec<LiveRange> = first
            .iter()
            .map(|(&resource, &first_write)| {
                let last_read = last.get(&resource).copied().filter(|&last| last > first_write);
                LiveRange { resource, first_write, last_read }
            })
            .collect();
        out.sort_by_key(|range| range.first_write);
        out
    }
}

/// The image a post stage's [TexRef] names, in graph terms.
fn stage_resource(r: TexRef) -> Resource {
    match r {
        TexRef::Scene => Resource::SceneColor,
        TexRef::Chain(slot) | TexRef::Pool(slot) => Resource::PostImage(slot),
        TexRef::Output => Resource::Output,
    }
}

/// Stable name of a post stage: the effect plus its internal role, so the executed order is readable in a stats dump.
pub(crate) fn stage_pass_name(stage: &Stage) -> &'static str {
    match stage.entry {
        StageEntry::Velocity => "fx:taa:velocity",
        StageEntry::BloomPrefilter => "fx:bloom:prefilter",
        StageEntry::BloomBlur => "fx:bloom:blur",
        StageEntry::SsaoAo => "fx:ssao:ao",
        StageEntry::TaaSharpen => "fx:taa:sharpen",
        StageEntry::FlareBright => "fx:lens_flare:bright",
        StageEntry::FlareGhosts => "fx:lens_flare:ghosts",
        StageEntry::UpscaleEdges => "fx:upscale:edges",
        StageEntry::Spark => match stage.shader {
            ShaderRef::Fx(PostFxKind::Bloom) => "fx:bloom:composite",
            ShaderRef::Fx(PostFxKind::Ssao) => "fx:ssao:composite",
            ShaderRef::Fx(PostFxKind::Taa) => "fx:taa:resolve",
            ShaderRef::Fx(PostFxKind::LensFlare) => "fx:lens_flare:composite",
            ShaderRef::Fx(PostFxKind::Upscale) => "fx:upscale:sharpen",
            ShaderRef::Fx(kind) => fx_prefix(kind),
            ShaderRef::Copy => "post:copy",
            _ => "post:shader",
        },
    }
}

/// Name a whole built-in effect is enabled / disabled by: the prefix of its stage names (fx:bloom covers
/// fx:bloom:prefilter, fx:bloom:blur and fx:bloom:composite).
pub(crate) fn fx_prefix(kind: PostFxKind) -> &'static str {
    match kind {
        PostFxKind::Tonemap => "fx:tonemap",
        PostFxKind::Bloom => "fx:bloom",
        PostFxKind::Ssao => "fx:ssao",
        PostFxKind::MotionBlur => "fx:motion_blur",
        PostFxKind::Dof => "fx:dof",
        PostFxKind::ColorGrade => "fx:color_grade",
        PostFxKind::Fxaa => "fx:fxaa",
        PostFxKind::ChromaticAberration => "fx:chromatic_aberration",
        PostFxKind::FilmGrain => "fx:film_grain",
        PostFxKind::Vignette => "fx:vignette",
        PostFxKind::Taa => "fx:taa",
        PostFxKind::AutoExposure => "fx:auto_exposure",
        PostFxKind::Lut => "fx:lut",
        PostFxKind::LensFlare => "fx:lens_flare",
        PostFxKind::Upscale => "fx:upscale",
    }
}

/// GPU timestamps of the passes, one pair (start, end) per pass. None when the adapter cannot record them.
pub(crate) struct PassClock {
    query: Option<wgpu::QuerySet>,
    /// Timestamps resolved into this buffer (QUERY_RESOLVE).
    resolve: Option<wgpu::Buffer>,
    /// The copy the CPU maps next frame.
    readback: Option<wgpu::Buffer>,
    period_ns: f32,
    /// Timestamps in the readback buffer are waiting for the CPU.
    pending: usize,
    /// The current view uses the same query slots but its own non-blocking readback queue.
    pub(crate) profiling_view: bool,
}

impl PassClock {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let count = (MAX_PASS_TIMINGS * 2) as u32;
        let supported = !ViewProfiler::features(device.features()).is_empty();
        let bytes = u64::from(count) * 8;
        let make = |usage: wgpu::BufferUsages, label: &str| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes, usage, mapped_at_creation: false })
        };
        let query = supported.then(|| {
            device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("spark pass timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count,
            })
        });
        let resolve =
            supported.then(|| make(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC, "spark pass timestamps resolve"));
        let readback = supported.then(|| timestamp_buffer(device));
        Self { query, resolve, readback, period_ns: queue.get_timestamp_period(), pending: 0, profiling_view: false }
    }

    /// Whether the adapter records timestamps at all.
    pub(crate) fn supported(&self) -> bool {
        self.query.is_some()
    }

    pub(crate) fn begin(&self, encoder: &mut wgpu::CommandEncoder, pass: usize) {
        // A frame with more passes than the query set holds keeps the first MAX_PASS_TIMINGS times instead of
        // writing out of range; 'resolve' clamps to the same bound.
        if let Some(query) = &self.query
            && pass < MAX_PASS_TIMINGS
        {
            encoder.write_timestamp(query, (pass * 2) as u32);
        }
    }

    pub(crate) fn end(&self, encoder: &mut wgpu::CommandEncoder, pass: usize) {
        if let Some(query) = &self.query
            && pass < MAX_PASS_TIMINGS
        {
            encoder.write_timestamp(query, (pass * 2 + 1) as u32);
        }
    }

    fn resolve_into(&self, encoder: &mut wgpu::CommandEncoder, passes: usize, readback: &wgpu::Buffer) -> usize {
        let (Some(query), Some(resolve)) = (&self.query, &self.resolve) else { return 0 };
        let count = (passes.min(MAX_PASS_TIMINGS) * 2) as u32;
        if count != 0 {
            encoder.resolve_query_set(query, 0..count, resolve, 0);
            encoder.copy_buffer_to_buffer(resolve, 0, readback, 0, u64::from(count) * 8);
        }
        count as usize
    }

    pub(crate) fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder, passes: usize) {
        if let Some(readback) = &self.readback {
            self.pending = self.resolve_into(encoder, passes, readback);
        }
    }

    /// Reads the timestamps the previous submitted frame wrote, in milliseconds per pass. Waits for the GPU: only
    /// called when the debug flag is on.
    pub(crate) fn read(&mut self, device: &wgpu::Device) -> Vec<f32> {
        let count = std::mem::take(&mut self.pending);
        let (Some(readback), true) = (&self.readback, count > 0) else {
            return Vec::new();
        };
        let period = self.period_ns;
        let slice = readback.slice(0..(count as u64) * 8);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        if device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
            return Vec::new();
        }
        let Ok(data) = slice.get_mapped_range() else {
            return Vec::new();
        };
        let ticks: &[u64] = bytemuck::cast_slice(&data);
        let mut out = Vec::with_capacity(ticks.len() / 2);
        for pair in ticks.as_chunks::<2>().0 {
            let ms = pair[1].saturating_sub(pair[0]) as f32 * period / 1.0e6;
            out.push(ms);
        }
        drop(data);
        readback.unmap();
        out
    }
}

fn timestamp_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spark pass timestamps readback"),
        size: (MAX_PASS_TIMINGS * 2 * size_of::<u64>()) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// One completed view's graph, possibly several draws behind. Times are GPU timestamps, not the
/// duration of a whole frame: work outside the graph (including cube captures) is not measured.
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewGpuSample {
    /// Sum of the executed pass pairs; None while waiting, unsupported or incomplete.
    pub passes_ms: Option<f64>,
    /// The velocity pass in that same graph, already included in passes_ms.
    pub taa_velocity_ms: Option<f64>,
    /// Lost samples this draw (full queue, truncated graph or failed readback).
    pub skipped: u32,
}

impl ViewGpuSample {
    fn decode(ticks: &[u64], period_ns: f32, velocity: Option<usize>) -> Option<Self> {
        let (pairs, rest) = ticks.as_chunks::<2>();
        if !rest.is_empty() || ticks.iter().all(|&tick| tick == 0) || !period_ns.is_finite() || period_ns <= 0.0 {
            return None;
        }
        let mut total = 0.0;
        let mut taa_velocity_ms = None;
        for (i, &[start, end]) in pairs.iter().enumerate() {
            let ms = end.checked_sub(start)? as f64 * f64::from(period_ns) / 1.0e6;
            total += ms;
            if velocity == Some(i) {
                taa_velocity_ms = Some(ms);
            }
        }
        Some(Self { passes_ms: Some(total), taa_velocity_ms, skipped: 0 })
    }
}

struct PendingView {
    buffer: wgpu::Buffer,
    ready: Receiver<bool>,
    bytes: u64,
    velocity: Option<usize>,
}

/// Optional, bounded readback state for one interactive view. Drop on pause/reset so a late callback
/// cannot be attributed to a different measurement session. No GPU wait or extra queue submission.
#[derive(Default)]
pub struct ViewProfiler {
    device: Option<wgpu::Device>,
    pending: VecDeque<PendingView>,
    spare: Vec<wgpu::Buffer>,
}

impl ViewProfiler {
    /// Request this subset of the adapter features on a shared device. Neither flag is mandatory.
    pub fn features(available: wgpu::Features) -> wgpu::Features {
        let pair = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        if available.contains(pair) { pair } else { wgpu::Features::empty() }
    }

    fn poll(&mut self, device: &wgpu::Device, period_ns: f32) -> ViewGpuSample {
        let Some(front) = self.pending.front() else { return ViewGpuSample::default() };
        if device.poll(wgpu::PollType::Poll).is_err() {
            let skipped = self.pending.len() as u32;
            self.pending.clear();
            return ViewGpuSample { skipped, ..Default::default() };
        }
        let mapped = match front.ready.try_recv() {
            Err(TryRecvError::Empty) => return ViewGpuSample::default(),
            result => result == Ok(true),
        };
        let Some(frame) = self.pending.pop_front() else { return ViewGpuSample::default() };
        if mapped {
            let sample = frame
                .buffer
                .slice(..frame.bytes)
                .get_mapped_range()
                .ok()
                .and_then(|bytes| ViewGpuSample::decode(bytemuck::cast_slice(&bytes), period_ns, frame.velocity));
            frame.buffer.unmap();
            self.spare.push(frame.buffer);
            if let Some(sample) = sample {
                return sample;
            }
        }
        ViewGpuSample { skipped: 1, ..Default::default() }
    }

    pub(crate) fn submit(&mut self, renderer: &Renderer, mut encoder: wgpu::CommandEncoder) -> ViewGpuSample {
        // Three submitted frames at most. A slow adapter drops observations rather than stalling Play.
        const CAPACITY: usize = 3;
        let device = &renderer.device;
        if self.device.as_ref() != Some(device) {
            *self = Self { device: Some(device.clone()), ..Default::default() };
        }
        let mut sample = self.poll(device, renderer.pass_clock.period_ns);
        let passes = &renderer.executed;
        if !(1..=MAX_PASS_TIMINGS).contains(&passes.len()) || self.pending.len() == CAPACITY {
            sample.skipped += 1;
            renderer.queue.submit([encoder.finish()]);
            return sample;
        }
        let buffer = self.spare.pop().unwrap_or_else(|| timestamp_buffer(device));
        let count = renderer.pass_clock.resolve_into(&mut encoder, passes.len(), &buffer);
        renderer.queue.submit([encoder.finish()]);
        let bytes = (count * size_of::<u64>()) as u64;
        let (send, ready) = mpsc::channel();
        buffer.slice(..bytes).map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result.is_ok());
        });
        // Use the submitting graph's index. The next frame may have different effects or no TAA.
        let velocity = passes.iter().position(|&name| name == "fx:taa:velocity");
        self.pending.push_back(PendingView { buffer, ready, bytes, velocity });
        sample
    }
}

impl Renderer {
    /// Debug flag: record per-pass GPU timings (and the executed order in FrameStats::passes). Off by default; the
    /// SPARK_PASS_TIMINGS=1 environment variable turns it on at build.
    pub fn set_pass_timings(&mut self, on: bool) {
        self.pass_timing = on;
    }

    /// Whether per-pass timings are recorded.
    pub fn pass_timings(&self) -> bool {
        self.pass_timing
    }

    /// Whether this adapter records pass timestamps at all (it needs TIMESTAMP_QUERY and timestamps inside encoders).
    pub fn pass_timings_supported(&self) -> bool {
        self.pass_clock.supported()
    }

    /// Enables or disables one pass by name (a post effect's prefix, e.g. fx:vignette, covers all its stages). The
    /// next frame's graph leaves a disabled pass out: its effect is gone from the image, not just from the stats.
    pub fn set_pass_enabled(&mut self, name: &'static str, on: bool) {
        self.disabled_passes.retain(|n| *n != name);
        if !on {
            self.disabled_passes.push(name);
        }
    }

    /// Whether a pass named 'name' (or a stage of it) runs this frame.
    pub(crate) fn pass_enabled(&self, name: &str) -> bool {
        !self.disabled_passes.iter().any(|disabled| name.starts_with(disabled))
    }

    /// Inserts a plain copy of the image into the post chain directly after the named effect's stages: a trivial pass
    /// that exercises the graph's order without touching a render file. The picture does not change (a copy).
    pub fn insert_copy_after(&mut self, after: &'static str) {
        if !self.copies_after.contains(&after) {
            self.copies_after.push(after);
        }
    }

    /// Whether a copy was inserted after the effect named 'after'.
    pub(crate) fn copy_after(&self, after: &str) -> bool {
        self.copies_after.contains(&after)
    }

    /// Forgets the post tail `draw_post` appended: the capture path draws the post chain a second time for the same
    /// scene frame, and the graph (and its pass order) must be declared once, not twice.
    pub(crate) fn rewind_post_graph(&mut self) {
        let first = self.graph.first_post();
        self.graph.truncate(first);
        self.executed.truncate(first);
    }

    /// Starts a frame's pass recording: reads the timings of the frame before and forgets the executed order.
    pub(crate) fn begin_frame_graph(&mut self) {
        self.last_pass_ms = if self.pass_clock.profiling_view {
            // Live profiling takes precedence even if the blocking debug flag was set.
            self.pass_clock.pending = 0;
            Vec::new()
        } else if self.pass_timing {
            self.pass_clock.read(&self.device)
        } else {
            Vec::new()
        };
        // The times just read belong to the previous frame's passes: keep their names to pair them by name.
        self.last_pass_names = std::mem::take(&mut self.executed);
    }

    /// Opens a pass's timestamp slot. `&self`: a pass body holds shared borrows of the renderer while it encodes.
    pub(crate) fn graph_pass_begin(&self, encoder: &mut wgpu::CommandEncoder, index: usize) {
        if self.pass_timing || self.pass_clock.profiling_view {
            self.pass_clock.begin(encoder, index);
        }
    }

    /// Closes a pass's timestamp slot (same shared borrow rule as `graph_pass_begin`).
    pub(crate) fn graph_pass_stamp_end(&self, encoder: &mut wgpu::CommandEncoder, index: usize) {
        if self.pass_timing || self.pass_clock.profiling_view {
            self.pass_clock.end(encoder, index);
        }
    }

    /// Records that a pass ran, in execution order, once its body has released the renderer.
    pub(crate) fn push_executed(&mut self, name: &'static str) {
        self.executed.push(name);
    }

    pub(crate) fn graph_pass_end(&mut self, encoder: &mut wgpu::CommandEncoder, index: usize, name: &'static str) {
        self.executed.push(name);
        if self.pass_timing || self.pass_clock.profiling_view {
            self.pass_clock.end(encoder, index);
        }
    }

    /// Resolves this frame's timestamps (read back by the next frame) once every pass is encoded.
    pub(crate) fn resolve_pass_timings(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if self.pass_timing {
            self.pass_clock.resolve(encoder, self.executed.len());
        }
    }

    /// Copies the executed order (and, when the adapter records timestamps, their GPU time) into the frame stats.
    pub(crate) fn finish_pass_stats(&mut self, stats: &mut FrameStats) {
        if !self.pass_timing {
            return;
        }
        // The executed list is the graph's list in the graph's order (a stage that a broken pipeline skipped leaves a
        // gap, never a reordering); a debug build says so every frame. Every declared image is in frame bounds.
        let declared = self.graph.names();
        let mut declared_order = declared.iter();
        debug_assert!(
            self.executed.iter().all(|executed| declared_order.any(|name| name == executed)),
            "the executed order must follow the declared pass order: {:?} vs {declared:?}",
            self.executed
        );
        debug_assert!(
            self.graph.lifetimes().iter().all(|range| range.first_write < self.graph.len()),
            "a declared pass lies outside the frame"
        );
        let count = self.executed.len().min(MAX_PASS_TIMINGS);
        for (i, name) in self.executed.iter().take(count).enumerate() {
            // A time is the previous frame's: it counts only when that frame ran the same pass at the same index.
            let same = self.last_pass_names.get(i) == Some(name);
            let gpu_ms = if same { self.last_pass_ms.get(i).copied().unwrap_or(0.0) } else { 0.0 };
            stats.passes[i] = PassTiming { name, gpu_ms };
        }
        stats.pass_count = count as u8;
    }
}
