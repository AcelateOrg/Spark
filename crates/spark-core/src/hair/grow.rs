//! Makes the strands: where they stand on the mesh, which guides carry them and how they differ from those.
//!
//! Lengths are metres at the size the object had when the hair grew. The "rest space" has the axes of the mesh as it was
//! modelled (a character: of the model in its rest pose), so what is stored here does not depend on the pose.

use std::collections::HashMap;
use std::f32::consts::TAU;

use glam::{Mat4, Quat, Vec2, Vec3};

use super::{HairComponent, MAX_GUIDES, MAX_SEGMENTS, MAX_STRANDS, Origin, Skin, surface};
use crate::ImageData;
use crate::animation::cpu_vertex;
use crate::garment::{BodyCapsule, body, segment};
use crate::mesh::Vertex;
use crate::scene::ObjectId;
use crate::tasks;
use crate::world::World;

/// A strand that stands on no triangle.
pub const NO_TRIANGLE: u32 = u32::MAX;
/// Most points of all strands of one object: what the smallest storage buffer of a graphics card holds.
const MAX_POINTS: usize = 8_000_000;

/// One drawn strand, laid out for the compute shader.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct StrandRoot {
    /// Vertices of the triangle it stands on; [`NO_TRIANGLE`] = it hangs on the object, at its first point.
    pub triangle: [u32; 3],
    /// Color from the picture (RGB) and a random number (A), a byte each.
    pub tint: u32,
    pub bary: [f32; 2],
    pub length: f32,
    /// How far along its guides it reaches.
    pub reach: f32,
    pub guides: [u32; 3],
    pub seed: u32,
    pub weights: [f32; 3],
    /// Share of the width of the hair.
    pub width: f32,
}

/// The strands of one object. They do not change until they are grown again.
#[derive(Clone, Debug, Default)]
pub struct Groom {
    pub version: u64,
    /// Points of every strand.
    pub points: u32,
    /// In an order where the first part of them is a thinner coat of the same form.
    pub roots: Vec<StrandRoot>,
    /// Points of all strands: with guides, how far each is from where the guides put it (rest space); without, its place
    /// from the root along the axes of the skin.
    pub shape: Vec<[f32; 4]>,
    pub guides: u32,
    /// Longest strand.
    pub length: f32,
    /// How far a strand may be from the guides that carry it.
    pub spread: f32,
}

/// A guide strand as it was grown.
#[derive(Clone, Debug)]
pub(super) struct GuideSeed {
    pub triangle: [u32; 3],
    pub bary: [f32; 2],
    pub root: Vec3,
    /// Axes of the skin at its root, in rest space.
    pub frame: Quat,
    /// Points from the root, in rest space.
    pub points: Vec<Vec3>,
    /// Distance of the root from every capsule of the body: a scalp may lie inside the capsule of the head.
    pub near: Vec<f32>,
}

#[derive(Debug, Default)]
pub(super) struct Grown {
    pub groom: Groom,
    pub guides: Vec<GuideSeed>,
    pub capsules: Vec<BodyCapsule>,
    pub core: Option<(Vec3, Vec3, f32)>,
}

