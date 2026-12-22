//! Noise for worlds made by a rule: terrain, caves, clouds, biomes, wear on a texture. The same seed gives the same
//! values on every machine.

use glam::{Vec2, Vec3};

/// What one octave looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum NoiseKind {
    /// Soft hills without a visible grid.
    #[default]
    #[reflect(name = "simplex")]
    Simplex,
    #[reflect(name = "perlin")]
    Perlin,
    /// Blurred random squares.
    #[reflect(name = "value")]
    Value,
    /// Cells around scattered points: stones, scales, plates.
    #[reflect(name = "cellular")]
    Cellular,
}

/// How the octaves add up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum Fractal {
    #[default]
    #[reflect(name = "fbm")]
    Fbm,
    /// Sharp crests: mountains.
    #[reflect(name = "ridged")]
    Ridged,
    /// Round humps with creases between them.
    #[reflect(name = "billow")]
    Billow,
}

/// What cellular noise measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum CellValue {
    /// Distance to the point of the cell: -1 at the point.
    #[default]
    #[reflect(name = "distance")]
    Distance,
    /// Distance to the edge of the cell: -1 at the edge.
    #[reflect(name = "edge")]
    Edge,
    /// One random value per cell.
    #[reflect(name = "cell")]
    Cell,
}

pub const MAX_OCTAVES: u32 = 12;

#[derive(Clone, Debug, PartialEq)]
pub struct Noise {
    pub kind: NoiseKind,
    pub seed: i32,
    /// Features per meter: 0.01 makes hills about 100 m apart.
    pub frequency: f32,
    pub fractal: Fractal,
    pub octaves: u32,
    /// How much finer every octave is than the last.
    pub lacunarity: f32,
    /// How much weaker every octave is than the last.
    pub gain: f32,
    /// How far, in meters, places are pushed around before they are looked up: bent, flowing shapes.
    pub warp: f32,
    pub warp_frequency: f32,
    pub cell: CellValue,
    /// How far the points of cells stray from a grid, 0..1.
    pub jitter: f32,
}

impl Default for Noise {
    fn default() -> Self {
        Self {
            kind: NoiseKind::Simplex,
            seed: 0,
            frequency: 0.01,
            fractal: Fractal::Fbm,
            octaves: 1,
            lacunarity: 2.0,
            gain: 0.5,
            warp: 0.0,
            warp_frequency: 0.01,
            cell: CellValue::Distance,
            jitter: 1.0,
        }
    }
}

fn mix(mut h: u32) -> u32 {
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

fn hash(seed: i32, x: i32, y: i32, z: i32) -> u32 {
    let h = (seed as u32).wrapping_mul(0x9e37_79b1)
        ^ (x as u32).wrapping_mul(0x85eb_ca77)
        ^ (y as u32).wrapping_mul(0xc2b2_ae3d)
        ^ (z as u32).wrapping_mul(0x27d4_eb2f);
    mix(h)
}

/// -1..1 from a hash.
fn signed(h: u32) -> f32 {
    (h >> 8) as f32 * (2.0 / 16_777_215.0) - 1.0
}

fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Whole part and the rest. Works in f64, so that a place far from the origin keeps its detail.
fn split(v: f64) -> (i32, f32) {
    let whole = v.floor();
    // Wraps around instead of sticking to the last cell.
    (whole as i64 as i32, (v - whole) as f32)
}

fn slope2(h: u32, x: f32, y: f32) -> f32 {
    const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const DIRECTIONS: [(f32, f32); 8] = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (D, D), (-D, D), (D, -D), (-D, -D)];
    let (a, b) = DIRECTIONS[(h >> 13) as usize & 7];
    a * x + b * y
}

fn slope3(h: u32, x: f32, y: f32, z: f32) -> f32 {
    // The twelve edges of a cube, four of them twice.
    match (h >> 13) & 15 {
        0 | 12 => x + y,
        1 | 14 => -x + y,
        2 => x - y,
        3 => -x - y,
        4 => x + z,
        5 => -x + z,
        6 => x - z,
        7 => -x - z,
        8 => y + z,
        9 | 13 => -y + z,
        10 => y - z,
        _ => -y - z,
    }
}

impl Noise {
    /// -1..1 at a place of a plane.
    pub fn at2(&self, x: f64, y: f64) -> f32 {
        let (mut x, mut y) = (x, y);
        if self.warp != 0.0 {
            let f = f64::from(self.warp_frequency);
            let push = |seed: i32| f64::from(simplex2(self.seed.wrapping_add(seed), x * f, y * f) * self.warp);
            (x, y) = (x + push(7919), y + push(104_729));
        }
        self.sum(|seed, f| self.one2(seed, x * f, y * f))
    }

