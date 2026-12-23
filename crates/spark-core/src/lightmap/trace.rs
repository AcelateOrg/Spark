//! The scene as the bake sees it: triangles in a tree of boxes, and what light does where a ray lands.

use glam::{Vec2, Vec3};

use crate::{ImageData, Light, LightKind};

pub(super) struct Triangle {
    pub a: Vec3,
    pub e1: Vec3,
    pub e2: Vec3,
    pub uv: [Vec2; 3],
    /// Average color of its corners.
    pub tint: Vec3,
    pub surface: u32,
}

/// What a surface sends back.
pub(super) struct Matter<'a> {
    pub color: Vec3,
    pub glow: Vec3,
    pub texture: Option<&'a ImageData>,
    pub glow_map: Option<&'a ImageData>,
    pub tiling: Vec2,
    /// Alpha below this is a hole; 0 = none.
    pub cutoff: f32,
    pub layers: u32,
    /// Throws shadows.
    pub casts: bool,
    /// Seen from both sides, like a leaf: it has no inside.
    pub thin: bool,
}

impl Matter<'_> {
    pub fn texel(image: &ImageData, uv: Vec2) -> [f32; 4] {
        let at = |v: f32, n: u32| (((v - v.floor()) * n as f32) as u32).min(n.saturating_sub(1)) as usize;
        let i = (at(uv.y, image.height) * image.width as usize + at(uv.x, image.width)) * 4;
        let Some(p) = image.pixels.get(i..i + 4).filter(|_| !image.is_hdr()) else { return [1.0; 4] };
        static LINEAR: std::sync::LazyLock<[f32; 256]> =
            std::sync::LazyLock::new(|| std::array::from_fn(|i| crate::Color::rgb(i as f32 / 255.0, 0.0, 0.0).to_linear()[0]));
        [LINEAR[p[0] as usize], LINEAR[p[1] as usize], LINEAR[p[2] as usize], f32::from(p[3]) / 255.0]
    }

    fn hole(&self, uv: Vec2) -> bool {
        self.cutoff > 0.0 && self.texture.is_some_and(|t| Self::texel(t, uv * self.tiling)[3] < self.cutoff)
    }

    pub fn color(&self, uv: Vec2) -> Vec3 {
        let t = self.texture.map_or([1.0; 4], |t| Self::texel(t, uv * self.tiling));
        (self.color * Vec3::new(t[0], t[1], t[2])).clamp(Vec3::ZERO, Vec3::splat(0.95))
    }

    pub fn glow(&self, uv: Vec2) -> Vec3 {
        if self.glow == Vec3::ZERO {
            return Vec3::ZERO;
        }
        let t = self.glow_map.map_or([1.0; 4], |t| Self::texel(t, uv * self.tiling));
        self.glow * Vec3::new(t[0], t[1], t[2])
    }
}

pub(super) struct Hit {
    pub distance: f32,
    pub triangle: u32,
    pub uv: Vec2,
    /// Faces the ray.
    pub normal: Vec3,
    pub back: bool,
}

struct Node {
    low: Vec3,
    high: Vec3,
    /// First triangle and how many, or the second child and 0; the first child is the next node.
    first: u32,
    count: u32,
}

pub(super) struct Tracer<'a> {
    pub triangles: Vec<Triangle>,
    pub matter: Vec<Matter<'a>>,
    order: Vec<u32>,
    nodes: Vec<Node>,
}

impl<'a> Tracer<'a> {
    pub fn new(triangles: Vec<Triangle>, matter: Vec<Matter<'a>>) -> Self {
        let boxes: Vec<(Vec3, Vec3)> = triangles
            .iter()
            .map(|t| {
                let (b, c) = (t.a + t.e1, t.a + t.e2);
                (t.a.min(b).min(c), t.a.max(b).max(c))
            })
            .collect();
        let mut out = Self { order: (0..triangles.len() as u32).collect(), triangles, matter, nodes: Vec::new() };
        if !out.order.is_empty() {
            out.build(&boxes, 0, out.order.len());
        }
        out
    }

