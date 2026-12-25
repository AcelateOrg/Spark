//! Where the heights of a terrain come from: 16-bit heightmaps and generated hills.

use std::path::Path;

use super::{MAX_RESOLUTION, sample_heightmap};
use crate::assets::ImageData;
use crate::{Vec2, tasks};

/// Heights of an image or of a raw `.r16` / `.raw` file (square, 16-bit little-endian), 0..`max_height` metres.
///
/// Sixteen-bit sources are read smoothly at any `resolution`; eight-bit images keep their nearest texel. Without a
/// `resolution` the grid has a sample per texel of the longer side. Returns the samples per side and the heights.
pub fn load_heights(path: &Path, resolution: Option<usize>, max_height: f32) -> Result<(usize, Vec<f32>), String> {
    let fail = |e: &dyn std::fmt::Display| format!("cannot load heightmap '{}': {e}", path.display());
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let fit = |side: usize| resolution.unwrap_or(side).clamp(2, MAX_RESOLUTION);
    if matches!(extension.as_str(), "r16" | "raw") {
        let bytes = crate::vfs::read(path).map_err(|e| fail(&e))?;
        let side = ((bytes.len() / 2) as f64).sqrt() as usize;
        if side < 2 || side * side * 2 != bytes.len() {
            return Err(fail(&format!("{} bytes are not a square of 16-bit samples", bytes.len())));
        }
        let texels: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        return Ok((fit(side), resample(&texels, (side, side), fit(side), max_height)));
    }
    // The 25th byte of a PNG is its bit depth.
    if extension == "png"
        && let Some(bytes) = Some(crate::vfs::read(path).map_err(|e| fail(&e))?).filter(|b| b.get(24) == Some(&16))
    {
        let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).map_err(|e| fail(&e))?;
        use image::DynamicImage as D;
        if matches!(image, D::ImageLuma16(_) | D::ImageLumaA16(_) | D::ImageRgb16(_) | D::ImageRgba16(_)) {
            let (w, h) = (image.width() as usize, image.height() as usize);
            // The red channel, as for eight-bit images: a grey picture has the same value in all three.
            let texels: Vec<u16> = image.into_rgba16().as_raw().as_chunks::<4>().0.iter().map(|p| p[0]).collect();
            return Ok((fit(w.max(h)), resample(&texels, (w, h), fit(w.max(h)), max_height)));
        }
    }
    let image = ImageData::load(path)?;
    let side = fit(image.width.max(image.height) as usize);
    Ok((side, sample_heightmap(&image, side, max_height)?))
}

fn resample(texels: &[u16], (w, h): (usize, usize), side: usize, max_height: f32) -> Vec<f32> {
    let at = |x: usize, y: usize| f32::from(texels[y.min(h - 1) * w + x.min(w - 1)]);
    let scale = max_height / 65535.0;
    rows(side, |z, row| {
        let v = z as f32 / (side - 1) as f32 * (h - 1) as f32;
        let (y0, fy) = (v as usize, v.fract());
        for (x, out) in row.iter_mut().enumerate() {
            let u = x as f32 / (side - 1) as f32 * (w - 1) as f32;
            let (x0, fx) = (u as usize, u.fract());
            let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
            let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
            *out = (top * (1.0 - fy) + bottom * fy) * scale;
        }
    })
}

/// Fills a square grid row by row on every core.
fn rows(side: usize, fill: impl Fn(usize, &mut [f32]) + Sync + Send) -> Vec<f32> {
    let mut out = vec![0.0; side * side];
    tasks::for_each_chunk(&mut out, side, |first, row| fill(first / side, row));
    out
}

/// Rolling land made of noise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hills {
    /// Highest point above zero (m).
    pub height: f32,
    /// Width of the largest hills (m).
    pub scale: f32,
    /// Layers of ever smaller detail, 1..=12.
    pub octaves: u32,
    /// Strength of each layer relative to the one before.
    pub gain: f32,
    /// 0 = round hills, 1 = sharp mountain ridges.
    pub ridges: f32,
    /// Bends the shapes (0..1), so they look less regular.
    pub warp: f32,
    /// Above 1 flattens the valleys.
    pub power: f32,
    pub seed: u32,
}

impl Default for Hills {
    fn default() -> Self {
        Self { height: 40.0, scale: 300.0, octaves: 7, gain: 0.5, ridges: 0.0, warp: 0.3, power: 1.5, seed: 1 }
    }
}

impl Hills {
    /// Height at a point (m).
    pub fn at(&self, x: f32, z: f32) -> f32 {
        let (mut x, mut z) = (x / self.scale.max(0.01), z / self.scale.max(0.01));
        if self.warp > 0.0 {
            let (a, b) = (gradient_noise(x + 5.2, z + 1.3, self.seed ^ 0x51), gradient_noise(x - 3.7, z + 9.1, self.seed ^ 0xa7));
            x += a * self.warp;
            z += b * self.warp;
        }
        let (mut sum, mut total, mut share) = (0.0, 0.0, 1.0);
        for octave in 0..self.octaves.clamp(1, 12) {
            let n = gradient_noise(x, z, self.seed.wrapping_add(octave * 131));
            let round = n * 0.5 + 0.5;
            let sharp = 1.0 - (n * 1.4).abs().min(1.0);
            sum += (round + (sharp * sharp - round) * self.ridges) * share;
            total += share;
            share *= self.gain;
            // Turned a little each time, so the lattice of the layers never lines up.
            (x, z) = (1.6 * x + 1.2 * z, -1.2 * x + 1.6 * z);
        }
        (sum / total).clamp(0.0, 1.0).powf(self.power.max(0.05)) * self.height
    }

    /// A whole grid of `side` samples over `size` metres centred on `center`.
    pub fn grid(&self, size: Vec2, side: usize, center: Vec2) -> Vec<f32> {
        let step = size / (side - 1) as f32;
        let first = center - size * 0.5;
        rows(side, |z, row| {
            for (x, out) in row.iter_mut().enumerate() {
                *out = self.at(first.x + x as f32 * step.x, first.y + z as f32 * step.y);
            }
        })
    }
}

/// Gradient noise, about -1..1.
fn gradient_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let corner = |dx: f32, dy: f32| {
        let (ix, iy) = ((x0 + dx) as i32 as u32, (y0 + dy) as i32 as u32);
        let mut h = ix.wrapping_mul(0x9e37_79b1) ^ iy.wrapping_mul(0x85eb_ca77) ^ seed.wrapping_mul(0xc2b2_ae3d);
        h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
        h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
        let (gx, gy) =
            [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (0.707, 0.707), (-0.707, 0.707), (0.707, -0.707), (-0.707, -0.707)]
                [(h >> 24) as usize & 7];
        gx * (fx - dx) + gy * (fy - dy)
    };
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v) = (fade(fx), fade(fy));
    let top = corner(0.0, 0.0) * (1.0 - u) + corner(1.0, 0.0) * u;
    let bottom = corner(0.0, 1.0) * (1.0 - u) + corner(1.0, 1.0) * u;
    (top * (1.0 - v) + bottom * v) * 1.5
}