    /// -1..1 at a place in space.
    pub fn at3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (mut x, mut y, mut z) = (x, y, z);
        if self.warp != 0.0 {
            let f = f64::from(self.warp_frequency);
            let push = |seed: i32| f64::from(simplex3(self.seed.wrapping_add(seed), x * f, y * f, z * f) * self.warp);
            (x, y, z) = (x + push(7919), y + push(104_729), z + push(15_485_863));
        }
        self.sum(|seed, f| self.one3(seed, x * f, y * f, z * f))
    }

    fn sum(&self, octave: impl Fn(i32, f64) -> f32) -> f32 {
        let (mut total, mut reach, mut strength, mut f) = (0.0, 0.0, 1.0, f64::from(self.frequency));
        for i in 0..self.octaves.clamp(1, MAX_OCTAVES) {
            let v = octave(self.seed.wrapping_add(i as i32), f);
            total += strength
                * match self.fractal {
                    Fractal::Fbm => v,
                    Fractal::Ridged => 1.0 - 2.0 * v.abs(),
                    Fractal::Billow => 2.0 * v.abs() - 1.0,
                };
            reach += strength;
            strength *= self.gain;
            f *= f64::from(self.lacunarity);
        }
        if reach > 0.0 { (total / reach).clamp(-1.0, 1.0) } else { 0.0 }
    }

    fn one2(&self, seed: i32, x: f64, y: f64) -> f32 {
        match self.kind {
            NoiseKind::Simplex => simplex2(seed, x, y),
            NoiseKind::Perlin => {
                let ((ix, fx), (iy, fy)) = (split(x), split(y));
                let corner =
                    |dx: i32, dy: i32| slope2(hash(seed, ix.wrapping_add(dx), iy.wrapping_add(dy), 0), fx - dx as f32, fy - dy as f32);
                let (u, v) = (quintic(fx), quintic(fy));
                1.4 * lerp(lerp(corner(0, 0), corner(1, 0), u), lerp(corner(0, 1), corner(1, 1), u), v)
            }
            NoiseKind::Value => {
                let ((ix, fx), (iy, fy)) = (split(x), split(y));
                let corner = |dx: i32, dy: i32| signed(hash(seed, ix.wrapping_add(dx), iy.wrapping_add(dy), 0));
                let (u, v) = (quintic(fx), quintic(fy));
                lerp(lerp(corner(0, 0), corner(1, 0), u), lerp(corner(0, 1), corner(1, 1), u), v)
            }
            NoiseKind::Cellular => {
                let ((ix, fx), (iy, fy)) = (split(x), split(y));
                let place = Vec2::new(fx, fy);
                self.cells((-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))).map(|(dx, dy)| {
                    let h = hash(seed, ix.wrapping_add(dx), iy.wrapping_add(dy), 0);
                    let point = Vec2::new(signed(h), signed(mix(h ^ 0x5bd1_e995))) * 0.5 * self.jitter + 0.5;
                    (h, (Vec2::new(dx as f32, dy as f32) + point - place).length())
                }))
            }
        }
    }

    fn one3(&self, seed: i32, x: f64, y: f64, z: f64) -> f32 {
        if self.kind == NoiseKind::Simplex {
            return simplex3(seed, x, y, z);
        }
        let ((ix, fx), (iy, fy), (iz, fz)) = (split(x), split(y), split(z));
        let at = |dx: i32, dy: i32, dz: i32| hash(seed, ix.wrapping_add(dx), iy.wrapping_add(dy), iz.wrapping_add(dz));
        if self.kind == NoiseKind::Cellular {
            let place = Vec3::new(fx, fy, fz);
            return self.cells((0..27).map(|i| {
                let (dx, dy, dz) = (i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1);
                let h = at(dx, dy, dz);
                let (a, b) = (mix(h ^ 0x5bd1_e995), mix(h ^ 0x1b87_3593));
                let point = Vec3::new(signed(h), signed(a), signed(b)) * 0.5 * self.jitter + 0.5;
                (h, (Vec3::new(dx as f32, dy as f32, dz as f32) + point - place).length())
            }));
        }
        let corner = |dx: i32, dy: i32, dz: i32| {
            let h = at(dx, dy, dz);
            if self.kind == NoiseKind::Value { signed(h) } else { slope3(h, fx - dx as f32, fy - dy as f32, fz - dz as f32) }
        };
        let (u, v, w) = (quintic(fx), quintic(fy), quintic(fz));
        let layer = |dz: i32| lerp(lerp(corner(0, 0, dz), corner(1, 0, dz), u), lerp(corner(0, 1, dz), corner(1, 1, dz), u), v);
        lerp(layer(0), layer(1), w)
    }

    /// The value from the hash and the distance of every point nearby.
    fn cells(&self, points: impl Iterator<Item = (u32, f32)>) -> f32 {
        let (mut first, mut second, mut owner) = (f32::MAX, f32::MAX, 0);
        for (h, d) in points {
            if d < first {
                (second, first, owner) = (first, d, h);
            } else if d < second {
                second = d;
            }
        }
        match self.cell {
            CellValue::Distance => (first * 2.0 - 1.0).min(1.0),
            CellValue::Edge => ((second - first) * 2.0 - 1.0).min(1.0),
            CellValue::Cell => signed(mix(owner ^ 0x7feb_352d)),
        }
    }

    /// `width` × `height` values from (`x`, `y`) on, `step` meters apart, row by row.
    pub fn grid(&self, x: f64, y: f64, width: usize, height: usize, step: f64) -> Vec<f32> {
        use rayon::prelude::*;
        let mut out = vec![0.0; width * height];
        if width > 0 {
            out.par_chunks_mut(width).enumerate().for_each(|(row, line)| {
                let y = y + row as f64 * step;
                for (column, v) in line.iter_mut().enumerate() {
                    *v = self.at2(x + column as f64 * step, y);
                }
            });
        }
        out
    }

    /// The same, and the opposite sides meet: for a texture that repeats.
    pub fn seamless(&self, width: usize, height: usize, step: f64) -> Vec<f32> {
        // Every place mixes with the ones a whole picture away; what the mix loses in contrast is put back.
        let (w, h) = (width as f64 * step, height as f64 * step);
        let parts = [(0.0, 0.0), (-w, 0.0), (0.0, -h), (-w, -h)].map(|(x, y)| self.grid(x, y, width, height, step));
        (0..width * height)
            .map(|i| {
                let (u, v) = ((i % width) as f32 / width as f32, (i / width) as f32 / height as f32);
                let weights = [(1.0 - u) * (1.0 - v), u * (1.0 - v), (1.0 - u) * v, u * v];
                let mixed: f32 = parts.iter().zip(weights).map(|(p, w)| p[i] * w).sum();
                let kept = weights.iter().map(|w| w * w).sum::<f32>().sqrt();
                (mixed / kept).clamp(-1.0, 1.0)
            })
            .collect()
    }
}

