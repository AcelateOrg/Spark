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
/// Brightest light of an HDR sky the maps take in.
const HDR_SKY_LIMIT: f32 = 60.0;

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
                self.frame_group_epoch += 1;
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
                self.frame_group_epoch += 1;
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
        self.frame_group_epoch += 1;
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
        if side == 0 || faces.iter().any(|f| f.width != side || f.height != side || f.validate().is_err()) {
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
                            if face.is_hdr() {
                                // The sun of a photographed sky: capped, or the few samples of the prefilter that hit
                                // it would show as bright spots.
                                let c = face.linear(px as u32, py as u32);
                                rgb.iter_mut().zip(c).for_each(|(sum, v)| *sum += v.min(HDR_SKY_LIMIT));
                                continue;
                            }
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

/// Height-correlated Smith visibility (Heitz 2014): `G / (4 NdotV NdotL)` in one term.
pub(crate) fn visibility_smith(n_dot_v: f32, n_dot_l: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let gv = n_dot_l * (n_dot_v * n_dot_v * (1.0 - a2) + a2).max(0.0).sqrt();
    let gl = n_dot_v * (n_dot_l * n_dot_l * (1.0 - a2) + a2).max(0.0).sqrt();
    0.5 / (gv + gl).max(1e-7)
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
