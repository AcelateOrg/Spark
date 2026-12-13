//! The post chain: built-in effects, game post shaders, upscale and the 2D "ui" layer.
//!
//! A frame's post work is a declarative plan, not a hardcoded sequence of draws:
//!
//! 1. `PostProcessing::passes` says which built-in effects run and in which order (it is derived
//!    from [`spark_core::render::RenderSettings`]), then the game's `render.post` passes follow.
//! 2. Each link of that list is expanded into one or more [`Stage`]s: bloom is a half-res bright
//!    pass, one or two separable blurs and a full-res composite; SSAO is a half-res AO pass and a
//!    bilateral upsample that applies it; TAA is a velocity pass and the resolve. Every other effect
//!    is a single pass.
//! 3. [`Plan::build`] is pure: it decides stage sizes, inputs, outputs and pool slots from the
//!    list, the profile and the frame size, so the order can be tested without a GPU.
//!
//! Intermediate images come from a small pool (`post_targets`, indexed by pool slot). Chain links
//! use slots `0..links - 1`, and the internal stages of effects use the slots after them, so a frame
//! that turns an effect off does not shift the targets of the others.

use spark_core::shader::PostFxKind;
use spark_core::{Layer, PassSize, ShaderKind, TextureFilter, World};

use crate::consts::*;
use crate::gpu_util::*;
use crate::limits::GpuProfile;
use crate::pass_graph::fx_prefix;
use crate::renderer::*;
use crate::resources::*;
use crate::uniforms::*;

/// Pipeline key variant of a named entry point (the public `spark_fs` path keeps variant 0).
const VARIANT_VELOCITY: u8 = 0x81;
const VARIANT_BLOOM_PREFILTER: u8 = 0x82;
const VARIANT_BLOOM_BLUR: u8 = 0x83;
const VARIANT_SSAO_AO: u8 = 0x84;
const VARIANT_TAA_SHARPEN: u8 = 0x85;
const VARIANT_MOTION: u8 = 0x86;
const VARIANT_TAA_REACTIVE: u8 = 0x87;
const REACTIVE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// A source or destination image of a post stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TexRef {
    /// The single-sample scene color/depth image.
    Scene,
    /// The output of chain link `n` (a slot of the post target pool).
    Chain(usize),
    /// A pool target reserved by an internal stage (bloom mips, velocity, AO).
    Pool(usize),
    /// The final window / screenshot target.
    Output,
}

impl TexRef {
    /// Pool slot this reference names, if it names one.
    fn slot(self) -> Option<usize> {
        match self {
            Self::Chain(s) | Self::Pool(s) => Some(s),
            Self::Scene | Self::Output => None,
        }
    }
}

/// Fragment entry point a stage draws with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StageEntry {
    /// The effect's own `fn post` (`spark_fs`): one full-screen pass, as every simple effect is.
    Spark,
    /// `taa.wgsl`: camera motion from depth, overlaid with the motion of moving and deformed objects.
    Velocity,
    /// `bloom.wgsl`: threshold and downsample to half resolution.
    BloomPrefilter,
    /// `bloom.wgsl`: one separable Gaussian pass (direction and taps in `pass_info`).
    BloomBlur,
    /// `ssao.wgsl`: hemisphere AO at half resolution.
    SsaoAo,
    /// `taa.wgsl`: unsharp mask after the temporal upscale resolve.
    TaaSharpen,
}

impl StageEntry {
    fn name(self) -> &'static str {
        match self {
            Self::Spark => "spark_fs",
            Self::Velocity => "velocity_fs",
            Self::BloomPrefilter => "bloom_prefilter",
            Self::BloomBlur => "bloom_blur",
            Self::SsaoAo => "ssao_ao",
            Self::TaaSharpen => "sharpen_fs",
        }
    }

    /// Pipeline key variant; `0` means the regular `ensure_shader_pipeline` path.
    fn variant(self) -> u8 {
        match self {
            Self::Spark => 0,
            Self::Velocity => VARIANT_VELOCITY,
            Self::BloomPrefilter => VARIANT_BLOOM_PREFILTER,
            Self::BloomBlur => VARIANT_BLOOM_BLUR,
            Self::SsaoAo => VARIANT_SSAO_AO,
            Self::TaaSharpen => VARIANT_TAA_SHARPEN,
        }
    }
}

/// One full-screen draw of the post chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stage {
    /// Shader module (a built-in effect or a game post shader).
    pub(crate) shader: ShaderRef,
    pub(crate) entry: StageEntry,
    /// Chain link this stage belongs to (the effect the game turned on). Read by the plan tests to
    /// prove a link's stages stay contiguous and in order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) link: usize,
    /// True for the stage that writes the link's output: only it may draw the 2D layer.
    pub(crate) link_end: bool,
    pub(crate) size: (u32, u32),
    pub(crate) input: TexRef,
    /// A composite reads this extra image as `texture1`. The TAA resolve reads velocity as `texture2` instead.
    pub(crate) aux_view: Option<TexRef>,
    pub(crate) output: TexRef,
    /// `pass_info.input_size.zw` = aux\[0..2\], `pass_info.output_size.z` = aux\[2\]; `output_size.w` is 1 on the final
    /// stage (aux\[3\] is reserved for that flag).
    pub(crate) aux: [f32; 4],
}

/// A frame's ordered post stages plus the pool targets they need.
#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) stages: Vec<Stage>,
    /// (pool slot, size), ascending by slot.
    pub(crate) targets: Vec<(usize, (u32, u32))>,
    /// Pool slot of the velocity image, when TAA is in the chain (`prepare_taa` binds it).
    pub(crate) velocity: Option<usize>,
}

/// Reserve the next pool slot of `size` and record it in `targets`.
fn pool_slot(pool: &mut usize, targets: &mut Vec<(usize, (u32, u32))>, size: (u32, u32)) -> usize {
    let slot = *pool;
    *pool += 1;
    targets.push((slot, size));
    slot
}

/// Half-resolution size of a full-resolution image (rounded up, never zero).
fn half_size(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1))
}

