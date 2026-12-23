//! The repeating textures the clouds are made of. They are always the same, so a sky looks alike on every machine.

use spark_core::{Vec3, tasks};

const SHAPE: u32 = 96;
const FINE: u32 = 32;
const WEATHER: u32 = 256;

fn hash(x: u32, y: u32, z: u32, salt: u32) -> u32 {
    let mut v = x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b) ^ z.wrapping_mul(0xc2b2_ae35) ^ salt.wrapping_mul(0x27d4_eb2f);
    v = (v ^ (v >> 15)).wrapping_mul(0x2c1b_3c6d);
    v = (v ^ (v >> 12)).wrapping_mul(0x297a_2d39);
    v ^ (v >> 15)
}

/// Three numbers 0..1 from one.
fn spread(h: u32) -> Vec3 {
    Vec3::new((h & 1023) as f32, ((h >> 10) & 1023) as f32, ((h >> 20) & 1023) as f32) / 1023.0
}

/// A grid of random vectors that repeats after `n` cells.
struct Grid {
    n: i32,
    at: Vec<Vec3>,
}

impl Grid {
    fn new(n: u32, salt: u32, f: impl Fn(Vec3) -> Vec3) -> Self {
        let cells = (0..n).flat_map(|z| (0..n).flat_map(move |y| (0..n).map(move |x| (x, y, z))));
        Self { n: n as i32, at: cells.map(|(x, y, z)| f(spread(hash(x, y, z, salt)))).collect() }
    }

    fn cell(&self, x: i32, y: i32, z: i32) -> Vec3 {
        let wrap = |v: i32| v.rem_euclid(self.n) as usize;
        let n = self.n as usize;
        self.at[(wrap(z) * n + wrap(y)) * n + wrap(x)]
    }

    /// 1 at the points, 0 far from them. `p` runs 0..1.
    fn billows(&self, p: Vec3) -> f32 {
        let p = p * self.n as f32;
        let base = p.floor();
        let (c, f) = (base.as_ivec3(), p - base);
        let mut best = 1.0f32;
        for z in -1..=1 {
            for y in -1..=1 {
                for x in -1..=1 {
                    let d = Vec3::new(x as f32, y as f32, z as f32) + self.cell(c.x + x, c.y + y, c.z + z) - f;
                    best = best.min(d.length_squared());
                }
            }
        }
        1.0 - best.sqrt()
    }

    /// Smooth hills from about -0.7 to 0.7.
    fn hills(&self, p: Vec3) -> f32 {
        let p = p * self.n as f32;
        let base = p.floor();
        let (c, f) = (base.as_ivec3(), p - base);
        let s = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
        let corner = |x: i32, y: i32, z: i32| self.cell(c.x + x, c.y + y, c.z + z).dot(f - Vec3::new(x as f32, y as f32, z as f32));
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let edge = |y, z| mix(corner(0, y, z), corner(1, y, z), s.x);
        mix(mix(edge(0, 0), edge(1, 0), s.y), mix(edge(0, 1), edge(1, 1), s.y), s.z)
    }
}

fn points(n: u32, salt: u32) -> Grid {
    Grid::new(n, salt, |v| v)
}

fn slopes(n: u32, salt: u32) -> Grid {
    Grid::new(n, salt, |v| (v * 2.0 - 1.0).normalize_or(Vec3::Y))
}

/// Values of `f` at the middle of every texel of a cube (or a square) with `size` texels on a side.
fn fill(size: u32, deep: u32, f: impl Fn(Vec3) -> f32 + Sync + Send) -> Vec<f32> {
    let rows: Vec<(u32, u32)> = (0..deep).flat_map(|z| (0..size).map(move |y| (y, z))).collect();
    let at = |v: u32| (v as f32 + 0.5) / size as f32;
    tasks::map(&rows, 16, |&(y, z)| (0..size).map(|x| f(Vec3::new(at(x), at(y), at(z)))).collect::<Vec<_>>()).concat()
}

/// Stretches the values so that all but the farthest two in a hundred on each side fill 0..1.
fn stretch(values: &mut [f32]) {
    let mut sorted: Vec<f32> = values.iter().step_by(7).copied().collect();
    sorted.sort_by(f32::total_cmp);
    let (low, high) = (sorted[sorted.len() / 50], sorted[sorted.len() - 1 - sorted.len() / 50]);
    values.iter_mut().for_each(|v| *v = ((*v - low) / (high - low).max(1e-6)).clamp(0.0, 1.0));
}

