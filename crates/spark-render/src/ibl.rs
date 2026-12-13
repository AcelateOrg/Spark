//! Image-based lighting: the scene sky prefiltered on the CPU into the maps a metallic-roughness
//! surface needs.
//!
//! * an irradiance cube (`IBL_DIFFUSE_SIZE`) holding `E / PI` per direction, so a Lambert surface
//!   multiplies it by its albedo and nothing else;
//! * a GGX-prefiltered specular cube (`IBL_SPECULAR_SIZE`, one mip per roughness level): mip 0 is
//!   the mirror image, the last mip the fully rough lobe;
//! * the split-sum BRDF lookup table (`IBL_LUT_SIZE`): x = `NdotV`, y = roughness, rg = (A, B) so
//!   that `F0 * A + B` scales the prefiltered specular. The remaining channels hold Charlie
//!   directional albedo and masking, so the fabric layer needs no extra texture binding.
//!
//! Everything is generated from the `Sky` the scene actually has (the gradient mixed with its
//! cubemap, exactly like `sky_color`), never from a built-in environment, and regenerated when
//! that sky's colors, blend or cubemap changes — and only while the sky's `lighting` is on: at 0
//! the shaders ignore the maps, so no prefilter runs and the existing maps stay disabled. The CPU
//! work is a few hundred thousand texture reads on a change, not per frame.
//!
//! The shading half lives in `spark-core/src/shaders/sky.wgsl` (`ibl_diffuse`, `ibl_specular`,
//! `ibl_brdf`) and `surface.wgsl` (`pbr_direct`, `pbr_ambient`); the formulas here are the CPU
//! mirror used by the tests.

use spark_core::{Assets, CubemapId, ImageData, Sky};

use crate::renderer::Renderer;
use crate::resources::GpuCube;

/// Face size of the diffuse (irradiance) cube. Irradiance is a cosine convolution: 8x8 per face is
/// smooth enough that the error is far below one 8-bit step.
pub(crate) use crate::limits::IBL_DIFFUSE_SIZE;
/// Mip levels at the live size: 32 .. 1.
pub(crate) use crate::limits::IBL_LIVE_SPECULAR_MIPS;
/// Face size of the specular cube for a sky that keeps changing (an atmosphere following the sun): a quarter of the
/// texels, so the CPU prefilter costs a few milliseconds instead of twenty; the sky it reflects is a smooth gradient.
pub(crate) use crate::limits::IBL_LIVE_SPECULAR_SIZE;
/// Mip levels of the specular cube: 64, 32, 16, 8, 4, 2, 1.
pub(crate) use crate::limits::IBL_SPECULAR_MIPS;
/// Face size of the prefiltered specular cube.
pub(crate) use crate::limits::IBL_SPECULAR_SIZE;
/// A sky prefiltered again within this many frames of the last time counts as live.
const LIVE_WINDOW_FRAMES: u64 = 120;
/// Side of the split-sum BRDF lookup table.
pub(crate) use crate::limits::IBL_LUT_SIZE;
/// Cosine-weighted samples per irradiance texel.
const DIFFUSE_SAMPLES: usize = 32;
/// GGX samples per specular texel (mip 0 is a mirror: one sample).
const SPECULAR_SAMPLES: usize = 32;
/// BRDF LUT samples per texel.
const LUT_SAMPLES: usize = 64;
/// Cubemap sky faces are downsampled to at most this size before prefiltering: the maps are tiny,
/// and this keeps the transient CPU copy of a 1k photo sky cheap.
const MAX_CUBE_SOURCE: u32 = 128;

/// What the current IBL maps were made from. `None` = no sky (or none generated yet).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IblKey {
    top: [u32; 3],
    bottom: [u32; 3],
    blend: u32,
    cube: Option<u64>,
    /// 1 when the sky's `lighting` is above 0, 0 when it is off. Not the strength itself: the shader
    /// scales the maps by it, so any value above 0 prefiltered the same environment.
    lighting: u32,
}

impl IblKey {
    pub(crate) fn new(sky: &Sky, cube: Option<u64>) -> Self {
        let top = sky.top.to_linear();
        let bottom = sky.bottom.to_linear();
        let blend = if cube.is_some() && sky.blend > 0.0 { sky.blend.clamp(0.0, 1.0) } else { 0.0 };
        Self {
            top: [top[0].to_bits(), top[1].to_bits(), top[2].to_bits()],
            bottom: [bottom[0].to_bits(), bottom[1].to_bits(), bottom[2].to_bits()],
            blend: blend.to_bits(),
            cube,
            lighting: u32::from(sky.lighting > 0.0),
        }
    }

    /// Whether the sky wants image-based lighting. At 0 the shaders read `sky_color` / ambient instead
    /// (`frame.sky.z > 0.0` in `surface.wgsl` and `sky.wgsl`), so the maps would never be sampled.
    pub(crate) fn is_lit(&self) -> bool {
        self.lighting != 0
    }
}

/// The GPU side of the IBL: two cubes, the BRDF LUT and the key of the sky they came from.
pub(crate) struct Ibl {
    pub(crate) diffuse: GpuCube,
    pub(crate) specular: GpuCube,
    pub(crate) lut: wgpu::TextureView,
    _lut: wgpu::Texture,
    pub(crate) key: Option<IblKey>,
    /// The maps hold the current sky (0 otherwise: the shader then uses `sky_color` / ambient).
    pub(crate) enabled: bool,
    /// Bumped whenever the maps are rebuilt, so the frame bind group is recreated.
    pub(crate) generation: u64,
    /// `Rgba16Float` on a device that can filter it, `Rgba8Unorm` otherwise.
    pub(crate) format: wgpu::TextureFormat,
    /// The world frame of the last prefilter: a sky that changes again soon after gets the cheaper live size.
    pub(crate) last_frame: Option<u64>,
    /// Face size of the current specular cube (the live size while the sky keeps changing).
    pub(crate) specular_size: u32,
}