impl Plan {
    /// Expands the chain (built-in effects, then game passes, then the final upscale) into stages.
    ///
    /// Pure: it reads only its arguments, so the pass order, the sizes and the profile-dependent
    /// quality can be tested on the CPU. `output` is the window / screenshot size and `upscale` says
    /// whether the TAA link reconstructs its low-resolution input at `output` (temporal upscaling).
    pub(crate) fn build(chain: &[(ShaderRef, (u32, u32))], profile: GpuProfile, output: (u32, u32), upscale: bool) -> Self {
        let links = chain.len().max(1);
        let mut stages = Vec::new();
        let mut targets = Vec::new();
        let mut velocity = None;
        // The last chain link renders into the output view, so its pool slot is free: the internal
        // stages of the effects start there.
        let mut pool = links - 1;
        let downlevel = profile == GpuProfile::Downlevel;
        let taps = if downlevel { 5.0 } else { 9.0 };

        for (i, &(shader, size)) in chain.iter().enumerate() {
            let prev = if i == 0 { TexRef::Scene } else { TexRef::Chain(i - 1) };
            let out = if i + 1 == links { TexRef::Output } else { TexRef::Chain(i) };
            let is_last = i + 1 == links;
            // A temporally upscaled TAA link writes a full-resolution image: the next link (the final copy to the
            // screen) and the game passes after it read it at that size.
            let upscaled_taa = upscale && shader == ShaderRef::Fx(PostFxKind::Taa);
            let out_size = if upscaled_taa { output } else { size };
            if !is_last {
                targets.push((i, out_size));
            }
            match shader {
                ShaderRef::Fx(PostFxKind::Bloom) => {
                    let half = half_size(size);
                    let a = pool_slot(&mut pool, &mut targets, half);
                    let b = pool_slot(&mut pool, &mut targets, half);
                    stages.push(Stage {
                        shader,
                        entry: StageEntry::BloomPrefilter,
                        link: i,
                        link_end: false,
                        size: half,
                        input: prev,
                        aux_view: None,
                        output: TexRef::Pool(a),
                        aux: [0.0; 4],
                    });
                    if downlevel {
                        // One diagonal pass instead of two separable ones: cheaper, softer edges.
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::BloomBlur,
                            link: i,
                            link_end: false,
                            size: half,
                            input: TexRef::Pool(a),
                            aux_view: None,
                            output: TexRef::Pool(b),
                            aux: [std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2, taps, 0.0],
                        });
                    } else {
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::BloomBlur,
                            link: i,
                            link_end: false,
                            size: half,
                            input: TexRef::Pool(a),
                            aux_view: None,
                            output: TexRef::Pool(b),
                            aux: [1.0, 0.0, taps, 0.0],
                        });
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::BloomBlur,
                            link: i,
                            link_end: false,
                            size: half,
                            input: TexRef::Pool(b),
                            aux_view: None,
                            output: TexRef::Pool(a),
                            aux: [0.0, 1.0, taps, 0.0],
                        });
                    }
                    stages.push(Stage {
                        shader,
                        entry: StageEntry::Spark,
                        link: i,
                        link_end: true,
                        size,
                        input: TexRef::Pool(if downlevel { b } else { a }),
                        aux_view: Some(prev),
                        output: out,
                        aux: [0.0; 4],
                    });
                }
                ShaderRef::Fx(PostFxKind::Ssao) => {
                    let half = half_size(size);
                    let ao = pool_slot(&mut pool, &mut targets, half);
                    stages.push(Stage {
                        shader,
                        entry: StageEntry::SsaoAo,
                        link: i,
                        link_end: false,
                        size: half,
                        input: prev,
                        aux_view: None,
                        output: TexRef::Pool(ao),
                        aux: [0.0; 4],
                    });
                    stages.push(Stage {
                        shader,
                        entry: StageEntry::Spark,
                        link: i,
                        link_end: true,
                        size,
                        input: TexRef::Pool(ao),
                        aux_view: Some(prev),
                        output: out,
                        aux: [0.0; 4],
                    });
                }
                ShaderRef::Fx(PostFxKind::Taa) => {
                    // The velocity image is a pool slot the renderer keeps as TAA history input.
                    let slot = pool_slot(&mut pool, &mut targets, size);
                    velocity = Some(slot);
                    stages.push(Stage {
                        shader,
                        entry: StageEntry::Velocity,
                        link: i,
                        link_end: false,
                        size,
                        input: TexRef::Scene,
                        aux_view: None,
                        output: TexRef::Pool(slot),
                        aux: [0.0; 4],
                    });
                    if upscaled_taa {
                        // Temporal upscaling: reconstruct the low-resolution input at the output size inside the
                        // resolve, then sharpen there. The resolve's image is the new history (it is copied after
                        // the stage runs); the 2D scene layer is drawn over the sharpened image.
                        let resolved = pool_slot(&mut pool, &mut targets, output);
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::Spark,
                            link: i,
                            link_end: false,
                            size: output,
                            input: prev,
                            aux_view: Some(TexRef::Pool(slot)),
                            output: TexRef::Pool(resolved),
                            aux: [0.0; 4],
                        });
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::TaaSharpen,
                            link: i,
                            link_end: true,
                            size: output,
                            input: TexRef::Pool(resolved),
                            aux_view: None,
                            output: out,
                            aux: [0.0; 4],
                        });
                    } else {
                        stages.push(Stage {
                            shader,
                            entry: StageEntry::Spark,
                            link: i,
                            link_end: true,
                            size,
                            input: prev,
                            aux_view: Some(TexRef::Pool(slot)),
                            output: out,
                            aux: [0.0; 4],
                        });
                    }
                }
                _ => stages.push(Stage {
                    shader,
                    entry: StageEntry::Spark,
                    link: i,
                    link_end: true,
                    size,
                    input: prev,
                    aux_view: None,
                    output: out,
                    aux: [0.0; 4],
                }),
            }
        }
        targets.sort_by_key(|(slot, _)| *slot);
        Self { stages, targets, velocity }
    }

    /// Number of blur taps the profile allows (desktop 9, downlevel 5).
    #[cfg(test)]
    pub(crate) fn bloom_taps(profile: GpuProfile) -> u32 {
        if profile == GpuProfile::Downlevel { 5 } else { 9 }
    }
}

// ── CPU mirrors of the shader math (tests, and the documented contract) ──────────────────────────