/// SplitMix64: a number from numbers.
fn hash(seed: u32, index: u64, salt: u64) -> f32 {
    let mut z = (u64::from(seed) << 32 ^ index).wrapping_add(salt.wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The mesh the hair stands on, in rest space.
struct Skinned {
    vertices: Vec<Vertex>,
    triangles: Vec<[u32; 3]>,
    /// From the space of the object with the component into rest space.
    from_owner: Mat4,
}

impl Skinned {
    fn corner(&self, t: [u32; 3]) -> ([Vec3; 3], [Vec3; 3]) {
        let v = t.map(|i| &self.vertices[i as usize]);
        (v.map(|v| Vec3::from_array(v.position)), v.map(|v| Vec3::from_array(v.normal)))
    }

    fn uv(&self, t: [u32; 3], bary: [f32; 2]) -> Vec2 {
        let [a, b, c] = t.map(|i| Vec2::from_array(self.vertices[i as usize].uv));
        a + (b - a) * bary[0] + (c - a) * bary[1]
    }

    /// The way V and U grow along the surface.
    fn uv_axes(&self, t: [u32; 3]) -> Option<(Vec3, Vec3)> {
        let (p, _) = self.corner(t);
        let [a, b, c] = t.map(|i| Vec2::from_array(self.vertices[i as usize].uv));
        let (d1, d2) = (b - a, c - a);
        let det = d1.perp_dot(d2);
        if det.abs() < 1e-12 {
            return None;
        }
        let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
        Some((((e1 * d2.y - e2 * d1.y) / det).try_normalize()?, ((e2 * d1.x - e1 * d2.x) / det).try_normalize()?))
    }
}

fn skinned(world: &World, id: ObjectId, origin: &Origin) -> Result<Skinned, String> {
    let owner = world.scene.world_matrix(id);
    let place = world.scene.world_matrix(origin.target);
    let (size, _, _) = place.to_scale_rotation_translation();
    match origin.skin {
        Skin::None => {
            let (size, _, _) = owner.to_scale_rotation_translation();
            Ok(Skinned { vertices: Vec::new(), triangles: Vec::new(), from_owner: Mat4::from_scale(size) })
        }
        Skin::Mesh => {
            let mesh = origin.mesh.and_then(|m| world.assets.mesh(m.0)).ok_or("the mesh was unloaded")?;
            let mut vertices = mesh.vertices.clone();
            for v in &mut vertices {
                v.position = (Vec3::from_array(v.position) * size).to_array();
                v.normal = (Vec3::from_array(v.normal) / size).normalize_or(Vec3::Y).to_array();
            }
            let from_owner = Mat4::from_scale(size) * place.inverse() * owner;
            Ok(Skinned { vertices, triangles: mesh.indices.as_chunks::<3>().0.to_vec(), from_owner })
        }
        Skin::Part { root, index } => {
            let inst = world.animator.instances.get(&root).ok_or("the character is gone")?;
            let model = world.assets.model(inst.model).ok_or("the model was unloaded")?;
            let part = inst.parts.get(index).ok_or("the character changed")?;
            let prim = &model.meshes[part.mesh_index][part.prim];
            let base = world.assets.mesh(prim.mesh).ok_or("the mesh was unloaded")?;
            let size = world.scene.world_matrix(root).x_axis.truncate().length();
            let skin = &model.skins[part.skin.ok_or("the part has no skin")?];
            // The pose the model was made in, whatever it plays now.
            let joints: Vec<Mat4> = skin
                .joints
                .iter()
                .enumerate()
                .map(|(i, &node)| model.node_matrix(node) * skin.inverse_bind.get(i).copied().unwrap_or(Mat4::IDENTITY))
                .collect();
            let mut vertices = base.vertices.clone();
            for (i, v) in vertices.iter_mut().enumerate() {
                cpu_vertex(i, v, prim, &[], Some(&joints));
                v.position = (Vec3::from_array(v.position) * size).to_array();
            }
            let triangles = base.indices.as_chunks::<3>().0.to_vec();
            Ok(Skinned { vertices, triangles, from_owner: Mat4::from_scale(Vec3::splat(size)) })
        }
    }
}

/// Pictures over the mesh.
struct Maps {
    density: Option<ImageData>,
    length: Option<ImageData>,
    direction: Option<ImageData>,
    color: Option<ImageData>,
}

impl Maps {
    fn load(world: &World, spec: &HairComponent) -> Result<Self, String> {
        let one = |path: &str| -> Result<Option<ImageData>, String> {
            if path.is_empty() {
                return Ok(None);
            }
            let image = ImageData::load(&crate::vfs::jail(&world.assets.root, path)?)?;
            image.validate()?;
            Ok(Some(image))
        };
        Ok(Self {
            density: one(&spec.density_map)?,
            length: one(&spec.length_map)?,
            direction: one(&spec.direction_map)?,
            color: one(&spec.color_map)?,
        })
    }
}

fn sample(image: Option<&ImageData>, uv: Vec2) -> Option<[f32; 4]> {
    let image = image?;
    let at = |v: f32, n: u32| (((v - v.floor()) * n as f32) as u32).min(n.saturating_sub(1));
    Some(image.pixel(at(uv.x, image.width), at(uv.y, image.height)).map(|c| f32::from(c) / 255.0))
}

/// Triangles by the cells of a grid, to find the nearest one.
struct Grid {
    cell: f32,
    low: Vec3,
    size: [i32; 3],
    cells: HashMap<[i32; 3], Vec<u32>>,
}

impl Grid {
    fn new(skin: &Skinned) -> Self {
        let points = || skin.vertices.iter().map(|v| Vec3::from_array(v.position));
        let low = points().fold(Vec3::INFINITY, Vec3::min);
        let high = points().fold(Vec3::NEG_INFINITY, Vec3::max);
        let cell = ((high - low).max_element() / (skin.triangles.len() as f32).sqrt().clamp(1.0, 96.0)).max(1e-6);
        let mut grid = Self { cell, low, size: ((high - low) / cell).as_ivec3().to_array(), cells: HashMap::new() };
        for (i, t) in skin.triangles.iter().enumerate() {
            let (p, _) = skin.corner(*t);
            let (a, b) = (grid.at(p[0].min(p[1]).min(p[2])), grid.at(p[0].max(p[1]).max(p[2])));
            for x in a[0]..=b[0] {
                for y in a[1]..=b[1] {
                    for z in a[2]..=b[2] {
                        grid.cells.entry([x, y, z]).or_default().push(i as u32);
                    }
                }
            }
        }
        grid
    }

    fn at(&self, p: Vec3) -> [i32; 3] {
        let c = ((p - self.low) / self.cell).floor().as_ivec3().to_array();
        std::array::from_fn(|k| c[k].clamp(0, self.size[k]))
    }

    /// Triangle, place on it and distance.
    fn nearest(&self, skin: &Skinned, p: Vec3) -> Option<([u32; 3], [f32; 2], f32)> {
        let home = self.at(p);
        let most = self.size.iter().copied().max().unwrap_or(0) + 1;
        let mut best: Option<([u32; 3], [f32; 2], f32)> = None;
        for ring in 0..=most {
            // Everything in this ring is at least that far, however the point lies in its own cell.
            if best.is_some_and(|b| b.2 <= (ring - 1).max(0) as f32 * self.cell) {
                break;
            }
            for x in -ring..=ring {
                for y in -ring..=ring {
                    let edge = x.abs() == ring || y.abs() == ring;
                    let step = if edge || ring == 0 { 1 } else { 2 * ring as usize };
                    for z in (-ring..=ring).step_by(step) {
                        let Some(cell) = self.cells.get(&[home[0] + x, home[1] + y, home[2] + z]) else { continue };
                        for &i in cell {
                            let t = skin.triangles[i as usize];
                            let (bary, distance) = closest(p, skin.corner(t).0);
                            if best.is_none_or(|b| distance < b.2) {
                                best = Some((t, bary, distance));
                            }
                        }
                    }
                }
            }
        }
        best
    }
}

/// The point of a triangle nearest to `p` (Ericson, Real-Time Collision Detection, 5.1.5).
fn closest(p: Vec3, [a, b, c]: [Vec3; 3]) -> ([f32; 2], f32) {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    let (bp, cp) = (p - b, p - c);
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    let (va, vb, vc) = (d3 * d6 - d5 * d4, d5 * d2 - d1 * d6, d1 * d4 - d3 * d2);
    let bary = if d1 <= 0.0 && d2 <= 0.0 {
        [0.0, 0.0]
    } else if d3 >= 0.0 && d4 <= d3 {
        [1.0, 0.0]
    } else if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        [d1 / (d1 - d3), 0.0]
    } else if d6 >= 0.0 && d5 <= d6 {
        [0.0, 1.0]
    } else if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        [0.0, d2 / (d2 - d6)]
    } else if va <= 0.0 && d4 >= d3 && d5 >= d6 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        [1.0 - w, w]
    } else {
        let sum = va + vb + vc;
        if sum.abs() < 1e-30 { [0.0, 0.0] } else { [vb / sum, vc / sum] }
    };
    (bary, p.distance(a + ab * bary[0] + ac * bary[1]))
}