/// Replaces every value by the share of values below it: a threshold then cuts off exactly that much of the map.
fn even(values: &mut [f32]) {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
    let last = (values.len() - 1).max(1) as f32;
    for (rank, i) in order.into_iter().enumerate() {
        values[i] = rank as f32 / last;
    }
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The billows: soft hills with round puffs pressed into them.
fn shape() -> Vec<u8> {
    let hills = [slopes(4, 1), slopes(8, 2), slopes(16, 3)];
    let puffs = [points(6, 4), points(12, 5), points(24, 6)];
    let mut values = fill(SHAPE, SHAPE, |p| {
        let soft = 0.5 + hills[0].hills(p) + hills[1].hills(p) * 0.5 + hills[2].hills(p) * 0.25;
        let round = puffs[0].billows(p) * 0.625 + puffs[1].billows(p) * 0.25 + puffs[2].billows(p) * 0.125;
        soft * 0.45 + round
    });
    stretch(&mut values);
    values.into_iter().map(byte).collect()
}

fn fine() -> Vec<u8> {
    let puffs = [points(4, 7), points(8, 8), points(16, 9)];
    let mut values = fill(FINE, FINE, |p| puffs[0].billows(p) * 0.625 + puffs[1].billows(p) * 0.25 + puffs[2].billows(p) * 0.125);
    stretch(&mut values);
    values.into_iter().map(byte).collect()
}

/// Where the clouds are, and how tall they grow.
fn weather() -> Vec<u8> {
    let hills = [slopes(5, 10), slopes(11, 11), slopes(23, 12)];
    let puffs = [points(9, 13), points(19, 14)];
    let mut cover = fill(WEATHER, 1, |p| {
        let soft = hills[0].hills(p) + hills[1].hills(p) * 0.6 + hills[2].hills(p) * 0.3;
        soft + puffs[0].billows(p) * 0.45 + puffs[1].billows(p) * 0.25
    });
    even(&mut cover);
    let tall = [slopes(4, 15), slopes(9, 16)];
    let mut height = fill(WEATHER, 1, |p| tall[0].hills(p) + tall[1].hills(p) * 0.5);
    even(&mut height);
    cover.into_iter().zip(height).flat_map(|(c, h)| [byte(c), byte(h)]).collect()
}

/// The texels of a cube followed by those of its smaller copies.
fn with_mips(mut data: Vec<u8>, side: u32) -> (Vec<u8>, u32) {
    let (mut from, mut n, mut levels) = (0, side as usize, 1);
    while n > 1 {
        let half = n / 2;
        for i in 0..half.pow(3) {
            let (x, y, z) = (i % half * 2, i / half % half * 2, i / half / half * 2);
            let sum: u32 = (0..8).map(|c| u32::from(data[from + ((z + (c >> 2)) * n + y + (c >> 1 & 1)) * n + x + (c & 1)])).sum();
            data.push((sum / 8) as u8);
        }
        from += n.pow(3);
        n = half;
        levels += 1;
    }
    (data, levels)
}

pub(super) fn textures(device: &wgpu::Device, queue: &wgpu::Queue) -> [wgpu::TextureView; 3] {
    use wgpu::util::DeviceExt;
    let make = |label, side: u32, cube: bool, format, (data, levels): (Vec<u8>, u32)| {
        let size = wgpu::Extent3d { width: side, height: side, depth_or_array_layers: if cube { side } else { 1 } };
        let desc = wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: levels,
            sample_count: 1,
            dimension: if cube { wgpu::TextureDimension::D3 } else { wgpu::TextureDimension::D2 },
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        device.create_texture_with_data(queue, &desc, wgpu::util::TextureDataOrder::LayerMajor, &data).create_view(&Default::default())
    };
    [
        make("spark cloud shape", SHAPE, true, wgpu::TextureFormat::R8Unorm, with_mips(shape(), SHAPE)),
        make("spark cloud wisps", FINE, true, wgpu::TextureFormat::R8Unorm, with_mips(fine(), FINE)),
        make("spark cloud weather", WEATHER, false, wgpu::TextureFormat::Rg8Unorm, (weather(), 1)),
    ]
}