/// The ACES fitted RRT + ODT curve (Hill), in linear display-referred light.
///
/// Mirrors `tonemap_aces` in `postfx/tonemap.wgsl`: the input matrix goes to ACEScg, the fitted
/// rational curve grades, and the output matrix returns to linear sRGB. It is clamped to `[0, 1]`.
#[cfg(test)]
pub(crate) fn aces_fitted(c: [f32; 3]) -> [f32; 3] {
    const IN: [[f32; 3]; 3] = [[0.59719, 0.35458, 0.04823], [0.07600, 0.90834, 0.01566], [0.02840, 0.13383, 0.83777]];
    const OUT: [[f32; 3]; 3] = [[1.60475, -0.53108, -0.07367], [-0.10208, 1.10813, -0.00605], [-0.00327, -0.07276, 1.07602]];
    let mul = |m: &[[f32; 3]; 3], v: [f32; 3]| {
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    };
    let fit = |x: f32| {
        let a = x * (x + 0.0245786) - 0.000090537;
        let b = x * (0.983729 * x + 0.432951) + 0.238081;
        a / b
    };
    let v = mul(&IN, c);
    let g = mul(&OUT, v.map(fit));
    g.map(|x| x.clamp(0.0, 1.0))
}

/// The sRGB transfer function (what the final target applies on write), for the tests.
#[cfg(test)]
pub(crate) fn srgb_encode(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// Mirrors `bloom_bright` in `postfx/bloom.wgsl`: the soft-knee weight of a pixel.
#[cfg(test)]
pub(crate) fn bloom_bright(c: [f32; 3], threshold: f32, knee: f32) -> [f32; 3] {
    let luma = c[0].max(c[1]).max(c[2]);
    let knee = knee.max(0.0001);
    let rq = (luma - threshold + knee).clamp(0.0, 2.0 * knee);
    let w = (rq * rq / (4.0 * knee)).max(luma - threshold) / luma.max(0.0001);
    c.map(|x| x * w.max(0.0))
}

/// Clamp a history color into the neighbourhood bounds (`low`, `high`) — the TAA resolve step.
#[cfg(test)]
pub(crate) fn clamp_history(old: [f32; 3], low: [f32; 3], high: [f32; 3]) -> [f32; 3] {
    [old[0].clamp(low[0], high[0]), old[1].clamp(low[1], high[1]), old[2].clamp(low[2], high[2])]
}

// ── The renderer's post pass ────────────────────────────────────────────────────────────────────

impl Renderer {
    /// Decide before projecting the scene: jitter and deferring the scene canvas are valid only when the
    /// whole temporal link can run. A disabled velocity or resolve stage disables its partner as well.
    pub(crate) fn preflight_taa(&mut self, world: &World, scene_size: (u32, u32)) -> Option<(u32, u32)> {
        let rs = &world.render;
        if !rs.postfx.taa
            || rs.debug_view != spark_core::render::DebugView::Off
            || !self.pass_enabled("fx:taa:velocity")
            || !self.pass_enabled("fx:taa:resolve")
        {
            return None;
        }
        // Without sharpening, keep the complete native resolve; the final copy can stretch it. A failure
        // to build a requested pipeline, on the other hand, takes out the whole link before the scene.
        let output = (self.width, self.height);
        let upscale = self.pass_enabled("fx:taa:sharpen") && rs.height.is_none() && (0.5..1.0).contains(&rs.scale) && scene_size != output;
        let taa = ShaderRef::Fx(PostFxKind::Taa);
        let size = if upscale { output } else { scene_size };
        (self.ensure_shader_pipeline(taa, (self.scene_format, 0, 1)) && self.effect_ready(taa, upscale)).then_some(size)
    }

    /// Post chain: the game's passes in order, ending at the output (a plain upscale is added when
    /// needed), then the 2D "ui" layer. Returns the number of game passes run.
    pub(crate) fn draw_post(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        world: &World,
    ) -> u32 {
        let output = (self.width, self.height);
        let Some(scene_size) = self.scene_target.as_ref().map(|t| t.size) else { return 0 };
        // Every effect after TAA runs on the full-resolution reconstructed image when upscaling; only the TAA link
        // itself reads and writes the low-resolution scene through its own stages.
        let effect_size = self.taa_output_size.unwrap_or(scene_size);
        let upscale = effect_size != scene_size;
        let mut chain: Vec<(ShaderRef, (u32, u32))> = Vec::new();

        // Built-in post effects (run before user passes). The list comes from the settings, so an effect a debug
        // toggle names (`set_pass_enabled`, keyed by its `fx:` prefix) leaves the chain here and never reaches the
        // pass graph. A debug view shows raw values: no tonemapping, grading, bloom or dither between the shader
        // and the screen.
        let debug_view = world.render.debug_view != spark_core::render::DebugView::Off;
        let mut passes = if debug_view { Vec::new() } else { world.render.postfx.passes() };
        if world.render.postfx.taa && self.taa_output_size.is_none() {
            passes.retain(|(kind, _)| *kind != PostFxKind::Taa);
        }
        let dither = world.render.postfx.dither && !debug_view;
        let taa = ShaderRef::Fx(PostFxKind::Taa);
        for (kind, _) in passes.iter() {
            let prefix = fx_prefix(*kind);
            if !self.pass_enabled(prefix) {
                continue;
            }
            let size = if *kind == PostFxKind::Taa { scene_size } else { effect_size };
            chain.push((ShaderRef::Fx(*kind), size));
            // The copy a debug toggle inserts after the effect (see `Renderer::insert_copy_after`) is one more link
            // at this position: it copies the image the effect just wrote, so the picture does not change.
            if self.copy_after(prefix) {
                chain.push((ShaderRef::Copy, effect_size));
            }
        }

        // Geometry diagnostics show actual coverage, not a game's postprocessed colours.
        for p in world.render.post.iter().filter(|_| geometry_variant(world.render.debug_view) == 0) {
            let Some(r) = self.asset_shader(Some(p.shader), ShaderKind::Post) else { continue };
            chain.push((r, if p.size == PassSize::Scene { scene_size } else { output }));
        }
        // The temporal pass is read back as history: it never draws to the output itself.
        if chain.last().is_none_or(|l| l.1 != output || l.0 == taa) {
            chain.push((ShaderRef::Copy, output));
        }
        // Pipelines: intermediate passes render to the scene format, the last one to `format`.
        let mut keep = Vec::with_capacity(chain.len());
        for (i, (r, _)) in chain.iter().enumerate() {
            let f = if i + 1 == chain.len() { format } else { self.scene_format };
            // TAA is always intermediate and was preflighted before choosing the projection.
            keep.push(*r == taa || self.ensure_shader_pipeline(*r, (f, 0, 1)));
        }
        let chain: Vec<_> = chain.into_iter().zip(keep).filter(|(_, ok)| *ok).map(|(c, _)| c).collect();
        // The multi-stage effects use named entry points of their module. They are preflighted here,
        // so a module that cannot build one loses the whole effect instead of half of it reading a
        // stale pool image (the failure is logged by `ensure_named_pipeline`).
        let mut chain: Vec<_> = chain.into_iter().filter(|e| e.0 == taa || self.effect_ready(e.0, upscale)).collect();
        if chain
            .last()
            .is_none_or(|l| l.1 != output || l.0 == taa || !self.shader(l.0).pipelines.get(&(format, 0, 1)).is_some_and(|p| p.is_some()))
        {
            self.ensure_shader_pipeline(ShaderRef::Copy, (format, 0, 1));
            chain.push((ShaderRef::Copy, output));
        }
        let plan = Plan::build(&chain, self.gpu_profile, output, upscale);
        // Pool targets are created in ascending slot order; the velocity image (slot
        // `plan.velocity`) is one of them and must exist before `prepare_taa` binds it.
        for (slot, size) in &plan.targets {
            let target_format = if plan.velocity == Some(*slot) { self.velocity_format() } else { self.scene_format };
            self.ensure_post_target(*slot, *size, target_format);
        }
        debug_assert_eq!(plan.velocity.is_some(), self.taa_output_size.is_some());
        if let Some(velocity) = plan.velocity {
            self.prepare_taa(&mut passes, effect_size, scene_size, world.time.frame, velocity);
        }
        self.tune_postfx_for_profile(&mut passes);
        self.update_postfx_params(&passes);
        while self.pass_buffers.len() < plan.stages.len() {
            self.pass_buffers.push(uniform_buffer(&self.device, "spark pass info", size_of::<PassUniform>() as u64));
        }
        // The frame's passes are data: append one pass per post stage to the graph the frame declared, prove the
        // list can run, then execute that list. A graph that does not validate is logged; the frame still draws.
        let first = self.graph.len();
        self.graph.extend_post(&plan.stages);
        if let Err(e) = self.graph.validate() {
            log::error!("pass graph: {e}");
        }

        let game_passes = chain.iter().filter(|c| c.0 != ShaderRef::Copy).count() as u32;

        let sampler = match world.render.upscale {
            TextureFilter::Nearest => self.texture_samplers[2].clone(),
            TextureFilter::Linear => self.texture_samplers[3].clone(),
        };
        let Some((scene_view, depth_view)) = self.scene_target.as_ref().map(|t| (t.color_view.clone(), t.depth_view.clone())) else {
            return 0;
        };
        // Timestamps are indexed by EXECUTED pass, not by declared index: a stage the frame skips leaves no query
        // pair, so the resolved times would otherwise be paired with the next pass's name.
        let mut slot = first;
        for (index, name, post_pass) in self.graph.post_passes(first) {
            let st = post_pass.0;
            // One pass buffer per plan stage, in plan order: the post stages are the graph's tail.
            let i = index - first;
            let ran = 'stage: {
                let in_size = match st.input {
                    TexRef::Scene | TexRef::Output => scene_size,
                    TexRef::Chain(s) | TexRef::Pool(s) => self.post_targets[s].size,
                };
                let resolve = self.taa.as_ref().filter(|_| st.shader == taa && st.entry == StageEntry::Spark);
                let previous_mask = resolve.and_then(|h| h.previous.reactive.as_ref());
                let current_mask = resolve.and_then(|h| h.current.reactive.as_ref());
                let mut info = PassUniform {
                    input_size: [in_size.0 as f32, in_size.1 as f32, st.aux[0], st.aux[1]],
                    // w = 1 marks the stage that first writes the window / screenshot: the template dithers only there.
                    // A stage that reads the output back (an inserted copy) must not dither the image a second time.
                    output_size: [
                        st.size.0 as f32,
                        st.size.1 as f32,
                        st.aux[2],
                        if dither && st.output == TexRef::Output && st.input != TexRef::Output { 1.0 } else { st.aux[3] },
                    ],
                };
                if st.shader == taa {
                    // The non-HDR path stores velocity as data, never in the sRGB scene format.
                    info.input_size[2] = flag(self.velocity_format() == DATA_FORMAT);
                    info.input_size[3] = flag(self.scene_target.as_ref().is_some_and(|t| t.samples > 1));
                    info.output_size[2] = flag(previous_mask.is_some());
                }
                self.queue.write_buffer(&self.pass_buffers[i], 0, bytemuck::bytes_of(&info));
                let input = self.post_image(st.input, &scene_view);
                let stage_sampler = if st.entry == StageEntry::Spark { &sampler } else { &self.texture_samplers[3] };
                // The velocity stage reads the current scene depth. Only the resolve reuses this binding to test
                // the predicted previous depth against what the previous camera actually saw.
                let depth = match (&self.taa, st.shader, st.entry) {
                    (Some(h), ShaderRef::Fx(PostFxKind::Taa), StageEntry::Spark) => &h.previous.depth_view,
                    _ => &depth_view,
                };
                let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("spark post"),
                    layout: &self.post_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: self.frame_buffer.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(input) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(stage_sampler) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(depth) },
                        wgpu::BindGroupEntry { binding: 4, resource: self.pass_buffers[i].as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(self.transmission.view()) },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: wgpu::BindingResource::TextureView(previous_mask.unwrap_or(&self.white.view)),
                        },
                    ],
                });
                // A composite stage reads the effect's own image from its input (group 0) and the image
                // so far from `texture1` (group 1); every other stage uses the effect's own resources.
                let composite = match (st.aux_view, st.shader) {
                    (Some(aux), ShaderRef::Fx(kind)) if kind != PostFxKind::Taa => {
                        let aux = self.post_image(aux, &scene_view);
                        Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("spark post composite"),
                            layout: &self.shader_layout,
                            entries: &[
                                wgpu::BindGroupEntry { binding: 0, resource: self.built_in_post[kind as usize].params.as_entire_binding() },
                                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(aux) },
                                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.white.view) },
                                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[3]) },
                                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[2]) },
                            ],
                        }))
                    }
                    _ => None,
                };
                let resources = match (&composite, st.shader) {
                    (Some(g), _) => g,
                    (None, ShaderRef::Fx(PostFxKind::Taa)) if st.entry == StageEntry::Spark => {
                        // The plan only schedules this stage when the history exists; if it vanished, skip the stage
                        // (logged) instead of taking the frame down.
                        let Some(taa) = &self.taa else {
                            log::error!("post: the TAA stage has no history; skipping it");
                            break 'stage false;
                        };
                        &taa.resources
                    }
                    (None, ShaderRef::Fx(kind)) => &self.built_in_post[kind as usize].resources,
                    (None, r) => &self.shader(r).resources,
                };
                let target_format = match st.output {
                    TexRef::Output => format,
                    _ if st.entry == StageEntry::Velocity => self.velocity_format(),
                    _ => self.scene_format,
                };
                let variant = if current_mask.is_some() { VARIANT_TAA_REACTIVE } else { st.entry.variant() };
                let key = (target_format, variant, 1);
                let pipeline = match st.shader {
                    ShaderRef::Fx(kind) if st.entry != StageEntry::Spark => {
                        // effect_ready() preflighted every named pipeline; a missing one skips the stage instead of
                        // panicking a running game.
                        let Some(pipeline) = self.built_in_post[kind as usize].pipelines.get(&key).and_then(|p| p.as_ref()) else {
                            log::error!("post: {} has no pipeline for this target; skipping the stage", kind.name());
                            break 'stage false;
                        };
                        pipeline
                    }
                    r => {
                        let Some(pipeline) = self.try_pipeline(r, key) else {
                            log::error!("post: shader {:?} has no pipeline for this target; skipping the stage", r);
                            break 'stage false;
                        };
                        pipeline
                    }
                };
                let out = match st.output {
                    TexRef::Output => view,
                    TexRef::Scene => &scene_view,
                    TexRef::Chain(s) | TexRef::Pool(s) => &self.post_targets[s].view,
                };
                self.graph_pass_begin(encoder, slot);
                let attachment = |view| wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    // The fullscreen triangle overwrites every pixel; the clear is only the guaranteed initial
                    // state (wgpu exposes LoadOp::DontCare behind an unsafe token, which is not worth it here).
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                };
                let attachments = [Some(attachment(out)), current_mask.map(attachment)];
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("spark post"),
                    color_attachments: &attachments[..if current_mask.is_some() { 2 } else { 1 }],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.set_bind_group(1, resources, &[]);
                pass.draw(0..3, 0..1);
                if st.entry == StageEntry::Velocity
                    && let Some(h) = &self.taa
                    && let Some(motion) = self.try_pipeline(taa, (target_format, VARIANT_MOTION, 1))
                {
                    h.motion.draw(self, &mut pass, world.time.frame, motion);
                }
                if st.output == TexRef::Output {
                    // 2D "ui" layer: crisp, at full output resolution.
                    self.draw_canvas_batches(&mut pass, format, &world.canvas.layer_data(Layer::Ui).batches, self.canvas_ui_base);
                }
                drop(pass);
                self.graph_pass_stamp_end(encoder, slot);
                // The TAA resolve image is the new history. With temporal upscaling the resolve is not the link's
                // last stage (the sharpen pass follows), so the copy is tied to the resolve entry, not to `link_end`.
                if st.shader == taa
                    && st.entry == StageEntry::Spark
                    && st.output != TexRef::Output
                    && let Some(slot) = st.output.slot()
                    && let (Some(h), Some(scene)) = (&mut self.taa, &self.scene_target)
                {
                    let color = &self.post_targets[slot]._texture;
                    encoder.copy_texture_to_texture(color.as_image_copy(), h.current.color.as_image_copy(), extent(h.size));
                    encoder.copy_texture_to_texture(scene._depth.as_image_copy(), h.current.depth.as_image_copy(), extent(h.scene_size));
                    h.frame = Some(world.time.frame);
                }
                // The history holds the 3D image only; the 2D layer is drawn over the link's output for the passes
                // that follow. With upscaling that is the sharpened image, so 2D art is never sharpened.
                if st.link_end
                    && st.shader == taa
                    && st.output != TexRef::Output
                    && let Some(slot) = st.output.slot()
                {
                    self.draw_scene_layer_into(encoder, world, &self.post_targets[slot].view);
                }
                true
            };
            if ran {
                self.push_executed(name);
                slot += 1;
            } else {
                // The stage was skipped before it opened a timing slot: nothing to close, and its name stays out of
                // the executed list so names and times cannot drift apart.
                log::debug!("post: pass {name} did not run this frame");
            }
        }
        debug_assert_eq!(slot - first, self.executed.len().saturating_sub(first), "one timing slot per executed post pass");
        game_passes
    }

    /// The image a stage's input reference names.
    fn post_image<'a>(&'a self, r: TexRef, scene: &'a wgpu::TextureView) -> &'a wgpu::TextureView {
        match r {
            TexRef::Scene | TexRef::Output => scene,
            TexRef::Chain(s) | TexRef::Pool(s) => &self.post_targets[s].view,
        }
    }

    fn velocity_format(&self) -> wgpu::TextureFormat {
        if self.scene_format == HDR_FORMAT { HDR_FORMAT } else { DATA_FORMAT }
    }

    /// Slots move when effects change, so both size and format must match to reuse a target.
    fn ensure_post_target(&mut self, slot: usize, size: (u32, u32), format: wgpu::TextureFormat) {
        let max = self.device.limits().max_texture_dimension_2d;
        let size = (size.0.clamp(1, max), size.1.clamp(1, max));
        if self.post_targets.get(slot).is_some_and(|t| t.size == size && t._texture.format() == format) {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark post target"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let t = PostTarget { size, view: texture.create_view(&Default::default()), _texture: texture };
        if slot < self.post_targets.len() {
            self.post_targets[slot] = t;
        } else {
            debug_assert_eq!(slot, self.post_targets.len(), "post targets are created in slot order");
            self.post_targets.push(t);
        }
    }

    /// Preflights the named entry points of a multi-stage effect. `false` means the whole effect
    /// must leave the chain: a partially built bloom / AO / TAA would read a stale pool image.
    fn effect_ready(&mut self, r: ShaderRef, upscale: bool) -> bool {
        let face = self.scene_format;
        match r {
            ShaderRef::Fx(PostFxKind::Bloom) => [StageEntry::BloomPrefilter, StageEntry::BloomBlur]
                .into_iter()
                .all(|e| self.ensure_named_pipeline(PostFxKind::Bloom, (face, e.variant(), 1), e.name())),
            ShaderRef::Fx(PostFxKind::Ssao) => {
                self.ensure_named_pipeline(PostFxKind::Ssao, (face, StageEntry::SsaoAo.variant(), 1), StageEntry::SsaoAo.name())
            }
            ShaderRef::Fx(PostFxKind::Taa) => {
                let format = self.velocity_format();
                let velocity = self.ensure_named_pipeline(PostFxKind::Taa, (format, VARIANT_VELOCITY, 1), StageEntry::Velocity.name())
                    && self.ensure_named_pipeline(PostFxKind::Taa, (format, VARIANT_MOTION, 1), "motion_fs");
                // The sharpen entry exists only on the temporal-upscale path: a device that cannot build it loses TAA
                // (and with it the reconstruction, falling back to a plain stretched copy), never half of the link.
                velocity
                    && (!upscale
                        || self.ensure_named_pipeline(
                            PostFxKind::Taa,
                            (face, StageEntry::TaaSharpen.variant(), 1),
                            StageEntry::TaaSharpen.name(),
                        ))
            }
            _ => true,
        }
    }

    /// Builds a pipeline for a named entry point of a built-in effect module (velocity, bloom
    /// stages, AO) and caches it in the effect's pipeline map.
    fn ensure_named_pipeline(&mut self, kind: PostFxKind, key: PipelineKey, entry: &'static str) -> bool {
        if let Some(p) = self.built_in_post[kind as usize].pipelines.get(&key) {
            return p.is_some();
        }
        let (Some(module), layout) = (self.built_in_post[kind as usize].module.clone(), self.post_pipeline_layout.clone()) else {
            self.built_in_post[kind as usize].pipelines.insert(key, None);
            return false;
        };
        let scope = crate::gpu_util::validation_scope(&self.device);
        let geometry = key.1 == VARIANT_MOTION;
        let layouts = crate::motion::layouts();
        let target = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let targets = [target(key.0), target(REACTIVE_FORMAT)];
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(if geometry { "motion_vs" } else { "spark_vs" }),
                compilation_options: Default::default(),
                buffers: if geometry { &layouts } else { &[] },
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &targets[..if key.1 == VARIANT_TAA_REACTIVE { 2 } else { 1 }],
            }),
            multiview_mask: None,
            cache: None,
        });
        let pipeline = match crate::gpu_util::scope_error(scope) {
            None => Some(pipeline),
            Some(e) => {
                log::error!("post stage {entry}: cannot build its pipeline: {e}");
                None
            }
        };
        self.built_in_post[kind as usize].pipelines.insert(key, pipeline);
        self.built_in_post[kind as usize].pipelines[&key].is_some()
    }

    /// Clamps the effect settings the profile cannot afford and says so once. Bloom loses taps and
    /// a separable pass (see [`Plan::build`]); AO keeps half resolution but fewer samples.
    fn tune_postfx_for_profile(&mut self, passes: &mut [(PostFxKind, spark_core::render::PostFxParams)]) {
        if self.gpu_profile != GpuProfile::Downlevel {
            return;
        }
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            log::info!("post: downlevel GPU profile — bloom uses 5 taps and one diagonal blur, SSAO is limited to 8 samples per pixel");
        });
        for (kind, params) in passes.iter_mut() {
            if *kind != PostFxKind::Ssao {
                continue;
            }
            for (name, value) in params.iter_mut() {
                if *name == "samples" && value.first().is_some_and(|s| *s > 8.0) {
                    *value = vec![8.0];
                }
            }
        }
    }
}