/// A strand before its guides are known.
#[derive(Clone, Debug)]
struct Seedling {
    triangle: [u32; 3],
    bary: [f32; 2],
    root: Vec3,
    frame: Quat,
    length: f32,
    tint: [f32; 3],
    /// The way it is combed, along the skin, in rest space.
    comb: Vec3,
    /// Points from the root in rest space, when somebody made them.
    own: Option<Vec<Vec3>>,
}

struct Field<'a> {
    spec: &'a HairComponent,
    skin: &'a Skinned,
    maps: &'a Maps,
    points: usize,
}

impl Field<'_> {
    /// The strand number `index` on a triangle; `None` where the density map has no hair.
    fn plant(&self, index: u64, triangle: [u32; 3], bary: [f32; 2], own: Option<Vec<Vec3>>) -> Option<Seedling> {
        let (p, n) = self.skin.corner(triangle);
        let uv = self.skin.uv(triangle, bary);
        let spec = self.spec;
        if sample(self.maps.density.as_ref(), uv).is_some_and(|d| d[0] <= hash(spec.seed, index, 1)) {
            return None;
        }
        let (root, frame) = surface(p, n, bary);
        let normal = frame * Vec3::Y;
        let full = sample(self.maps.length.as_ref(), uv).map_or(1.0, |c| c[0]);
        let shorter = 1.0 - spec.length_variation.clamp(0.0, 1.0) * hash(spec.seed, index, 2);
        let grey = |c: f32| if (c - 0.5).abs() < 0.006 { 0.0 } else { c * 2.0 - 1.0 };
        let painted = sample(self.maps.direction.as_ref(), uv)
            .and_then(|c| self.skin.uv_axes(triangle).map(|(u, v)| u * grey(c[0]) + v * grey(c[1])))
            .filter(|d| d.length_squared() > 1e-6);
        let comb = painted.unwrap_or(spec.direction);
        Some(Seedling {
            triangle,
            bary,
            root,
            frame,
            length: spec.length.max(1e-4) * full * shorter,
            tint: sample(self.maps.color.as_ref(), uv).map_or([1.0; 3], |c| [c[0], c[1], c[2]]),
            comb: (comb - normal * comb.dot(normal)).normalize_or_zero(),
            own,
        })
        .filter(|s| s.length > 1e-4 || s.own.is_some())
    }

    /// The plain form of a strand: out of the skin and along the comb.
    fn combed(&self, s: &Seedling, length: f32, unruly: Vec3) -> Vec<Vec3> {
        let normal = s.frame * Vec3::Y;
        let lay = if s.comb == Vec3::ZERO { 0.0 } else { self.spec.lay.clamp(0.0, 1.0) };
        let step = length / (self.points - 1) as f32;
        let mut at = Vec3::ZERO;
        let mut out = vec![at];
        for k in 1..self.points {
            let f = k as f32 / (self.points - 1) as f32;
            // A strand leaves the skin steeper than it ends.
            let flat = lay * (0.55 + 0.45 * f);
            let way = normal * (1.0 - flat) + s.comb * flat + unruly;
            at += way.normalize_or(normal) * step;
            out.push(at);
        }
        out
    }

    /// Curl and noise of a strand, as a way off its plain form. `lock` is the lock it belongs to.
    fn wild(&self, index: u64, lock: u64, length: f32, axis: Vec3) -> impl Fn(f32) -> Vec3 + use<> {
        let spec = self.spec;
        let (u, v) = axis.any_orthonormal_pair();
        let phase = hash(spec.seed, lock, 11) * TAU + (hash(spec.seed, index, 12) - 0.5) * TAU * (1.0 - spec.clump) * 0.5;
        let (curl, turns) = (spec.curl.max(0.0), spec.curl_turns * TAU * (0.85 + 0.3 * hash(spec.seed, lock, 13)));
        let size = spec.noise.clamp(0.0, 1.0) * length * 0.07;
        let r: [f32; 6] = std::array::from_fn(|i| hash(spec.seed, index, 20 + i as u64));
        move |f: f32| {
            let grown = smooth(0.0, 0.25, f);
            let a = phase + turns * f;
            let coil = (u * a.cos() + v * a.sin()) * curl * grown;
            let wave = |a: f32, b: f32| (f * (3.0 + 5.0 * a) + a * TAU).sin() + 0.4 * (f * (9.0 + 12.0 * b) + b * TAU).sin();
            coil + (u * wave(r[0], r[1]) + v * wave(r[2], r[3])) * size * f * (0.4 + 0.6 * r[4])
        }
    }
}