impl Ibl {
    /// Empty maps (1x1 black cubes) and the BRDF LUT, which never depends on the sky.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let black: Vec<[f32; 4]> = vec![[0.0, 0.0, 0.0, 1.0]; 6];
        let levels = std::slice::from_ref(&black);
        let diffuse = upload_cube(device, queue, "spark ibl diffuse", 1, format, levels);
        let specular = upload_cube(device, queue, "spark ibl specular", 1, format, levels);
        let (lut, lut_view) = upload_2d(device, queue, "spark ibl brdf", IBL_LUT_SIZE, format, &brdf_lut(IBL_LUT_SIZE));
        Self {
            diffuse,
            specular,
            lut: lut_view,
            _lut: lut,
            key: None,
            enabled: false,
            generation: 0,
            format,
            last_frame: None,
            specular_size: IBL_SPECULAR_SIZE,
        }
    }
}

impl Renderer {
    /// Rebuilds the irradiance / specular cubes when the sky they were prefiltered from changed
    /// (its colors, the cubemap blend, or the cubemap itself). Called once per frame, before the
    /// frame bind group decides whether it has to be recreated.
    pub(crate) fn sync_ibl(&mut self, assets: &Assets, sky: Option<Sky>, cube: Option<CubemapId>, frame: u64) {
        let Some(sky) = sky else {
            if self.ibl.key.is_some() || self.ibl.enabled {
                self.ibl.key = None;
                self.ibl.enabled = false;
                self.ibl.generation = self.ibl.generation.wrapping_add(1);
                self.frame_group_stale = true;
            }
            return;
        };
        // Only a cubemap whose faces actually exist can be part of the key: one that is still
        // loading must not pin the maps to a sky that ignored it.
        let cube = cube.filter(|&c| assets.cubemap(c).is_some());
        let key = IblKey::new(&sky, cube.map(|c| assets.cubemap_uid(c)));
        // Maps made at the live size are redone at full size once the sky has been still for a while.
        let settled = self.ibl.specular_size < IBL_SPECULAR_SIZE
            && self.ibl.last_frame.is_some_and(|last| frame.saturating_sub(last) > LIVE_WINDOW_FRAMES);
        if self.ibl.key == Some(key) && !settled {
            return;
        }
        // Lighting 0 disables the maps in the shaders, so prefiltering now would be CPU work nothing samples: store
        // the key (turning lighting back on must regenerate) and leave the existing maps disabled. They are kept, not
        // replaced: a sky that turns its lighting back on regenerates from the new key.
        if !key.is_lit() {
            let was_enabled = self.ibl.enabled;
            self.ibl.key = Some(key);
            self.ibl.enabled = false;
            if was_enabled {
                // The frame bind group was built from the enabled maps.
                self.ibl.generation = self.ibl.generation.wrapping_add(1);
                self.frame_group_stale = true;
            }
            return;
        }
        let source = SkySource::new(&sky, cube.and_then(|c| assets.cubemap(c)));
        let diffuse = upload_cube(
            &self.device,
            &self.queue,
            "spark ibl diffuse",
            IBL_DIFFUSE_SIZE,
            self.ibl.format,
            std::slice::from_ref(&irradiance(&source, IBL_DIFFUSE_SIZE)),
        );
        let live = self.ibl.key != Some(key) && self.ibl.last_frame.is_some_and(|last| frame.saturating_sub(last) <= LIVE_WINDOW_FRAMES);
        let (size, mips) = if live { (IBL_LIVE_SPECULAR_SIZE, IBL_LIVE_SPECULAR_MIPS) } else { (IBL_SPECULAR_SIZE, IBL_SPECULAR_MIPS) };
        self.ibl.last_frame = Some(frame);
        self.ibl.specular_size = size;
        let levels = specular(&source, size, mips);
        let specular = upload_cube(&self.device, &self.queue, "spark ibl specular", size, self.ibl.format, &levels);
        self.ibl.diffuse = diffuse;
        self.ibl.specular = specular;
        self.ibl.key = Some(key);
        self.ibl.enabled = true;
        self.ibl.generation = self.ibl.generation.wrapping_add(1);
        // The bind group holds the old views.
        self.frame_group_stale = true;
    }
}

/// A cubemap the prefilter can read: `sample` returns linear light arriving from a direction.
///
/// Both the scene sky (gradient mixed with its cubemap) and a reflection probe's captured cube implement it, so the
/// irradiance / specular code and its tests serve both.
pub(crate) trait CubeEnvironment {
    fn sample(&self, dir: [f32; 3]) -> [f32; 3];
}

/// The scene sky as the prefilter reads it: the gradient mixed with its cubemap, before the
/// `lighting` strength (the shader applies that, so changing the strength above 0 alone is free;
/// 0 turns the maps off and skips the prefilter entirely).
pub(crate) struct SkySource {
    top: [f32; 3],
    bottom: [f32; 3],
    cube: Option<CubeSource>,
    blend: f32,
}

impl SkySource {
    pub(crate) fn new(sky: &Sky, faces: Option<&[ImageData; 6]>) -> Self {
        let top = sky.top.to_linear();
        let bottom = sky.bottom.to_linear();
        let blend = sky.blend.clamp(0.0, 1.0);
        let cube = faces.filter(|_| blend > 0.0).and_then(CubeSource::new);
        let blend = if cube.is_some() { blend } else { 0.0 };
        Self { top: [top[0], top[1], top[2]], bottom: [bottom[0], bottom[1], bottom[2]], cube, blend }
    }
}

impl CubeEnvironment for SkySource {
    /// Light arriving from `dir`, matching `sky_color(dir, blur)` in `sky.wgsl`.
    fn sample(&self, dir: [f32; 3]) -> [f32; 3] {
        let d = normalize(dir);
        let t = (d[1] * 0.5 + 0.5).clamp(0.0, 1.0);
        let mut c = lerp3(self.bottom, self.top, t);
        if let Some(cube) = &self.cube {
            c = lerp3(c, cube.sample(d), self.blend);
        }
        c
    }
}

/// A `[ImageData; 6]`-shaped cubemap decoded to linear RGB. It is box-filtered down to at most
/// [`MAX_CUBE_SOURCE`] pixels per face because the prefilter only ever reads it through a wide lobe.
pub(crate) struct CubeSource {
    size: u32,
    /// Six faces, each `size * size` texels row by row, in `CUBE_FACES` order.
    faces: Vec<Vec<[f32; 3]>>,
}