impl TaaImage {
    fn new(renderer: &Renderer, size: (u32, u32), scene_size: (u32, u32)) -> Self {
        let make = |label, size, format| {
            renderer.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(size),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let color = make("spark taa history", size, renderer.scene_format);
        let depth = make("spark taa depth", scene_size, DEPTH_FORMAT);
        Self {
            color_view: color.create_view(&Default::default()),
            depth_view: depth.create_view(&Default::default()),
            color,
            depth,
            reactive: None,
        }
    }
}

impl Renderer {
    /// Rotate all three histories together (color, depth and objects), just once per simulation frame. F12 redraws
    /// the chain before submission; stills can redraw after submission. Both must sample the same previous image.
    fn prepare_taa(
        &mut self,
        passes: &mut [(PostFxKind, spark_core::render::PostFxParams)],
        size: (u32, u32),
        scene_size: (u32, u32),
        frame: u64,
        velocity_slot: usize,
    ) {
        let kind = PostFxKind::Taa;
        let Some((_, params)) = passes.iter_mut().find(|p| p.0 == kind) else {
            self.taa = None;
            return;
        };
        let mut h = match self.taa.take().filter(|h| h.size == size && h.scene_size == scene_size) {
            Some(mut h) => {
                if h.frame != Some(frame) {
                    h.usable = h.frame.and_then(|f| f.checked_add(1)) == Some(frame);
                    std::mem::swap(&mut h.current, &mut h.previous);
                }
                // This frame's post plan may have moved the velocity slot.
                h.resources = self.taa_bind_group(&h.previous.color_view, velocity_slot);
                h
            }
            None => {
                let previous = TaaImage::new(self, size, scene_size);
                TaaHistory {
                    size,
                    scene_size,
                    resources: self.taa_bind_group(&previous.color_view, velocity_slot),
                    previous,
                    current: TaaImage::new(self, size, scene_size),
                    motion: Default::default(),
                    frame: None,
                    usable: false,
                }
            }
        };
        // A mask travels with its own colour and depth, including double draws of one frame. A missing
        // current mask does not discard the old one: a particle that just vanished still needs rejection.
        // Keep ordinary TAA on adapters which cannot create the two-target resolve.
        if self.transmission.target().is_some()
            && self.ensure_named_pipeline(kind, (self.scene_format, VARIANT_TAA_REACTIVE, 1), "reactive_fs")
        {
            h.current.reactive.get_or_insert_with(|| {
                self.device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("spark taa reactive coverage"),
                        size: extent(size),
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: REACTIVE_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            });
        } else {
            h.current.reactive = None;
        }
        h.motion.prepare(self, frame, h.frame != Some(frame), h.usable);
        if !h.usable {
            *params = vec![("blend", vec![1.0])];
        }
        self.taa = Some(h);
    }