/// Cuts a line into equal pieces.
fn resample(line: &[Vec3], points: usize) -> Vec<Vec3> {
    let total: f32 = line.windows(2).map(|w| w[0].distance(w[1])).sum();
    let mut out = Vec::with_capacity(points);
    let (mut at, mut passed) = (0, 0.0);
    for k in 0..points {
        let want = total * k as f32 / (points - 1).max(1) as f32;
        while at + 2 < line.len() && passed + line[at].distance(line[at + 1]) < want {
            passed += line[at].distance(line[at + 1]);
            at += 1;
        }
        let piece = line[at].distance(line[at + 1]);
        out.push(line[at].lerp(line[at + 1], if piece > 1e-9 { ((want - passed) / piece).clamp(0.0, 1.0) } else { 0.0 }));
    }
    out
}

fn length_of(points: &[Vec3]) -> f32 {
    points.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// Strands made by hand become seedlings that stand on the nearest place of the skin.
fn from_curves(field: &Field, curves: &[Vec<Vec3>], count: usize) -> Vec<Seedling> {
    let (skin, spec) = (field.skin, field.spec);
    let grid = (!skin.triangles.is_empty()).then(|| Grid::new(skin));
    let every = curves.len().div_ceil(MAX_STRANDS as usize).max(1);
    let lines: Vec<&Vec<Vec3>> =
        curves.iter().step_by(every).filter(|c| c.len() > 1 && c.iter().all(|p| p.is_finite()) && length_of(c) > 1e-5).collect();
    let mut lines: Vec<Vec<Vec3>> = tasks::map(&lines, 64, |line| {
        let mut line: Vec<Vec3> = line.iter().map(|&p| skin.from_owner.transform_point3(p)).collect();
        // Some programs write strands from the tip.
        if let (Some(grid), Some(&last)) = (&grid, line.last()) {
            let to = |p: Vec3| grid.nearest(skin, p).map_or(f32::MAX, |n| n.2);
            if to(last) < to(line[0]) * 0.5 {
                line.reverse();
            }
        }
        resample(&line, field.points)
    });
    // Neighbours next to each other in the file must not vanish together when the coat gets thinner.
    let mut order: Vec<(u32, usize)> = (0..lines.len()).map(|i| ((hash(spec.seed, i as u64, 3) * 1e9) as u32, i)).collect();
    order.sort_unstable();
    lines = order.iter().map(|&(_, i)| std::mem::take(&mut lines[i])).collect();
    let plant = |index: usize, line: &[Vec3]| -> Option<Seedling> {
        let own: Vec<Vec3> = line.iter().map(|&p| p - line[0]).collect();
        let length = length_of(&own);
        if let Some((triangle, bary, _)) = grid.as_ref().and_then(|g| g.nearest(skin, line[0])) {
            return field.plant(index as u64, triangle, bary, Some(own)).map(|s| Seedling { length, ..s });
        }
        let comb = Vec3::ZERO;
        let (triangle, bary) = ([NO_TRIANGLE; 3], [0.0; 2]);
        Some(Seedling { triangle, bary, root: line[0], frame: Quat::IDENTITY, length, tint: [1.0; 3], comb, own: Some(own) })
    };
    let more = count.saturating_sub(lines.len());
    // Between far more curves than this there is nothing left to fill.
    let near: Vec<[usize; 2]> = if more > 0 && lines.len() <= 20_000 {
        tasks::map(&lines, 16, |line| {
            let mut best = [(f32::MAX, 0); 2];
            for (i, other) in lines.iter().enumerate() {
                let d = other[0].distance_squared(line[0]);
                if d < 1e-12 {
                    continue;
                }
                if d < best[0].0 {
                    best = [(d, i), best[0]];
                } else if d < best[1].0 {
                    best[1] = (d, i);
                }
            }
            best.map(|b| b.1)
        })
    } else {
        Vec::new()
    };
    let total = lines.len() + if near.is_empty() || lines.len() < 3 { 0 } else { more };
    let numbers: Vec<usize> = (0..total).collect();
    let made = tasks::map(&numbers, 256, |&i| {
        if let Some(line) = lines.get(i) {
            return plant(i, line);
        }
        let a = i % lines.len();
        let [b, c] = near[a];
        let r: [f32; 2] = std::array::from_fn(|k| hash(spec.seed, i as u64, 5 + k as u64) * 0.5);
        let mixed: Vec<Vec3> =
            lines[a].iter().zip(&lines[b]).zip(&lines[c]).map(|((a, b), c)| *a + (*b - *a) * r[0] + (*c - *a) * r[1]).collect();
        plant(i, &mixed)
    });
    made.into_iter().flatten().collect()
}

/// Strands spread over the mesh by its area.
fn scattered(field: &Field) -> Result<Vec<Seedling>, String> {
    let (skin, spec) = (field.skin, field.spec);
    let mut total = 0.0f64;
    let sums: Vec<f64> = skin
        .triangles
        .iter()
        .map(|t| {
            let (p, _) = skin.corner(*t);
            total += f64::from((p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5);
            total
        })
        .collect();
    if !sums.is_empty() && !(total > 0.0 && total.is_finite()) {
        return Err("the mesh has no surface to grow on at this scale".into());
    }
    if sums.is_empty() {
        return Err("the object has no mesh to grow on: give it one, or strands of your own".into());
    }
    let count = if spec.density > 0.0 { (f64::from(spec.density) * total) as u32 } else { spec.count };
    let numbers: Vec<u32> = (0..count.min(limit(field.points))).collect();
    let start = f64::from(hash(spec.seed, 0, 6));
    let made = tasks::map(&numbers, 512, |&i| {
        // Steps of the golden ratio visit all of the area evenly, however many strands there are.
        let place = (start + f64::from(i) * 0.618_033_988_749_894_9).fract() * total;
        let t = skin.triangles[sums.partition_point(|&s| s < place).min(sums.len() - 1)];
        let (a, b) = (hash(spec.seed, u64::from(i), 7).sqrt(), hash(spec.seed, u64::from(i), 8));
        field.plant(u64::from(i), t, [a * (1.0 - b), a * b], None)
    });
    Ok(made.into_iter().flatten().collect())
}

fn limit(points: usize) -> u32 {
    MAX_STRANDS.min((MAX_POINTS / points) as u32)
}

/// Evenly spread seedlings: each next one is the farthest from all before.
fn pick(all: &[Seedling], count: usize) -> Vec<usize> {
    // The first ones are a fair sample already.
    let pool = &all[..all.len().min(count * 12)];
    if pool.is_empty() || count == 0 {
        return Vec::new();
    }
    let mut far = vec![f32::MAX; pool.len()];
    let mut out = Vec::with_capacity(count.min(pool.len()));
    let mut next = 0;
    while out.len() < count.min(pool.len()) {
        out.push(next);
        let root = pool[next].root;
        let mut most = (-1.0, 0);
        for (i, s) in pool.iter().enumerate() {
            far[i] = far[i].min(s.root.distance_squared(root));
            if far[i] > most.0 {
                most = (far[i], i);
            }
        }
        if most.0 <= 0.0 {
            break;
        }
        next = most.1;
    }
    out
}

/// The three guides nearest to a strand and how much of it each carries.
fn carried(guides: &[GuideSeed], s: &Seedling, clump: f32) -> ([u32; 3], [f32; 3]) {
    let mut best = [(f32::MAX, 0u32); 3];
    let normal = s.frame * Vec3::Y;
    for (i, g) in guides.iter().enumerate() {
        // The other side of a thin thing is near, but not a neighbour.
        let across = 1.5 - 0.5 * normal.dot(g.frame * Vec3::Y);
        let d = g.root.distance_squared(s.root) * across * across;
        if d < best[2].0 {
            best[2] = (d, i as u32);
            best.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        }
    }
    let first = best[0];
    let best = best.map(|b| if b.0 == f32::MAX { first } else { b });
    let pull = |d: f32| 1.0 / (d + first.0 * 0.05 + 1e-10);
    let sum: f32 = best.iter().map(|b| pull(b.0)).sum();
    let mut weights = best.map(|b| pull(b.0) / sum * (1.0 - clump));
    weights[0] += clump;
    (best.map(|b| b.1), weights)
}

fn along(points: &[Vec3], at: f32) -> Vec3 {
    let at = at.clamp(0.0, 1.0) * (points.len() - 1) as f32;
    let k = (at as usize).min(points.len() - 2);
    points[k].lerp(points[k + 1], at - k as f32)
}

/// A capsule in a mesh that is no character: a head, a ball, an animal of one piece.
fn core(skin: &Skinned) -> Option<(Vec3, Vec3, f32)> {
    let points = || skin.vertices.iter().map(|v| Vec3::from_array(v.position));
    let (low, high) = (points().fold(Vec3::INFINITY, Vec3::min), points().fold(Vec3::NEG_INFINITY, Vec3::max));
    let (half, middle) = ((high - low) * 0.5, (high + low) * 0.5);
    if skin.vertices.is_empty() || half.min_element() < half.max_element() * 0.2 {
        return None;
    }
    let axis = half.max_position();
    let radius = (half.element_sum() - half[axis]) * 0.5;
    let mut way = Vec3::ZERO;
    way[axis] = (half[axis] - radius).max(0.0);
    Some((middle - way, middle + way, radius))
}

/// The capsules of a character in rest space.
fn rest_shapes(world: &World, origin: &Origin, grown: &Grown) -> Vec<(Vec3, Vec3, f32)> {
    if let Some(core) = grown.core {
        return vec![core];
    }
    let Skin::Part { root, .. } = origin.skin else { return Vec::new() };
    let Some(model) = world.animator.instances.get(&root).and_then(|i| world.assets.model(i.model)) else { return Vec::new() };
    let size = world.scene.world_matrix(root).x_axis.truncate().length();
    let one = |c: &BodyCapsule| {
        let m = Mat4::from_scale(Vec3::splat(size)) * model.node_matrix(c.node);
        (m.transform_point3(c.a), m.transform_point3(c.b), c.radius * m.x_axis.truncate().length())
    };
    grown.capsules.iter().map(one).collect()
}

fn curves_of(world: &World, id: ObjectId, spec: &HairComponent) -> Result<Option<Vec<Vec<Vec3>>>, String> {
    if let Some((_, curves)) = world.hairs.given.get(&id).and_then(|g| g.curves.as_ref()) {
        return Ok(Some(curves.to_vec()));
    }
    if spec.curves.is_empty() {
        return Ok(None);
    }
    let sets = spark_import::curves::read(&crate::vfs::jail(&world.assets.root, &spec.curves)?)?;
    if sets.is_empty() {
        return Err(format!("'{}' has no lines to make strands of", spec.curves));
    }
    Ok(Some(sets.into_iter().flat_map(|s| s.curves).collect()))
}

pub(super) fn grow(world: &World, id: ObjectId, spec: &HairComponent, origin: &Origin) -> Result<Grown, String> {
    let points = spec.segments.clamp(1, MAX_SEGMENTS) as usize + 1;
    let skin = skinned(world, id, origin)?;
    let maps = Maps::load(world, spec)?;
    let field = Field { spec, skin: &skin, maps: &maps, points };
    let curves = curves_of(world, id, spec)?;
    let seedlings = match &curves {
        Some(curves) => {
            let mut all = from_curves(&field, curves, spec.count.min(limit(points)) as usize);
            all.truncate(limit(points) as usize);
            all
        }
        None => scattered(&field)?,
    };
    let mut out = Grown::default();
    match origin.skin {
        Skin::Part { root, .. } => out.capsules = body(world, root, &[], &[]),
        _ => out.core = core(&skin),
    }
    let shapes = rest_shapes(world, origin, &out);
    for &i in &pick(&seedlings, spec.guides.min(MAX_GUIDES) as usize) {
        let s = &seedlings[i];
        // A guide has the full length of its place; its strands are what is shorter.
        let full = sample(maps.length.as_ref(), if skin.triangles.is_empty() { Vec2::ZERO } else { skin.uv(s.triangle, s.bary) });
        let length = spec.length.max(1e-4) * full.map_or(1.0, |c| c[0]).max(0.02);
        let line = s.own.clone().unwrap_or_else(|| field.combed(s, length, Vec3::ZERO));
        let near = shapes.iter().map(|&(a, b, _)| segment(s.root, a, b).length()).collect();
        out.guides.push(GuideSeed { triangle: s.triangle, bary: s.bary, root: s.root, frame: s.frame, points: line, near });
    }
    let guides = &out.guides;
    let clump = spec.clump.clamp(0.0, 1.0);
    let numbered: Vec<(usize, &Seedling)> = seedlings.iter().enumerate().collect();
    let strands: Vec<(StrandRoot, Vec<[f32; 4]>)> = tasks::map(&numbered, 256, |&(i, s)| {
        let index = i as u64;
        let tint = s.tint.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u32);
        let mut root = StrandRoot {
            triangle: s.triangle,
            tint: tint[0] | tint[1] << 8 | tint[2] << 16 | ((hash(spec.seed, index, 9) * 255.0) as u32) << 24,
            bary: s.bary,
            length: s.length,
            reach: 1.0,
            seed: (hash(spec.seed, index, 10) * 16_777_216.0) as u32,
            width: 0.75 + 0.5 * hash(spec.seed, index, 14),
            ..StrandRoot::default()
        };
        let last = (points - 1) as f32;
        let flat = |v: Vec3| [v.x, v.y, v.z, 0.0];
        if guides.is_empty() {
            let normal = s.frame * Vec3::Y;
            let line = s.own.clone().unwrap_or_else(|| {
                let random = Vec3::from_array(std::array::from_fn(|k| hash(spec.seed, index, 30 + k as u64) - 0.5));
                field.combed(s, s.length, random * spec.noise)
            });
            // Neighbours lean together: the cell of a grid over the coat is their lock.
            let cell = (spec.length * 0.6).max(1e-4);
            let lock = (s.root / cell).floor();
            let [x, y, z] = lock.as_ivec3().to_array().map(|v| u64::from(v as u32 & 0x1f_ffff));
            let lock_id = x | y << 21 | z << 42;
            let middle = (lock + Vec3::from_array(std::array::from_fn(|k| hash(spec.seed, lock_id, 40 + k as u64)))) * cell;
            let pull = (middle - s.root) - normal * (middle - s.root).dot(normal);
            let wild = field.wild(index, lock_id, s.length, normal);
            let back = s.frame.inverse();
            let shape = line.iter().enumerate().map(|(k, &p)| {
                let f = k as f32 / last;
                let place = if s.own.is_some() { p } else { p + wild(f) + pull * clump * f * f * 0.8 };
                // Without a triangle there are no axes but those of the object, and the root is kept in the first point.
                if s.triangle[0] == NO_TRIANGLE { flat(if k == 0 { s.root } else { place }) } else { flat(back * place) }
            });
            return (root, shape.collect());
        }
        let bound = if s.own.is_some() { 0.0 } else { clump };
        (root.guides, root.weights) = carried(guides, s, bound * 0.8);
        let of = |k: usize| &guides[root.guides[k] as usize];
        let reach: f32 = (0..3).map(|k| length_of(&of(k).points) * root.weights[k]).sum();
        root.reach = if s.own.is_some() { 1.0 } else { (s.length / reach.max(1e-6)).min(1.0) };
        let nearest = of(0);
        let axis = (nearest.points[points - 1]).normalize_or(Vec3::Y);
        let wild = field.wild(index, u64::from(root.guides[0]), s.length, axis);
        let apart = s.root - nearest.root;
        let shape = (0..points).map(|k| {
            let f = k as f32 / last;
            let base = (0..3).map(|g| along(&of(g).points, f * root.reach) * root.weights[g]).sum::<Vec3>();
            let off = match &s.own {
                Some(own) => own[k] - base,
                None => wild(f) - apart * clump * smooth(0.05, 1.0, f) * 0.92,
            };
            // The first point is where the strand stands: nothing to add, so it carries the root of a loose strand.
            if k == 0 { flat(if s.triangle[0] == NO_TRIANGLE { s.root } else { Vec3::ZERO }) } else { flat(off) }
        });
        (root, shape.collect())
    });
    let groom = &mut out.groom;
    groom.points = points as u32;
    groom.guides = out.guides.len() as u32;
    groom.length = strands.iter().map(|s| s.0.length).fold(0.0, f32::max);
    for (root, shape) in strands {
        if !out.guides.is_empty() {
            let apart = seedlings[groom.roots.len()].root.distance(out.guides[root.guides[0] as usize].root);
            let off = shape[1..].iter().map(|s| Vec3::from_slice(&s[..3]).length()).fold(0.0, f32::max);
            groom.spread = groom.spread.max(apart + off);
        }
        groom.roots.push(root);
        groom.shape.extend(shape);
    }
    Ok(out)
}