fn simplex2(seed: i32, x: f64, y: f64) -> f32 {
    const SKEW: f64 = 0.366_025_403_784_438_6;
    const BACK: f32 = 0.211_324_87;
    let s = (x + y) * SKEW;
    let ((i, fi), (j, fj)) = (split(x + s), split(y + s));
    let t = (fi + fj) * BACK;
    let (x0, y0) = (fi - t, fj - t);
    let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
    let corner = |di: i32, dj: i32| {
        let back = (di + dj) as f32 * BACK;
        let (x, y) = (x0 - di as f32 + back, y0 - dj as f32 + back);
        let t = 0.5 - x * x - y * y;
        if t <= 0.0 { 0.0 } else { t * t * t * t * slope2(hash(seed, i.wrapping_add(di), j.wrapping_add(dj), 0), x, y) }
    };
    99.2 * (corner(0, 0) + corner(i1, j1) + corner(1, 1))
}

fn simplex3(seed: i32, x: f64, y: f64, z: f64) -> f32 {
    const BACK: f32 = 1.0 / 6.0;
    let s = (x + y + z) / 3.0;
    let ((i, fi), (j, fj), (k, fk)) = (split(x + s), split(y + s), split(z + s));
    let t = (fi + fj + fk) * BACK;
    let (x0, y0, z0) = (fi - t, fj - t, fk - t);
    // Which of the six tetrahedra of the cube it is in: the axes by size.
    let (a, b) = if x0 >= y0 {
        if y0 >= z0 {
            ((1, 0, 0), (1, 1, 0))
        } else if x0 >= z0 {
            ((1, 0, 0), (1, 0, 1))
        } else {
            ((0, 0, 1), (1, 0, 1))
        }
    } else if y0 < z0 {
        ((0, 0, 1), (0, 1, 1))
    } else if x0 < z0 {
        ((0, 1, 0), (0, 1, 1))
    } else {
        ((0, 1, 0), (1, 1, 0))
    };
    let corner = |(di, dj, dk): (i32, i32, i32)| {
        let back = (di + dj + dk) as f32 * BACK;
        let (x, y, z) = (x0 - di as f32 + back, y0 - dj as f32 + back, z0 - dk as f32 + back);
        let t = 0.5 - x * x - y * y - z * z;
        if t <= 0.0 {
            return 0.0;
        }
        t * t * t * t * slope3(hash(seed, i.wrapping_add(di), j.wrapping_add(dj), k.wrapping_add(dk)), x, y, z)
    };
    76.0 * (corner((0, 0, 0)) + corner(a) + corner(b) + corner((1, 1, 1)))
}