    fn build(&mut self, boxes: &[(Vec3, Vec3)], from: usize, to: usize) {
        const BINS: usize = 16;
        let empty = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let join = |a: (Vec3, Vec3), b: (Vec3, Vec3)| (a.0.min(b.0), a.1.max(b.1));
        let middle = |i: u32| (boxes[i as usize].0 + boxes[i as usize].1) * 0.5;
        let all = self.order[from..to].iter().fold(empty, |a, &i| join(a, boxes[i as usize]));
        let node = self.nodes.len();
        self.nodes.push(Node { low: all.0, high: all.1, first: from as u32, count: (to - from) as u32 });
        if to - from <= 4 {
            return;
        }
        let spread = self.order[from..to].iter().fold(empty, |a, &i| join(a, (middle(i), middle(i))));
        let size = spread.1 - spread.0;
        let area = |b: (Vec3, Vec3)| {
            let s = (b.1 - b.0).max(Vec3::ZERO);
            s.x * s.y + s.y * s.z + s.z * s.x
        };
        let mut best = (f32::INFINITY, 0, 0);
        for axis in 0..3 {
            if size[axis] <= 1e-7 {
                continue;
            }
            let mut bins = [(empty, 0u32); BINS];
            for &i in &self.order[from..to] {
                let bin = (((middle(i)[axis] - spread.0[axis]) / size[axis] * BINS as f32) as usize).min(BINS - 1);
                bins[bin] = (join(bins[bin].0, boxes[i as usize]), bins[bin].1 + 1);
            }
            let mut right = [0.0; BINS];
            let (mut b, mut n) = (empty, 0);
            for i in (1..BINS).rev() {
                (b, n) = (join(b, bins[i].0), n + bins[i].1);
                right[i] = if n == 0 { f32::INFINITY } else { area(b) * n as f32 };
            }
            (b, n) = (empty, 0);
            for i in 1..BINS {
                (b, n) = (join(b, bins[i - 1].0), n + bins[i - 1].1);
                let cost = if n == 0 { f32::INFINITY } else { area(b) * n as f32 + right[i] };
                if cost < best.0 {
                    best = (cost, axis, i);
                }
            }
        }
        if best.0 >= area(all) * (to - from) as f32 && to - from <= 16 {
            return;
        }
        let mut split = from;
        if best.0.is_finite() {
            let (_, axis, bin) = best;
            for i in from..to {
                let at = (((middle(self.order[i])[axis] - spread.0[axis]) / size[axis] * BINS as f32) as usize).min(BINS - 1);
                if at < bin {
                    self.order.swap(i, split);
                    split += 1;
                }
            }
        }
        if split == from || split == to {
            split = usize::midpoint(from, to);
        }
        self.build(boxes, from, split);
        let second = self.nodes.len() as u32;
        self.build(boxes, split, to);
        (self.nodes[node].first, self.nodes[node].count) = (second, 0);
    }