    /// Bind group of the temporal pass: params, history (`texture1`) and the velocity buffer
    /// (`texture2`), plus the clamp samplers.
    fn taa_bind_group(&self, history: &wgpu::TextureView, velocity_slot: usize) -> wgpu::BindGroup {
        let velocity = self.post_targets.get(velocity_slot).map_or(&self.white.view, |t| &t.view);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spark taa"),
            layout: &self.shader_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.built_in_post[PostFxKind::Taa as usize].params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(history) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(velocity) },
                // Clamped at the edges of the screen.
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[3]) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.texture_samplers[2]) },
            ],
        })
    }

    /// Forgets the temporal history (TAA image and the previous camera): after a level change, a restart or a camera
    /// cut the last frame shows something else, and mixing it in leaves a ghost image and a motion streak.
    pub(crate) fn forget_history(&mut self) {
        if let Some(h) = &mut self.taa {
            h.frame = None;
            h.usable = false;
            h.motion = Default::default();
        }
        self.camera_history = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::render::{Bloom, PostProcessing, Ssao, Tonemap};

    fn chain_of(p: &PostProcessing, scene: (u32, u32)) -> Vec<(ShaderRef, (u32, u32))> {
        let mut chain: Vec<(ShaderRef, (u32, u32))> = p.passes().into_iter().map(|(k, _)| (ShaderRef::Fx(k), scene)).collect();
        if chain.last().is_none_or(|l| l.1 != scene || l.0 == ShaderRef::Fx(PostFxKind::Taa)) {
            chain.push((ShaderRef::Copy, scene));
        }
        chain
    }

    fn all_on() -> PostProcessing {
        PostProcessing {
            tonemap: Tonemap::Aces,
            bloom: Some(Bloom::default()),
            auto_exposure: Some(spark_core::render::AutoExposure::default()),
            ssao: Some(Ssao::default()),
            motion_blur: Some(spark_core::render::MotionBlur::default()),
            dof: Some(spark_core::render::DepthOfField::default()),
            color_grading: Some(spark_core::render::ColorGrading::default()),
            fxaa: true,
            dither: true,
            taa: true,
            chromatic_aberration: Some(spark_core::render::ChromaticAberration::default()),
            film_grain: Some(spark_core::render::FilmGrain::default()),
            vignette: Some(spark_core::render::Vignette::default()),
        }
    }

    /// The ACES fit: black stays black, 1.0 maps to ~0.62 linear (sRGB ~0.81, not Reinhard's 0.5),
    /// it only grows, and it never exceeds white.
    #[test]
    fn aces_fitted_curve() {
        let black = aces_fitted([0.0; 3]);
        assert_eq!(black, [0.0; 3]);
        let white = aces_fitted([1.0; 3]);
        let encoded = srgb_encode(white[1]);
        assert!((0.79..=0.83).contains(&encoded), "{white:?} -> {encoded}");
        assert!((0.60..=0.64).contains(&white[1]), "linear display value {white:?}");
        let mut last = -1.0;
        let mut x = 0.0;
        while x <= 8.0 {
            let y = aces_fitted([x; 3])[1];
            assert!(y >= last - 1e-6, "not monotonic at {x}: {y} after {last}");
            assert!((0.0..=1.0).contains(&y));
            last = y;
            x += 0.05;
        }
    }

    /// Bloom starts at `threshold - knee`, is at half weight at `threshold` and only passes the
    /// energy above `threshold + knee`; the downsample is exactly half, rounded up.
    #[test]
    fn bloom_threshold_and_downsample() {
        let (t, k) = (0.8, 0.2);
        assert_eq!(bloom_bright([0.5, 0.5, 0.5], t, k), [0.0; 3], "below the knee");
        let mid = bloom_bright([0.8, 0.8, 0.8], t, k);
        assert!((0.0..0.8).contains(&mid[0]), "the knee ramps, not clips: {mid:?}");
        let above = bloom_bright([4.0, 4.0, 4.0], t, k);
        assert!((above[0] - 3.2).abs() < 1e-4, "only the energy over the threshold blooms: {above:?}");
        assert_eq!(half_size((1920, 1080)), (960, 540));
        assert_eq!(half_size((427, 241)), (214, 121));
        assert_eq!(half_size((1, 1)), (1, 1));
        assert_eq!(Plan::bloom_taps(GpuProfile::Desktop), 9);
        assert_eq!(Plan::bloom_taps(GpuProfile::Downlevel), 5);
    }

    /// The TAA resolve clamps history into the neighbourhood bounds, so a stale pixel cannot stay.
    #[test]
    fn taa_clamp_bounds() {
        let (low, high) = ([0.2, 0.4, 0.1], [0.6, 0.8, 0.5]);
        assert_eq!(clamp_history([0.0, 0.0, 0.0], low, high), low, "old black is raised to the box");
        assert_eq!(clamp_history([1.0, 1.0, 1.0], low, high), high, "old white is lowered to the box");
        let inside = [0.3, 0.5, 0.2];
        assert_eq!(clamp_history(inside, low, high), inside, "history inside the box is kept");
    }

    /// The plan follows the settings: one stage per simple effect, the multi-stage effects in their
    /// documented internal order, the velocity pass before TAA, and the final upscale last.
    #[test]
    fn post_pass_order() {
        let p = all_on();
        let kinds: Vec<PostFxKind> = p.passes().into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            kinds,
            [
                PostFxKind::Taa,
                PostFxKind::Ssao,
                PostFxKind::MotionBlur,
                PostFxKind::Dof,
                PostFxKind::Bloom,
                PostFxKind::AutoExposure,
                PostFxKind::ColorGrade,
                PostFxKind::Tonemap,
                PostFxKind::Fxaa,
                PostFxKind::ChromaticAberration,
                PostFxKind::FilmGrain,
                PostFxKind::Vignette,
            ]
        );
        let chain = chain_of(&p, (1280, 720));
        let plan = Plan::build(&chain, GpuProfile::Desktop, (1280, 720), false);
        // The links keep their order; the last stage of each link writes that link's image.
        let mut seen = Vec::new();
        for st in &plan.stages {
            if st.link_end && seen.last() != Some(&st.link) {
                seen.push(st.link);
            }
        }
        assert_eq!(seen.len(), chain.len());
        // Velocity first, then the TAA resolve; bloom has a half-res prefilter and two blurs.
        assert_eq!(plan.stages[0].entry, StageEntry::Velocity);
        assert_eq!(plan.stages[1].entry, StageEntry::Spark);
        let bloom: Vec<&Stage> = plan.stages.iter().filter(|s| s.shader == ShaderRef::Fx(PostFxKind::Bloom)).collect();
        assert_eq!(bloom.len(), 4);
        // The prefilter writes a pool image of half the size; the composite reads the last blur and
        // the full-res image (the previous chain link) and is the only bloom stage at full size.
        assert!(matches!(bloom[0].output, TexRef::Pool(_)));
        assert_eq!(plan.targets.iter().find(|(s, _)| Some(*s) == bloom[0].output.slot()).unwrap().1, (640, 360));
        assert_eq!(bloom[0].size, (640, 360));
        assert_eq!(bloom[3].size, (1280, 720));
        assert_eq!(bloom[3].aux_view, Some(TexRef::Chain(3)));
        assert_eq!(bloom[3].input, bloom[2].output);
        assert!(bloom[1..3].iter().all(|s| s.size == (640, 360)));
        // The velocity image is the slot `prepare_taa` binds, at the scene resolution.
        assert_eq!(plan.velocity, plan.stages[0].output.slot());
        assert_eq!(plan.targets.iter().find(|(s, _)| Some(*s) == plan.velocity).unwrap().1, (1280, 720));
        // The SSAO pair and the final output.
        let ssao: Vec<&Stage> = plan.stages.iter().filter(|s| s.shader == ShaderRef::Fx(PostFxKind::Ssao)).collect();
        assert_eq!(ssao.len(), 2);
        assert_eq!(ssao[0].size, (640, 360));
        assert_eq!(ssao[1].size, (1280, 720));
        assert_eq!(plan.stages.last().unwrap().output, TexRef::Output);
        // Targets are created in slot order, and every internal stage has one.
        assert!(plan.targets.windows(2).all(|w| w[0].0 < w[1].0));
        for st in &plan.stages {
            if let Some(slot) = st.output.slot() {
                assert!(plan.targets.iter().any(|(s, _)| *s == slot), "no target for slot {slot}");
            }
        }
    }

    /// Temporal upscaling: the TAA link reconstructs its low-resolution input at the output size and sharpens there.
    /// The velocity buffer stays at the scene size the scene pass wrote, and the final copy reads the sharpened image.
    #[test]
    fn taa_upscale_resolves_at_output_size() {
        let scene = (853, 480);
        let output = (1280, 720);
        let chain = [(ShaderRef::Fx(PostFxKind::Taa), scene), (ShaderRef::Copy, output)];
        let plan = Plan::build(&chain, GpuProfile::Desktop, output, true);
        let taa: Vec<&Stage> = plan.stages.iter().filter(|s| s.shader == ShaderRef::Fx(PostFxKind::Taa)).collect();
        assert_eq!(taa.len(), 3);
        assert_eq!(taa[0].entry, StageEntry::Velocity);
        assert_eq!(taa[0].size, scene);
        assert_eq!(taa[1].entry, StageEntry::Spark);
        assert_eq!(taa[1].size, output);
        assert!(!taa[1].link_end);
        assert_eq!(taa[2].entry, StageEntry::TaaSharpen);
        assert_eq!(taa[2].size, output);
        assert!(taa[2].link_end);
        assert_eq!(taa[2].input, taa[1].output);
        let resolved = taa[1].output.slot().expect("the resolve writes a pool image");
        assert_eq!(plan.targets.iter().find(|(s, _)| *s == resolved).unwrap().1, output);
        assert_eq!(plan.velocity, taa[0].output.slot());
        assert_eq!(plan.stages.last().unwrap().input, taa[2].output);
        // Without the upscale the resolve is the last stage of its link, at the scene size.
        let native = Plan::build(&chain, GpuProfile::Desktop, output, false);
        let taa: Vec<&Stage> = native.stages.iter().filter(|s| s.shader == ShaderRef::Fx(PostFxKind::Taa)).collect();
        assert_eq!(taa.len(), 2);
        assert!(taa[1].link_end);
        assert_eq!(taa[1].size, scene);
        assert!(native.stages.iter().all(|s| s.entry != StageEntry::TaaSharpen));
    }

    /// The downlevel profile keeps bloom and AO but with fewer passes and less work per pass.
    #[test]
    fn downlevel_plan_degrades_instead_of_disabling() {
        let chain = chain_of(&all_on(), (1920, 1080));
        let desktop = Plan::build(&chain, GpuProfile::Desktop, (1920, 1080), false);
        let down = Plan::build(&chain, GpuProfile::Downlevel, (1920, 1080), false);
        let count = |plan: &Plan, k: PostFxKind| plan.stages.iter().filter(|s| s.shader == ShaderRef::Fx(k)).count();
        assert_eq!(count(&desktop, PostFxKind::Bloom), 4);
        assert_eq!(count(&down, PostFxKind::Bloom), 3, "no second separable pass");
        assert_eq!(down.stages.iter().find(|s| s.entry == StageEntry::BloomBlur).unwrap().aux[2], 5.0);
        assert_eq!(count(&down, PostFxKind::Ssao), 2, "AO still runs, at half resolution");
    }

    /// A static camera: the reprojected uv is the pixel itself, so the resolve is only the history
    /// blend. That must settle to the new frame and never oscillate. CPU mirror of the tap logic; the
    /// GPU path is `taa_smooths_edges_over_frames`.
    #[test]
    fn taa_converges_on_a_static_scene() {
        let fresh = [0.2, 0.6, 0.9];
        let low = [0.0; 3];
        let high = [1.0; 3];
        let mut history = [0.0; 3];
        let mut last = f32::MAX;
        let mut delta = f32::MAX;
        for _ in 0..128 {
            // `params.blend = 0.1`: 10% of the new frame, 90% of the history.
            let mixed = std::array::from_fn(|c| 0.9 * history[c] + 0.1 * fresh[c]);
            let next = clamp_history(mixed, low, high);
            delta = next.iter().zip(history).map(|(n, h)| (n - h).abs()).fold(0.0, f32::max);
            assert!(delta <= last + 1e-7, "the history oscillates: {delta} after {last}");
            last = delta;
            history = next;
        }
        assert!(delta < 1e-3, "the history did not settle: {delta}");
        for (h, f) in history.iter().zip(fresh) {
            assert!((h - f).abs() < 1e-3, "history {history:?} is not the new frame {fresh:?}");
        }
    }
}