impl CubeSource {
    /// A source from already-linear faces, each `size * size` texels row by row, in `CUBE_FACES` order. Used by
    /// reflection probes, whose capture is read back as float / linear colour.
    pub(crate) fn from_linear(size: u32, faces: Vec<Vec<[f32; 3]>>) -> Option<Self> {
        if size == 0 || faces.len() != 6 || faces.iter().any(|f| f.len() != (size * size) as usize) {
            return None;
        }
        Some(Self { size, faces })
    }

    fn new(faces: &[ImageData; 6]) -> Option<Self> {
        let side = faces[0].width;
        if side == 0 || faces.iter().any(|f| f.width != side || f.height != side || f.pixels.len() < (side * side * 4) as usize) {
            return None;
        }
        let step = side.div_ceil(MAX_CUBE_SOURCE).max(1);
        let size = side.div_ceil(step).max(1);
        let mut out = Vec::with_capacity(6);
        for face in faces {
            let mut texels = Vec::with_capacity((size * size) as usize);
            for y in 0..size {
                for x in 0..size {
                    let mut rgb = [0.0f32; 3];
                    for sy in 0..step {
                        for sx in 0..step {
                            let px = (x * step + sx).min(side - 1) as usize;
                            let py = (y * step + sy).min(side - 1) as usize;
                            let at = (py * side as usize + px) * 4;
                            rgb[0] += srgb8_to_linear(face.pixels[at]);
                            rgb[1] += srgb8_to_linear(face.pixels[at + 1]);
                            rgb[2] += srgb8_to_linear(face.pixels[at + 2]);
                        }
                    }
                    let n = (step * step) as f32;
                    texels.push([rgb[0] / n, rgb[1] / n, rgb[2] / n]);
                }
            }
            out.push(texels);
        }
        Some(Self { size, faces: out })
    }
}

impl CubeEnvironment for CubeSource {
    /// Bilinear sample of the (downsampled) face `dir` points at.
    fn sample(&self, dir: [f32; 3]) -> [f32; 3] {
        let (face, u, v) = face_uv(dir);
        let size = self.size as f32;
        let fx = (u * size - 0.5).max(0.0);
        let fy = (v * size - 0.5).max(0.0);
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let last = self.size as i32 - 1;
        let texels = &self.faces[face];
        let at = |x: i32, y: i32| texels[(y.clamp(0, last) as u32 * self.size + x.clamp(0, last) as u32) as usize];
        let (a, b) = (at(x0, y0), at(x0 + 1, y0));
        let (c, d) = (at(x0, y0 + 1), at(x0 + 1, y0 + 1));
        let top = lerp3(a, b, tx);
        let bottom = lerp3(c, d, tx);
        lerp3(top, bottom, ty)
    }
}

/// Irradiance / PI per texel: six faces, `size * size` texels each, in face order. A Lambert
/// surface multiplies this by its albedo (no extra 1/PI).
pub(crate) fn irradiance<S: CubeEnvironment + ?Sized>(source: &S, size: u32) -> Vec<[f32; 4]> {
    // The local cosine-weighted hemisphere is the same at every texel. Its average is E / PI.
    let samples: [_; DIFFUSE_SAMPLES] = std::array::from_fn(|i| {
        let xi = hammersley(i as u32, DIFFUSE_SAMPLES as u32);
        let phi = std::f32::consts::TAU * xi[0];
        let cos_theta = (1.0 - xi[1]).sqrt();
        let sin_theta = xi[1].sqrt();
        [sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta]
    });
    let mut out = Vec::with_capacity((6 * size * size) as usize);
    for face in 0..6 {
        for y in 0..size {
            for x in 0..size {
                let n = face_direction(face, (x as f32 + 0.5) / size as f32, (y as f32 + 0.5) / size as f32);
                let (t, b) = tangent_frame(n);
                let mut sum = [0.0f32; 3];
                for &local in &samples {
                    let d = direction(t, b, n, local);
                    let c = source.sample(d);
                    sum = [sum[0] + c[0], sum[1] + c[1], sum[2] + c[2]];
                }
                let inv = 1.0 / DIFFUSE_SAMPLES as f32;
                out.push([sum[0] * inv, sum[1] * inv, sum[2] * inv, 1.0]);
            }
        }
    }
    out
}

/// GGX half vectors in the tangent frame depend only on roughness and sample index. Build once
/// per non-mirror mip or LUT row; keep the same directions and summation order for every texel.
fn ggx_samples<const N: usize>(alpha: f32) -> [[f32; 3]; N] {
    let a2 = alpha * alpha;
    std::array::from_fn(|i| {
        let xi = hammersley(i as u32, N as u32);
        let phi = std::f32::consts::TAU * xi[0];
        let cos_theta = ((1.0 - xi[1]) / (1.0 + (a2 - 1.0) * xi[1]).max(1e-6)).max(0.0).sqrt();
        let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
        [sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta]
    })
}