    /// The nearest surface along a ray; with `any` the first one that comes up.
    fn walk(&self, from: Vec3, dir: Vec3, range: f32, layers: u32, any: bool) -> Option<Hit> {
        if self.nodes.is_empty() {
            return None;
        }
        let inverse = dir.recip();
        let enter = |n: &Node, far: f32| {
            let (a, b) = ((n.low - from) * inverse, (n.high - from) * inverse);
            // A ray inside the plane of a flat box gives 0 * infinity; `min` and `max` skip the NaN of the argument.
            let near = a.x.min(b.x).max(a.y.min(b.y)).max(a.z.min(b.z)).max(0.0);
            let out = a.x.max(b.x).min(a.y.max(b.y)).min(a.z.max(b.z)).min(far);
            (near <= out * 1.000_001).then_some(near)
        };
        let mut best: Option<(f32, u32, f32, f32)> = None;
        let mut far = range;
        let mut stack = [0u32; 64];
        let mut depth = 1;
        while depth > 0 {
            depth -= 1;
            let at = stack[depth];
            let node = &self.nodes[at as usize];
            if enter(node, far).is_none() {
                continue;
            }
            if node.count == 0 {
                let (one, two) = (at + 1, node.first);
                let near = |i: u32| enter(&self.nodes[i as usize], far).unwrap_or(f32::INFINITY);
                let (first, second) = if near(one) <= near(two) { (one, two) } else { (two, one) };
                if depth + 2 <= stack.len() {
                    (stack[depth], stack[depth + 1]) = (second, first);
                    depth += 2;
                }
                continue;
            }
            for &i in &self.order[node.first as usize..(node.first + node.count) as usize] {
                let t = &self.triangles[i as usize];
                let p = dir.cross(t.e2);
                let det = t.e1.dot(p);
                if det.abs() < 1e-14 {
                    continue;
                }
                let s = (from - t.a) / det;
                let u = s.dot(p);
                let q = s.cross(t.e1);
                let v = dir.dot(q);
                let d = t.e2.dot(q);
                if u < 0.0 || v < 0.0 || u + v > 1.0 || d <= 0.0 || d >= far {
                    continue;
                }
                let m = &self.matter[t.surface as usize];
                if (any && (!m.casts || m.layers & layers == 0)) || m.hole(t.uv[0] + (t.uv[1] - t.uv[0]) * u + (t.uv[2] - t.uv[0]) * v) {
                    continue;
                }
                far = d;
                best = Some((d, i, u, v));
                if any {
                    depth = 0;
                    break;
                }
            }
        }
        best.map(|(distance, triangle, u, v)| {
            let t = &self.triangles[triangle as usize];
            let normal = t.e1.cross(t.e2).normalize_or(-dir);
            let back = normal.dot(dir) > 0.0;
            let uv = t.uv[0] + (t.uv[1] - t.uv[0]) * u + (t.uv[2] - t.uv[0]) * v;
            Hit { distance, triangle, uv, normal: if back { -normal } else { normal }, back }
        })
    }

    pub fn nearest(&self, from: Vec3, dir: Vec3, range: f32) -> Option<Hit> {
        self.walk(from, dir, range, 0, false)
    }

    pub fn blocked(&self, from: Vec3, dir: Vec3, range: f32, layers: u32) -> bool {
        self.walk(from, dir, range, layers, true).is_some()
    }
}

/// A lamp of the scene, or the sun.
pub(super) struct Lamp {
    pub light: Light,
    pub at: Vec3,
    pub dir: Vec3,
    pub right: Vec3,
    pub color: Vec3,
}

impl Lamp {
    /// Light arriving at a point with normal `n`, and from where. `r`: two random numbers for lamps with a size.
    pub fn reaches(&self, scene: &Tracer, p: Vec3, n: Vec3, offset: f32, r: Vec2) -> Option<(Vec3, Vec3)> {
        let mut at = self.at;
        if let LightKind::Rect { width, height } = self.light.kind {
            let up = self.right.cross(self.dir);
            at += self.right * (r.x - 0.5) * width + up * (r.y - 0.5) * height;
        }
        let to = at - p;
        let distance = to.length();
        let range = self.light.range;
        if distance >= range || distance < 1e-5 {
            return None;
        }
        let l = to / distance;
        let facing = n.dot(l);
        if facing <= 0.0 {
            return None;
        }
        let x = distance / range;
        let window = (1.0 - x * x).max(0.0);
        // The same falloff as in surface.wgsl.
        let mut amount = window * window * facing;
        match self.light.kind {
            LightKind::Rect { width, height } => {
                let front = -self.dir.dot(l);
                if front <= 0.0 {
                    return None;
                }
                amount *= front * width * height / (std::f32::consts::PI * distance * distance).max(width * height * 0.05);
            }
            LightKind::Spot { angle, softness } => {
                amount /= 1.0 + 4.0 * x * x;
                let half = angle * 0.5;
                let (outer, inner) = (half.cos(), (half * (1.0 - softness.clamp(0.0, 1.0))).cos());
                let t = ((-l.dot(self.dir) - outer) / (inner - outer).max(1e-6)).clamp(0.0, 1.0);
                amount *= t * t * (3.0 - 2.0 * t);
            }
            LightKind::Point => amount /= 1.0 + 4.0 * x * x,
        }
        if amount <= 1e-6 || self.light.shadows && scene.blocked(p + n * offset, l, distance - offset * 2.0, self.light.layers) {
            return None;
        }
        Some((self.color * amount, l))
    }
}