/// GGX-prefiltered specular: one mip per roughness level, `size` halving down to 1x1. Mip 0 is the
/// mirror image of the sky. The shader picks a mip by roughness (see `ibl_specular` in `sky.wgsl`).
pub(crate) fn specular<S: CubeEnvironment + ?Sized>(source: &S, size: u32, mips: u32) -> Vec<Vec<[f32; 4]>> {
    debug_assert!(mips >= 1, "at least one mip");
    debug_assert!(mips <= 32 - size.max(1).leading_zeros(), "one mip per halving");
    let mut levels = Vec::with_capacity(mips as usize);
    for mip in 0..mips {
        let n = (size >> mip).max(1);
        let roughness = if mips <= 1 { 0.0 } else { mip as f32 / (mips - 1) as f32 };
        let samples = (mip > 0).then(|| ggx_samples::<SPECULAR_SAMPLES>((roughness * roughness).max(1e-6)));
        let mut level = Vec::with_capacity((6 * n * n) as usize);
        for face in 0..6 {
            for y in 0..n {
                for x in 0..n {
                    let dir = face_direction(face, (x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32);
                    let c = match &samples {
                        None => source.sample(dir),
                        Some(local) => prefilter_specular(source, dir, local),
                    };
                    level.push([c[0], c[1], c[2], 1.0]);
                }
            }
        }
        levels.push(level);
    }
    levels
}

/// Monochrome-friendly GGX lobe around `n`: average of the sky over the GGX
/// distribution seen from `V = N`, weighted by `NdotL` (the standard prefilter, Karis).
fn prefilter_specular<S: CubeEnvironment + ?Sized>(source: &S, n: [f32; 3], samples: &[[f32; 3]]) -> [f32; 3] {
    let (t, b) = tangent_frame(n);
    let mut sum = [0.0f32; 3];
    let mut weight = 0.0;
    for &local in samples {
        let h = direction(t, b, n, local);
        // L = reflect(-V, H) with V = N.
        let v_dot_h = dot(n, h);
        let l = [2.0 * v_dot_h * h[0] - n[0], 2.0 * v_dot_h * h[1] - n[1], 2.0 * v_dot_h * h[2] - n[2]];
        let n_dot_l = dot(n, l);
        if n_dot_l > 0.0 {
            let c = source.sample(l);
            sum = [sum[0] + c[0] * n_dot_l, sum[1] + c[1] * n_dot_l, sum[2] + c[2] * n_dot_l];
            weight += n_dot_l;
        }
    }
    if weight <= 1e-6 {
        return source.sample(n);
    }
    [sum[0] / weight, sum[1] / weight, sum[2] / weight]
}

/// KHR_materials_sheen: Estevez/Kulla masking fit. Computing Lambda on the CPU
/// keeps exp/pow out of the per-light shader and works with the RGBA8 LUT fallback.
fn charlie_lambda(cosine: f32, alpha: f32) -> f32 {
    let t = (1.0 - alpha).powi(2);
    let mix = |a: f32, b: f32| a + (b - a) * t;
    let fit = |x: f32| {
        let denom = 1.0 + mix(3.82987, 3.32435) * x.powf(mix(0.19823, 0.16801));
        mix(21.5473, 25.3245) / denom + mix(-1.97760, -1.27393) * x + mix(-4.32054, -4.85967)
    };
    let log_lambda = if cosine < 0.5 { fit(cosine) } else { 2.0 * fit(0.5) - fit(1.0 - cosine) };
    log_lambda.exp()
}

/// Integrate D * V * NdotL over the hemisphere. The cosine cancels that of V;
/// uniform solid-angle samples cancel D's 2 pi. Reuse light directions and Lambda
/// across a whole roughness row; the blue and alpha channels are otherwise unused.
fn charlie_row(alpha: f32) -> impl Fn([f32; 3]) -> [f32; 2] {
    const N: usize = 128;
    let inv = 1.0 / alpha;
    let lights: [[f32; 3]; N] = std::array::from_fn(|i| {
        let [z, angle] = hammersley(i as u32, N as u32);
        let half_step = 0.5 / N as f32;
        let z = z + half_step;
        // The view lies on the XZ plane, so both halves of the azimuth give the same result.
        let x = (1.0 - z * z).sqrt() * (std::f32::consts::PI * (angle + half_step)).cos();
        [x, z, charlie_lambda(z, alpha)]
    });
    move |v| {
        let lambda = charlie_lambda(v[2], alpha);
        let mut sum = 0.0;
        for &[x, z, light_lambda] in &lights {
            let v_dot_l = v[0] * x + v[2] * z;
            let cos2_h = (v[2] + z).powi(2) / (2.0 * (1.0 + v_dot_l)).max(1e-8);
            sum += (1.0 - cos2_h).max(0.0).powf(0.5 * inv) / (1.0 + lambda + light_lambda);
        }
        let albedo = sum * (2.0 + inv) / (4.0 * v[2] * N as f32);
        [albedo.clamp(0.0, 1.0), 1.0 / (1.0 + lambda)]
    }
}

/// Split-sum environment BRDF: `F0 * A + B` scales a prefiltered specular sample. x = `NdotV`,
/// y = roughness; both in `(0, 1]`. The shader samples this table with `frame`'s sky sampler.
pub(crate) fn brdf_lut(size: u32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        let roughness = (y as f32 + 0.5) / size as f32;
        let alpha = (roughness * roughness).max(1e-6);
        let samples = ggx_samples::<LUT_SAMPLES>(alpha);
        let charlie = charlie_row(alpha.max(0.01));
        for x in 0..size {
            let n_dot_v = ((x as f32 + 0.5) / size as f32).clamp(1e-4, 1.0);
            let v = [(1.0 - n_dot_v * n_dot_v).sqrt(), 0.0, n_dot_v];
            let mut a = 0.0f32;
            let mut b = 0.0f32;
            for &h in &samples {
                let v_dot_h = dot(v, h).max(0.0);
                let l = [2.0 * v_dot_h * h[0] - v[0], 2.0 * v_dot_h * h[1] - v[1], 2.0 * v_dot_h * h[2] - v[2]];
                let n_dot_l = l[2];
                let n_dot_h = h[2];
                if n_dot_l <= 0.0 || n_dot_h <= 1e-6 {
                    continue;
                }
                // G * VdotH / (NdotH * NdotV): geometry without the 1/(4 NdotV NdotL) that the
                // visibility term already carries.
                let g_vis = 4.0 * n_dot_l * visibility_smith(n_dot_v, n_dot_l, alpha) * v_dot_h / n_dot_h;
                let fc = (1.0 - v_dot_h).clamp(0.0, 1.0).powi(5);
                a += (1.0 - fc) * g_vis;
                b += fc * g_vis;
            }
            // The split-sum table is an energy split: f32 accumulation can overshoot 1.0 by a few
            // ulps at the mirror corner, so clamp to the range the shader samples.
            let inv = 1.0 / LUT_SAMPLES as f32;
            let a = (a * inv).clamp(0.0, 1.0);
            let b = (b * inv).clamp(0.0, 1.0 - a);
            let [albedo, masking] = charlie(v);
            out.push([a, b, albedo, masking]);
        }
    }
    out
}

// ─── BRDF mirror (keep in sync with `surface.wgsl`) ───────────

/// GGX / Trowbridge-Reitz normal distribution, `alpha = perceptual_roughness^2`.
#[cfg(test)]
pub(crate) fn distribution_ggx(n_dot_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    a2 / (std::f32::consts::PI * d * d).max(1e-7)
}

/// Height-correlated Smith visibility (Heitz 2014): `G / (4 NdotV NdotL)` in one term.
pub(crate) fn visibility_smith(n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = n_dot_l * (n_dot_v * n_dot_v * (1.0 - a2) + a2).max(0.0).sqrt();
    let gl = n_dot_v * (n_dot_l * n_dot_l * (1.0 - a2) + a2).max(0.0).sqrt();
    0.5 / (gv + gl).max(1e-7)
}

/// Schlick Fresnel for a scalar `F0` (the shader version is `vec3`).
#[cfg(test)]
pub(crate) fn fresnel_schlick(cos_theta: f32, f0: f32) -> f32 {
    f0 + (1.0 - f0) * (1.0 - cos_theta).clamp(0.0, 1.0).powi(5)
}

// ─── Sampling helpers ─────────────────────────────────────────

fn hammersley(i: u32, n: u32) -> [f32; 2] {
    [i as f32 / n as f32, radical_inverse_vdc(i)]
}

/// Van der Corput radical inverse in base 2 (bit reversal).
fn radical_inverse_vdc(bits: u32) -> f32 {
    // The masked swaps below are exactly a 32-bit reversal; 1/2^32 turns the reversed word into 0..1.
    bits.reverse_bits() as f32 * 2.328_306_4e-10
}

/// A tangent frame around `n`: two unit vectors perpendicular to each other and to `n`.
fn tangent_frame(n: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let up = if n[1].abs() < 0.999 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let t = normalize(cross(up, n));
    (t, cross(n, t))
}

fn direction(t: [f32; 3], b: [f32; 3], n: [f32; 3], local: [f32; 3]) -> [f32; 3] {
    [
        t[0] * local[0] + b[0] * local[1] + n[0] * local[2],
        t[1] * local[0] + b[1] * local[1] + n[1] * local[2],
        t[2] * local[0] + b[2] * local[1] + n[2] * local[2],
    ]
}

/// Face (+X, -X, +Y, -Y, +Z, -Z), u and v in `0..1` (v = row 0 at the top of the face image),
/// following the cube coordinate convention shared with `texture_cube` (D3D / GL table).
fn face_uv(d: [f32; 3]) -> (usize, f32, f32) {
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    let (face, sc, tc, ma) = if ax >= ay && ax >= az {
        if d[0] > 0.0 { (0, -d[2], -d[1], ax) } else { (1, d[2], -d[1], ax) }
    } else if ay >= az {
        if d[1] > 0.0 { (2, d[0], d[2], ay) } else { (3, d[0], -d[2], ay) }
    } else if d[2] > 0.0 {
        (4, d[0], -d[1], az)
    } else {
        (5, -d[0], -d[1], az)
    };
    let inv = 1.0 / ma.max(1e-8);
    (face, 0.5 * (sc * inv + 1.0), 0.5 * (tc * inv + 1.0))
}

/// Inverse of [`face_uv`]: the direction through texel (`u`, `v`) of `face`.
fn face_direction(face: usize, u: f32, v: f32) -> [f32; 3] {
    let sc = 2.0 * u - 1.0;
    let tc = 2.0 * v - 1.0;
    match face {
        0 => normalize([1.0, -tc, -sc]),
        1 => normalize([-1.0, -tc, sc]),
        2 => normalize([sc, 1.0, tc]),
        3 => normalize([sc, -1.0, -tc]),
        4 => normalize([sc, -tc, 1.0]),
        _ => normalize([-sc, -tc, -1.0]),
    }
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-8 { [0.0, 1.0, 0.0] } else { [v[0] / len, v[1] / len, v[2] / len] }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

pub(crate) fn srgb8_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

// ─── GPU upload ───────────────────────────────────────────────

/// Uploads `levels` (one per mip, each face-major: six `n * n` blocks) as a cube with exactly that
/// many mips. No mip generation: every level is already filtered.
pub(crate) fn upload_cube(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u32,
    format: wgpu::TextureFormat,
    levels: &[Vec<[f32; 4]>],
) -> GpuCube {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    write_levels(queue, &texture, levels);
    let view =
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
    GpuCube { view, mips: levels.len() as u32 }
}

fn upload_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u32,
    format: wgpu::TextureFormat,
    texels: &[[f32; 4]],
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let level = texels.to_vec();
    write_levels(queue, &texture, std::slice::from_ref(&level));
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn write_levels(queue: &wgpu::Queue, texture: &wgpu::Texture, levels: &[Vec<[f32; 4]>]) {
    let format = texture.format();
    for (level, texels) in levels.iter().enumerate() {
        let n = (texture.width() >> level).max(1);
        let bytes = encode_texels(texels, format);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n * bytes_per_texel(format)), rows_per_image: Some(n) },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: texture.depth_or_array_layers() },
        );
    }
}

/// Uploads a whole cube (`levels` face-major, one per mip) into `base_layer .. base_layer + 6` of a cube-array
/// texture. A reflection probe owns six consecutive layers of the shared array.
pub(crate) fn write_cube_array_levels(queue: &wgpu::Queue, texture: &wgpu::Texture, base_layer: u32, levels: &[Vec<[f32; 4]>]) {
    let format = texture.format();
    for (level, texels) in levels.iter().enumerate() {
        let n = (texture.width() >> level).max(1);
        let bytes = encode_texels(texels, format);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d { x: 0, y: 0, z: base_layer },
                aspect: wgpu::TextureAspect::All,
            },
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n * bytes_per_texel(format)), rows_per_image: Some(n) },
            wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 6 },
        );
    }
}

pub(crate) fn bytes_per_texel(format: wgpu::TextureFormat) -> u32 {
    match format {
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    }
}

pub(crate) fn encode_texels(texels: &[[f32; 4]], format: wgpu::TextureFormat) -> Vec<u8> {
    match format {
        wgpu::TextureFormat::Rgba16Float => {
            let mut out = Vec::with_capacity(texels.len() * 8);
            for t in texels {
                for c in t {
                    out.extend_from_slice(&f32_to_half(*c).to_le_bytes());
                }
            }
            out
        }
        _ => {
            let mut out = Vec::with_capacity(texels.len() * 4);
            for t in texels {
                for c in t {
                    out.push((c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
                }
            }
            out
        }
    }
}

/// IEEE 754 binary32 to binary16, round to nearest (ties up). Enough for color and (A, B).
pub(crate) fn f32_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x007f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - exp);
        let mut h = (m >> 13) as u16;
        if m & 0x1000 != 0 {
            h += 1;
        }
        return sign | h;
    }
    if exp >= 31 {
        // Infinity, or a quiet NaN with a non-zero payload.
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let mut h = ((exp as u16) << 10) | ((mant >> 13) as u16);
    if mant & 0x1000 != 0 {
        h += 1;
    }
    sign | h
}

/// Inverse of [`f32_to_half`], for reading a captured probe back (and for tests that read an IBL map back).
pub(crate) fn half_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x03ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut e: i32 = 127 - 15 + 1;
            let mut m = mant;
            while m & 0x0400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x03ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::Color;

    const PI: f32 = std::f32::consts::PI;

    fn gradient(top: Color, bottom: Color) -> SkySource {
        SkySource::new(&Sky::gradient(top, bottom).with_lighting(1.0), None)
    }

    /// One face of a generated map, mean linear rgb and how much the texels differ across the face.
    fn face_stats(texels: &[[f32; 4]], face: usize, size: u32) -> ([f32; 3], f32) {
        let start = face * (size * size) as usize;
        let slice = &texels[start..start + (size * size) as usize];
        let n = slice.len() as f32;
        let mean = slice.iter().fold([0.0f32; 3], |a, t| [a[0] + t[0] / n, a[1] + t[1] / n, a[2] + t[2] / n]);
        let spread = slice.iter().map(|t| (t[0] - mean[0]).abs()).fold(0.0, f32::max);
        (mean, spread)
    }

    /// A cosine convolution of a constant sky is that constant: irradiance does not add or lose
    /// energy and does not tint anything. (The sky is linear light, so the expected value is the
    /// linear color, not the sRGB one.)
    #[test]
    fn irradiance_of_a_constant_sky_is_that_sky() {
        let gray = Color::rgb(0.5, 0.5, 0.5);
        let sky = gradient(gray, gray);
        let expected = gray.to_linear();
        for c in irradiance(&sky, 4) {
            for (a, b) in c.iter().zip(expected.iter()) {
                assert!((a - b).abs() < 0.02, "{c:?} expected {expected:?}");
            }
        }
    }

    /// The irradiance map is the sky convolved over the hemisphere: an up-facing surface sees the
    /// bright top of the gradient, a down-facing one the dark bottom.
    #[test]
    fn irradiance_follows_the_gradient() {
        let sky = gradient(Color::WHITE, Color::BLACK);
        let map = irradiance(&sky, 4);
        let (up, _) = face_stats(&map, 2, 4); // +Y
        let (down, _) = face_stats(&map, 3, 4); // -Y
        assert!(up[0] > 0.75, "up-facing irradiance: {up:?}");
        assert!(down[0] < 0.35, "down-facing irradiance: {down:?}");
        // A horizon direction is between the two.
        let (side, _) = face_stats(&map, 0, 4); // +X
        assert!(side[0] > down[0] && side[0] < up[0], "{side:?}");
    }

    /// The production specular map is a full cube mip chain: 6 faces of 64x64 halving to 1x1.
    #[test]
    fn specular_chain_has_the_documented_size() {
        assert_eq!(IBL_DIFFUSE_SIZE, 8);
        assert_eq!(IBL_SPECULAR_SIZE, 64);
        assert_eq!(IBL_SPECULAR_MIPS, 7);
        assert_eq!(IBL_SPECULAR_SIZE >> (IBL_SPECULAR_MIPS - 1), 1);
        assert_eq!(IBL_LUT_SIZE, 32);
        let levels = specular(&gradient(Color::WHITE, Color::BLACK), IBL_SPECULAR_SIZE, IBL_SPECULAR_MIPS);
        assert_eq!(levels.len(), IBL_SPECULAR_MIPS as usize);
        for (mip, level) in levels.iter().enumerate() {
            let n = (IBL_SPECULAR_SIZE >> mip).max(1);
            assert_eq!(level.len(), (6 * n * n) as usize, "mip {mip}");
        }
    }

    /// One texel of one face of a generated level: face-major, then rows from the top of the face.
    fn texel(level: &[[f32; 4]], face: usize, size: u32, x: u32, y: u32) -> [f32; 4] {
        level[face * (size * size) as usize + (y * size + x) as usize]
    }

    /// Bilinear sample of one face of a generated level at `(u, v)` in 0..1 (v = row 0 at the top of the
    /// face, the convention `face_uv` uses). The centre of the +Y face is the +Y direction itself on every mip,
    /// at any resolution: on an odd face it is exactly one texel, on an even one the four centre texels interpolate.
    fn sample_face(level: &[[f32; 4]], face: usize, size: u32, u: f32, v: f32) -> [f32; 4] {
        let at = |x: i32, y: i32| texel(level, face, size, x.clamp(0, size as i32 - 1) as u32, y.clamp(0, size as i32 - 1) as u32);
        let (fx, fy) = (u * size as f32 - 0.5, v * size as f32 - 0.5);
        let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let lerp = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
        let top = lerp(at(x0, y0), at(x0 + 1, y0), tx);
        let bottom = lerp(at(x0, y0 + 1), at(x0 + 1, y0 + 1), tx);
        lerp(top, bottom, ty)
    }

    /// The GGX prefilter with an independent, much larger sample count: the closed-form lobe at 8192 Hammersley
    /// samples. It deliberately does not share `SPECULAR_SAMPLES`, so the generated map must land near it.
    fn prefilter_reference(source: &SkySource, n: [f32; 3], roughness: f32) -> [f32; 3] {
        const REFERENCE_SAMPLES: u32 = 8192;
        let alpha = (roughness * roughness).max(1e-6);
        let a2 = alpha * alpha;
        let (t, b) = tangent_frame(n);
        let mut sum = [0.0f32; 3];
        let mut weight = 0.0;
        for i in 0..REFERENCE_SAMPLES {
            let xi = hammersley(i, REFERENCE_SAMPLES);
            let phi = std::f32::consts::TAU * xi[0];
            let cos_theta = ((1.0 - xi[1]) / (1.0 + (a2 - 1.0) * xi[1]).max(1e-6)).max(0.0).sqrt();
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            let local = [sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta];
            let h = direction(t, b, n, local);
            let v_dot_h = dot(n, h);
            let l = [2.0 * v_dot_h * h[0] - n[0], 2.0 * v_dot_h * h[1] - n[1], 2.0 * v_dot_h * h[2] - n[2]];
            let n_dot_l = dot(n, l);
            if n_dot_l > 0.0 {
                let c = source.sample(l);
                sum = [sum[0] + c[0] * n_dot_l, sum[1] + c[1] * n_dot_l, sum[2] + c[2] * n_dot_l];
                weight += n_dot_l;
            }
        }
        if weight <= 1e-6 {
            return source.sample(n);
        }
        [sum[0] / weight, sum[1] / weight, sum[2] / weight]
    }

    /// Mip 0 is a mirror, and every following mip is rougher: the +Y face darkens mip by mip for a
    /// white-top/black-bottom sky, a mid mip matches the closed-form GGX lobe at 8192 samples, and a
    /// multi-texel mip really varies across the face (a 1x1 face cannot show that).
    #[test]
    fn specular_prefilter_runs_from_mirror_to_rough() {
        // 12, 6, 3, 1: the 3x3 mip 2 has a texel whose direction is exactly +Y (the reference direction
        // below) and keeps the 2/3 roughness of a mid mip; the 6x6 mip 1 has a real spread.
        const SIZE: u32 = 12;
        const MIPS: u32 = 4;
        let sky = gradient(Color::WHITE, Color::BLACK);
        let levels = specular(&sky, SIZE, MIPS);
        assert_eq!(levels.len(), MIPS as usize);

        let (up0, _) = face_stats(&levels[0], 2, SIZE);
        let (down0, _) = face_stats(&levels[0], 3, SIZE);
        // Mip 0 samples the sky directly; a 12x12 +Y face of a smooth white->black gradient averages
        // closer to 0.9, so assert the poles stay clearly apart rather than pure white/black.
        assert!(up0[0] > 0.8 && down0[0] < 0.2, "mirror keeps the poles: {up0:?} {down0:?}");

        // (a) Rougher, and darker, at every step. The value is read at the SAME direction (+Y) on every mip: a face
        // *mean* is not comparable across resolutions, because each mip's +Y face covers a different solid angle (the
        // 3x3 face reaches ~45 deg off-axis, the 1x1 face is the pole only). Face means measured here:
        // 0.8970 / 0.8760 / 0.8178 / 0.8438 - not monotonic. The closed-form value at the +Y direction is
        // ~1.0000 / 0.9738 / 0.8911 / 0.8333, and what bilinear sampling of these texel grids gives is printed
        // below: 0.9966 / 0.9609 / 0.8940 / 0.8438 - strictly decreasing.
        let mut at_plus_y = Vec::with_capacity(MIPS as usize);
        for (mip, level) in levels.iter().enumerate() {
            let size = (SIZE >> mip).max(1);
            let value = sample_face(level, 2, size, 0.5, 0.5);
            println!(
                "specular mip {mip} ({size}x{size}, roughness {:.2}) +Y value at (0.5, 0.5): {:.4}",
                mip as f32 / (MIPS - 1) as f32,
                value[0]
            );
            at_plus_y.push(value[0]);
        }
        for (mip, pair) in at_plus_y.windows(2).enumerate() {
            assert!(pair[1] < pair[0], "mip {} +Y value {:.4} is not below mip {mip}'s {:.4}", mip + 1, pair[1], pair[0]);
        }

        // (b) The mid mip (2 of 4: roughness 2/3) against an independent closed-form reference at 8192
        // samples. The centre texel of the 3x3 +Y face points exactly up, so there is no interpolation to hide behind.
        let (mid, mid_size) = (2usize, (SIZE >> 2).max(1));
        let centre = texel(&levels[mid], 2, mid_size, mid_size / 2, mid_size / 2);
        let reference = prefilter_reference(&sky, [0.0, 1.0, 0.0], mid as f32 / (MIPS - 1) as f32);
        println!("specular mip {mid} +Y centre: {centre:?}, 8192-sample reference: {reference:?}");
        for (got, want) in centre.iter().zip(reference.iter()) {
            assert!((got - want).abs() < 0.02, "mip {mid} +Y centre {centre:?} is not the closed-form lobe {reference:?}");
        }

        // (c) A mip with more than one texel varies across the +Y face: the old spread check on a 1x1
        // face (identically 0) proved nothing.
        let (_, spread) = face_stats(&levels[1], 2, (SIZE >> 1).max(1));
        println!("specular mip 1 +Y spread: {spread:.4}");
        assert!(spread > 0.02, "the 6x6 +Y face of mip 1 is flat: {spread}");

        let last = levels.len() - 1;
        let (up, up_spread) = face_stats(&levels[last], 2, 1);
        let (down, _) = face_stats(&levels[last], 3, 1);
        assert!(up_spread < 0.02, "the last mip is a single value per face");
        // Rougher is closer to the sky average (0.5 from white over black) than the mirror is.
        assert!(up[0] < up0[0] && down[0] > down0[0], "rough: {up:?} {down:?}, mirror: {up0:?} {down0:?}");
        assert!((0.25..0.95).contains(&up[0]), "{up:?}");
    }

    /// A lighting strength of 0 turns image-based lighting off in the shaders, so the key must change when
    /// it crosses zero (the maps must regenerate) but not for a strength change above 0 (the shader scales the
    /// same prefiltered maps).
    #[test]
    fn ibl_key_changes_only_when_lighting_crosses_zero() {
        let sky = Sky::gradient(Color::WHITE, Color::BLACK);
        let off = IblKey::new(&sky.with_lighting(0.0), None);
        let half = IblKey::new(&sky.with_lighting(0.5), None);
        let full = IblKey::new(&sky.with_lighting(1.0), None);
        assert!(!off.is_lit(), "lighting 0 must mark the maps off: {off:?}");
        assert!(half.is_lit() && full.is_lit(), "any strength above 0 uses the maps: {half:?} {full:?}");
        assert_ne!(off, half, "turning lighting on must regenerate the maps");
        assert_ne!(off, full, "turning lighting on must regenerate the maps");
        assert_eq!(half, full, "the prefilter does not depend on the strength above 0");
    }

    /// An orange sky on the +X side of a cubemap reaches the +X specular texel: the map is built
    /// from the scene cubemap, not from a fixed environment.
    #[test]
    fn specular_reads_the_scene_cubemap() {
        let orange = ImageData::new(4, 4, Color::rgb(1.0, 0.5, 0.0).to_rgba8().repeat(16));
        let black = ImageData::new(4, 4, Color::BLACK.to_rgba8().repeat(16));
        let faces = [orange, black.clone(), black.clone(), black.clone(), black.clone(), black];
        let sky = Sky::cubemap(spark_core::CubemapId(0));
        let source = SkySource::new(&sky, Some(&faces));
        let (mirror, _) = face_stats(&irradiance(&source, 4), 0, 4); // +X
        assert!(mirror[0] > 0.15 && mirror[1] > 0.03, "orange +X face: {mirror:?}");
        let levels = specular(&source, 4, 3);
        let (x, _) = face_stats(&levels[0], 0, 4);
        assert!(x[0] > 0.8 && x[2] < 0.1, "mirror +X is orange: {x:?}");
        let (y, _) = face_stats(&levels[0], 2, 4);
        assert!(y[0] < 0.1, "the black +Y face stays black: {y:?}");
    }

    /// The split-sum table is a valid (A, B): both in 0..1, A + B <= 1, and a smooth mirror
    /// reflects its full F0 (A = 1 at NdotV = 1, roughness 0).
    #[test]
    fn brdf_lut_is_bounded_and_normalized() {
        let size = 16;
        let lut = brdf_lut(size);
        assert_eq!(lut.len(), (size * size) as usize);
        for t in &lut {
            assert!((0.0..=1.0).contains(&t[0]) && (0.0..=1.0).contains(&t[1]), "{t:?}");
            assert!(t[0] + t[1] <= 1.001, "energy above 1: {t:?}");
            assert!((0.0..=1.0).contains(&t[2]) && (0.0..=1.0).contains(&t[3]), "invalid sheen terms: {t:?}");
        }
        // x = NdotV = 1 on the right edge, y = roughness = 0 on the top row.
        let corner = lut[(size - 1) as usize];
        assert!((corner[0] - 1.0).abs() < 0.03, "mirror, head-on: {corner:?}");
        assert!(corner[1] < 0.01, "{corner:?}");
        // Rougher surfaces lose more energy at grazing angles.
        let rough = lut[(size * size - 1) as usize];
        assert!(rough[0] < 0.95, "rough, grazing: {rough:?}");
        // Independent, dense hemisphere quadrature at NdotV = 0.5 and roughness 1.
        let [albedo, mask] = charlie_row(1.0)([0.75f32.sqrt(), 0.0, 0.5]);
        assert!((albedo - 0.3562).abs() < 0.005 && (mask - 0.5848).abs() < 0.001);
        assert!(corner[2] < 0.01 && rough[2] > 0.1);
    }

    /// The direct BRDF is energy conserving: for a white base, the reflected fraction of the
    /// incoming light (diffuse plus specular, integrated over the hemisphere) stays at or below 1
    /// at every roughness and viewing angle. Mirrors the shader's PI-scaled light convention.
    ///
    /// The lobe is integrated on a uniform hemisphere grid, so it only covers roughness where the
    /// GGX peak is wider than a grid cell; the near-mirror end is the BRDF LUT test's corner.
    #[test]
    fn direct_brdf_is_energy_conserving() {
        let (nt, np) = (48u32, 96u32);
        for metallic in [0.0f32, 0.5, 1.0] {
            for roughness in [0.4f32, 0.6, 0.8, 1.0] {
                for n_dot_v in [0.15f32, 0.5, 0.9] {
                    let alpha = (roughness * roughness).max(1e-4);
                    let f0 = 0.04 + (1.0 - 0.04) * metallic;
                    let v = [(1.0 - n_dot_v * n_dot_v).sqrt(), 0.0, n_dot_v];
                    let mut integral = 0.0;
                    let dtheta = std::f32::consts::FRAC_PI_2 / nt as f32;
                    let dphi = std::f32::consts::TAU / np as f32;
                    for i in 0..nt {
                        let theta = (i as f32 + 0.5) * dtheta;
                        for j in 0..np {
                            let phi = (j as f32 + 0.5) * dphi;
                            let l = [theta.sin() * phi.cos(), theta.sin() * phi.sin(), theta.cos()];
                            let n_dot_l = theta.cos();
                            let h = normalize([v[0] + l[0], v[1] + l[1], v[2] + l[2]]);
                            let n_dot_h = h[2].max(0.0);
                            let v_dot_h = dot(v, h).clamp(0.0, 1.0);
                            let spec =
                                distribution_ggx(n_dot_h, alpha) * visibility_smith(n_dot_v, n_dot_l, alpha) * fresnel_schlick(v_dot_h, f0);
                            let diffuse = (1.0 - fresnel_schlick(n_dot_v, f0)) * (1.0 - metallic);
                            // `surface.wgsl` returns (diffuse + PI * specular); the physical
                            // reflectance divides that back by PI.
                            integral += (diffuse + PI * spec) / PI * n_dot_l * theta.sin() * dtheta * dphi;
                        }
                    }
                    assert!(integral <= 1.02, "metallic {metallic}, roughness {roughness}, NdotV {n_dot_v}: reflects {integral}");
                    // A narrow mirror peak can fall between the grid samples; the rough lobes must
                    // still visibly reflect.
                    if roughness >= 0.25 {
                        assert!(integral > 0.25, "the lobe must reflect something: {integral}");
                    }
                }
            }
        }
    }

    /// Half floats round-trip within their own precision (the IBL maps use them when available).
    #[test]
    fn half_float_round_trip() {
        for x in [0.0f32, 0.001, 0.5, 1.0, 2.5, 100.0] {
            let y = half_to_f32(f32_to_half(x));
            let tolerance = x.abs() * 0.001 + 1e-6;
            assert!((x - y).abs() <= tolerance, "{x} -> {y}");
        }
        assert_eq!(f32_to_half(0.0), 0);
        assert_eq!(f32_to_half(-0.0), 0x8000);
        assert_eq!(f32_to_half(1.0), 0x3c00);
    }
}
