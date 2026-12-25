//! Fills the pictures: every texel sends rays into the scene and adds up what comes back.

use std::collections::{HashMap, HashSet};

use glam::{IVec3, Mat4, Vec2, Vec3};

use super::{
    LAYERS, Lightmap, Shape, Surface,
    file::{MAX_PAGES, MAX_SIDE},
    mesh_hash, receives, rgb9e5, still, surface_key,
    trace::{Lamp, Matter, Tracer, Triangle},
    unwrap::{Flat, unwrap},
};
use crate::{Assets, MeshId, World, tasks};

/// What `spark bake-light` may be told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeOptions {
    /// Texels per metre of surface.
    pub texels: f32,
    /// Rays per texel.
    pub rays: u32,
    /// How many times light bounces.
    pub bounces: u32,
}

impl Default for BakeOptions {
    fn default() -> Self {
        Self { texels: 5.0, rays: 256, bounces: 4 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BakeReport {
    pub objects: usize,
    pub surfaces: usize,
    pub triangles: usize,
    pub lamps: usize,
    pub texels: usize,
    pub pages: u32,
    pub size: u32,
}

/// Largest side of the picture of one mesh: a page less its border.
const MAX_SURFACE: u32 = MAX_SIDE;
/// Texels along the longest side of a small thing.
const FEWEST: f32 = 14.0;

struct Job {
    surface: usize,
    mesh: MeshId,
    flat: usize,
    /// The object in the tracer, and how far its own surface may be from this level of detail (0 = the same mesh).
    object: u32,
    near: f32,
    place: Mat4,
}

/// Where a texel lies in the world.
#[derive(Clone, Copy)]
struct Spot {
    at: Vec3,
    normal: Vec3,
    /// Outside of its triangle, in texels squared.
    outside: f32,
}

/// Light, share of the sky and direction of one texel.
#[derive(Clone, Copy, Default)]
struct Texel {
    light: Vec3,
    sky: Vec3,
    from: Vec3,
    valid: bool,
}

/// Bakes everything in the world that stands still. `progress` hears the share of the work that is done.
pub fn bake(world: &World, name: &str, options: BakeOptions, progress: impl Fn(f32)) -> Result<(Lightmap, BakeReport), String> {
    let (mut mats, mut visible) = (Vec::new(), Vec::new());
    world.scene.compute_world_transforms(1.0, &mut mats, &mut visible);
    let mut report = BakeReport::default();
    let (tracer, numbers) = gather(world, &mats, &visible);
    report.triangles = tracer.triangles.len();
    let lamps = lamps(world, &mats, &visible);
    report.lamps = lamps.len();

    // Every mesh at every size is laid out once.
    let mut hashes = HashMap::new();
    let mut shapes: HashMap<(u64, [u32; 4]), Option<usize>> = HashMap::new();
    let mut flats: Vec<Flat> = Vec::new();
    let mut map = Lightmap { name: name.to_owned(), ..Default::default() };
    let mut jobs: Vec<Job> = Vec::new();
    let mut keys = HashSet::new();
    for (id, object) in world.scene.iter() {
        let place = mats[id.index() as usize];
        if !visible[id.index() as usize] || !receives(object) {
            continue;
        }
        let Some(&number) = numbers.get(&id.index()) else { continue };
        let before = jobs.len();
        let mut levels: Vec<(f32, MeshId)> = object.mesh.iter().map(|&m| (0.0, m)).chain(object.lod.iter().copied()).collect();
        levels.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (level, (_, mesh)) in levels.into_iter().enumerate() {
            let hash = mesh_hash(&mut hashes, &world.assets, mesh);
            let key = surface_key(hash, &place, world.origin.at());
            if world.assets.impostor(mesh).is_some() || !keys.insert(key) {
                continue;
            }
            let size = Vec3::new(place.x_axis.length(), place.y_axis.length(), place.z_axis.length());
            let bounds = world.assets.mesh_bounds(mesh);
            let extent = ((bounds.max - bounds.min) * size).max_element().max(1e-3);
            // Light on a small thing changes over its own size, not over metres.
            let density = options.texels.max(FEWEST / extent) * 0.5f32.powi(level.min(4) as i32);
            let shape = (hash, [size.x, size.y, size.z, density].map(|v| ((v * 1024.0).round() / 1024.0).to_bits()));
            let flat = *shapes.entry(shape).or_insert_with(|| {
                let data = world.assets.mesh(mesh)?;
                let points: Vec<Vec3> = data.vertices.iter().map(|v| Vec3::from(v.position) * size).collect();
                let flat = unwrap(data, &points, density, MAX_SURFACE)?;
                map.shapes.push(Shape { split: flat.shape.split.clone(), uvs: flat.shape.uvs.clone() });
                flats.push(flat);
                Some(flats.len() - 1)
            });
            let Some(flat) = flat else { continue };
            let near = if level == 0 { 0.0 } else { ((bounds.max - bounds.min) * size).length() * 0.04 };
            map.surfaces.push(Surface { key, shape: flat as u32, page: 0, rect: [0.0; 4] });
            jobs.push(Job { surface: map.surfaces.len() - 1, mesh, flat, object: number, near, place });
        }
        report.objects += usize::from(jobs.len() > before);
    }
    if jobs.is_empty() {
        return Err("nothing in this scene stands still and can keep baked light".into());
    }
    report.surfaces = map.surfaces.len();
    let sizes: Vec<[u32; 2]> = jobs.iter().map(|j| flats[j.flat].size).collect();
    let corners = pages(&mut map, &sizes)?;
    (report.pages, report.size) = (map.pages, map.size);
    map.texels = vec![0; (map.size * map.size * map.pages * LAYERS) as usize];

    let scene = Scene { tracer: &tracer, lamps: &lamps, near: nearby(&lamps), sun: sun(world), options };
    let total: u64 = sizes.iter().map(|s| u64::from(s[0] * s[1])).sum();
    let mut done = 0;
    for ((job, size), corner) in jobs.iter().zip(&sizes).zip(&corners) {
        let spots = spots(&flats[job.flat], world, job, &tracer);
        report.texels += spots.iter().flatten().count();
        let seeds: Vec<(usize, Option<Spot>)> = spots.iter().copied().enumerate().collect();
        let mut texels =
            tasks::map(&seeds, 16, |&(i, spot)| spot.map_or(Texel::default(), |s| scene.texel(s, hash(job.surface as u32, i as u32))));
        smooth(&mut texels, &spots, *size, options.texels);
        spread(&mut texels, *size);
        let page = map.surfaces[job.surface].page;
        let side = map.size as usize;
        for (i, t) in texels.iter().enumerate() {
            let (x, y) = (corner[0] as usize + i % size[0] as usize, corner[1] as usize + i / size[0] as usize);
            for (layer, color) in [t.light, t.sky, t.from * 0.5 + 0.5].into_iter().enumerate() {
                map.texels[((page * LAYERS) as usize + layer) * side * side + y * side + x] = rgb9e5(color);
            }
        }
        done += u64::from(size[0] * size[1]);
        progress(done as f32 / total as f32);
    }
    Ok((map, report))
}

/// Places the pictures on pages, the high ones first, and picks the smallest page that will do.
fn pages(map: &mut Lightmap, sizes: &[[u32; 2]]) -> Result<Vec<[u32; 2]>, String> {
    let area: u64 = sizes.iter().map(|s| u64::from(s[0]) * u64::from(s[1])).sum();
    let widest = sizes.iter().map(|s| s[0].max(s[1])).max().unwrap_or(1);
    let mut side = widest.max(((area as f64).sqrt() * 1.05) as u32).next_power_of_two().clamp(64, MAX_SIDE);
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(sizes[i][1]), std::cmp::Reverse(sizes[i][0]), i));
    loop {
        let mut out = vec![([0; 2], 0u32); sizes.len()];
        let (mut x, mut y, mut row, mut page) = (0, 0, 0, 0);
        for &i in &order {
            let [w, h] = sizes[i];
            if x + w > side {
                (x, y, row) = (0, y + row, 0);
            }
            if y + h > side {
                (x, y, row, page) = (0, 0, 0, page + 1);
            }
            out[i] = ([x, y], page);
            (x, row) = (x + w, row.max(h));
        }
        if page > 0 && side < MAX_SIDE {
            side *= 2;
            continue;
        }
        if page >= MAX_PAGES {
            return Err(format!(
                "the light needs {} pages of {side} x {side} and there may be {MAX_PAGES}: bake with fewer --texels",
                page + 1
            ));
        }
        (map.size, map.pages) = (side, page + 1);
        for (i, (corner, page)) in out.iter().enumerate() {
            let s = side as f32;
            let surface = &mut map.surfaces[i];
            surface.page = *page;
            surface.rect = [sizes[i][0] as f32 / s, sizes[i][1] as f32 / s, corner[0] as f32 / s, corner[1] as f32 / s];
        }
        return Ok(out.into_iter().map(|o| o.0).collect());
    }
}

/// All triangles that light can hit, and the number of every object by its slot.
fn gather<'a>(world: &'a World, mats: &[Mat4], visible: &[bool]) -> (Tracer<'a>, HashMap<u32, u32>) {
    let mut triangles = Vec::new();
    let mut matter = Vec::new();
    let mut numbers = HashMap::new();
    for (id, object) in world.scene.iter() {
        let i = id.index() as usize;
        let m = &object.material;
        let Some(data) = object.mesh.and_then(|mesh| world.assets.mesh(mesh)) else { continue };
        if !visible[i] || !still(object) || object.terrain().is_some() || object.water.is_some() || m.is_transparent() {
            continue;
        }
        let surface = matter.len() as u32;
        numbers.insert(id.index(), surface);
        let rgb = |c: [f32; 4]| Vec3::new(c[0], c[1], c[2]);
        let image = |t: Option<crate::TextureId>| image(&world.assets, t);
        matter.push(Matter {
            color: if m.unlit { Vec3::ZERO } else { rgb(m.color.to_linear()) },
            glow: if m.unlit { rgb(m.color.to_linear()) } else { rgb(m.emissive.to_linear()) },
            texture: image(m.texture),
            glow_map: if m.unlit { image(m.texture) } else { image(m.emissive_map) },
            tiling: Vec2::new(m.tiling.x, m.tiling.y),
            cutoff: m.alpha_cutoff,
            layers: m.layers,
            casts: m.cast_shadow,
            thin: m.double_sided,
        });
        let place = &mats[i];
        for t in data.indices.as_chunks::<3>().0 {
            let [Some(a), Some(b), Some(c)] = t.map(|i| data.vertices.get(i as usize)) else { continue };
            let [pa, pb, pc] = [a, b, c].map(|v| place.transform_point3(Vec3::from(v.position)));
            triangles.push(Triangle {
                a: pa,
                e1: pb - pa,
                e2: pc - pa,
                uv: [a, b, c].map(|v| Vec2::from(v.uv)),
                tint: (rgb(a.color) + rgb(b.color) + rgb(c.color)) / 3.0,
                surface,
            });
        }
    }
    for (_, terrain) in world.terrains.iter() {
        ground(world, terrain, mats, &mut triangles, &mut matter);
    }
    (Tracer::new(triangles, matter), numbers)
}

/// Samples along each side of a terrain, at most: fine enough for the light it throws back.
const GROUND: usize = 1025;

/// A terrain from its heights: its pieces only exist around the camera.
fn ground<'a>(world: &World, terrain: &crate::Terrain, mats: &[Mat4], triangles: &mut Vec<Triangle>, matter: &mut Vec<Matter<'a>>) {
    let place = terrain.object().and_then(|id| mats.get(id.index() as usize)).copied().unwrap_or(Mat4::IDENTITY);
    let side = terrain.resolution().min(GROUND);
    let size = terrain.size();
    let at = |x: usize, z: usize| {
        let share = Vec2::new(x as f32, z as f32) / (side - 1).max(1) as f32 - 0.5;
        let p = share * size;
        place.transform_point3(Vec3::new(p.x, terrain.height(p.x, p.y), p.y))
    };
    let surface = matter.len() as u32;
    matter.push(Matter {
        // Its texture is a sheet with all the layers; their average has to do.
        color: image(&world.assets, Some(terrain.albedo_atlas())).map_or(Vec3::splat(0.5), average),
        glow: Vec3::ZERO,
        texture: None,
        glow_map: None,
        tiling: Vec2::ONE,
        cutoff: 0.0,
        layers: u32::MAX,
        casts: true,
        thin: false,
    });
    for z in 0..side.saturating_sub(1) {
        for x in 0..side - 1 {
            let [a, b, c, d] = [at(x, z), at(x, z + 1), at(x + 1, z + 1), at(x + 1, z)];
            for (b, c) in [(b, c), (c, d)] {
                triangles.push(Triangle { a, e1: b - a, e2: c - a, uv: [Vec2::ZERO; 3], tint: Vec3::ONE, surface });
            }
        }
    }
}

fn average(image: &crate::ImageData) -> Vec3 {
    let steps = 32;
    let at = (0..steps * steps).map(|i| Vec2::new((i % steps) as f32 + 0.5, (i / steps) as f32 + 0.5) / steps as f32);
    at.map(|uv| Matter::texel(image, uv)).fold(Vec3::ZERO, |sum, t| sum + Vec3::new(t[0], t[1], t[2])) / (steps * steps) as f32
}

fn image(assets: &Assets, texture: Option<crate::TextureId>) -> Option<&crate::ImageData> {
    texture.and_then(|t| assets.texture(t)).filter(|t| !t.pixels.is_empty())
}

fn lamps(world: &World, mats: &[Mat4], visible: &[bool]) -> Vec<Lamp> {
    let mut out = Vec::new();
    for (id, object) in world.scene.iter() {
        let i = id.index() as usize;
        let Some(light) = object.light.filter(|l| l.intensity > 0.0 && visible[i] && (l.baked || !object.has_tag("moving"))) else {
            continue;
        };
        let m = &mats[i];
        let dir = m.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Z);
        let right = m.transform_vector3(Vec3::X);
        let right = (right - dir * right.dot(dir)).try_normalize().unwrap_or_else(|| dir.any_orthonormal_vector());
        let c = light.color.to_linear();
        out.push(Lamp { light, at: m.w_axis.truncate(), dir, right, color: Vec3::new(c[0], c[1], c[2]) * light.intensity });
    }
    out
}

/// Direction towards the sun and its light.
fn sun(world: &World) -> Option<(Vec3, Vec3, u32)> {
    let sun = &world.scene.sun;
    let c = sun.color.to_linear();
    let to = (-sun.direction).try_normalize()?;
    (sun.intensity > 0.0).then(|| (to, Vec3::new(c[0], c[1], c[2]) * sun.intensity, sun.layers))
}

/// The place in the world of every texel of a surface, `None` where there is nothing.
fn spots(flat: &Flat, world: &World, job: &Job, tracer: &Tracer) -> Vec<Option<Spot>> {
    let [width, height] = flat.size;
    let mut out: Vec<Option<Spot>> = vec![None; (width * height) as usize];
    let normals = job.place.inverse().transpose();
    let Some(mesh) = world.assets.mesh(job.mesh) else { return out };
    for t in flat.indices.as_chunks::<3>().0 {
        let uv = t.map(|i| flat.uvs[i as usize]);
        let corner = t.map(|i| {
            let v = &mesh.vertices[flat.from[i as usize] as usize];
            (job.place.transform_point3(Vec3::from(v.position)), normals.transform_vector3(Vec3::from(v.normal)).normalize_or_zero())
        });
        let flat_normal = (corner[1].0 - corner[0].0).cross(corner[2].0 - corner[0].0).normalize_or_zero();
        let low = (uv[0].min(uv[1]).min(uv[2]) - 1.0).floor().max(Vec2::ZERO);
        let high = (uv[0].max(uv[1]).max(uv[2]) + 1.0).ceil();
        for y in low.y as u32..(high.y as u32).min(height) {
            for x in low.x as u32..(high.x as u32).min(width) {
                let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let (weights, outside) = closest(p, uv);
                let slot = &mut out[(y * width + x) as usize];
                if outside > 1.0 || slot.is_some_and(|s| s.outside <= outside) {
                    continue;
                }
                let at = corner[0].0 * weights.x + corner[1].0 * weights.y + corner[2].0 * weights.z;
                let normal = corner[0].1 * weights.x + corner[1].1 * weights.y + corner[2].1 * weights.z;
                *slot = Some(Spot { at, normal: normal.normalize_or(flat_normal), outside });
            }
        }
    }
    if job.near > 0.0 {
        // A coarse level cuts through the real shape; what counts is the light on that.
        for spot in out.iter_mut().flatten() {
            let hit = tracer.nearest(spot.at + spot.normal * job.near, -spot.normal, job.near * 2.0);
            if let Some(hit) = hit.filter(|h| !h.back && tracer.triangles[h.triangle as usize].surface == job.object) {
                spot.at += spot.normal * (job.near - hit.distance);
            }
        }
    }
    out
}

/// Weights of the corners at the point of a triangle nearest to `p`, and how far away it is, squared.
fn closest(p: Vec2, [a, b, c]: [Vec2; 3]) -> (Vec3, f32) {
    let area = (b - a).perp_dot(c - a);
    if area.abs() > 1e-9 {
        let v = (p - a).perp_dot(c - a) / area;
        let w = (b - a).perp_dot(p - a) / area;
        if v >= 0.0 && w >= 0.0 && v + w <= 1.0 {
            return (Vec3::new(1.0 - v - w, v, w), 0.0);
        }
    }
    let edge = |from: Vec2, to: Vec2| {
        let side = to - from;
        let t = ((p - from).dot(side) / side.length_squared().max(1e-12)).clamp(0.0, 1.0);
        (t, (from + side * t).distance_squared(p))
    };
    let (ab, bc, ca) = (edge(a, b), edge(b, c), edge(c, a));
    if ab.1 <= bc.1 && ab.1 <= ca.1 {
        (Vec3::new(1.0 - ab.0, ab.0, 0.0), ab.1)
    } else if bc.1 <= ca.1 {
        (Vec3::new(0.0, 1.0 - bc.0, bc.0), bc.1)
    } else {
        (Vec3::new(ca.0, 0.0, 1.0 - ca.0), ca.1)
    }
}

fn hash(a: u32, b: u32) -> u32 {
    let mut h = a.wrapping_mul(0x9e37_79b9) ^ b.wrapping_mul(0x85eb_ca6b);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

/// Numbers from 0 to 1, the same ones on every computer.
struct Dice(u32);

impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        let word = ((self.0 >> ((self.0 >> 28) + 4)) ^ self.0).wrapping_mul(277_803_737);
        (((word >> 22) ^ word) >> 8) as f32 / 16_777_216.0
    }

    fn pair(&mut self) -> Vec2 {
        Vec2::new(self.roll(), self.roll())
    }
}

struct Scene<'a> {
    tracer: &'a Tracer<'a>,
    lamps: &'a [Lamp],
    /// Lamps that reach into each cell of [`CELL`] metres.
    near: HashMap<IVec3, Vec<u32>>,
    sun: Option<(Vec3, Vec3, u32)>,
    options: BakeOptions,
}

const CELL: f32 = 8.0;

fn cell(p: Vec3) -> IVec3 {
    (p / CELL).floor().as_ivec3()
}

fn nearby(lamps: &[Lamp]) -> HashMap<IVec3, Vec<u32>> {
    let mut out: HashMap<IVec3, Vec<u32>> = HashMap::new();
    for (i, lamp) in lamps.iter().enumerate() {
        // Beyond half a kilometre a lamp is a sun; the cells would take more room than they save.
        let reach = lamp.light.range.min(512.0);
        let (low, high) = (cell(lamp.at - reach), cell(lamp.at + reach));
        for z in low.z..=high.z {
            for y in low.y..=high.y {
                for x in low.x..=high.x {
                    let at = IVec3::new(x, y, z);
                    let corner = at.as_vec3() * CELL;
                    if lamp.at.clamp(corner, corner + CELL).distance_squared(lamp.at) <= reach * reach {
                        out.entry(at).or_default().push(i as u32);
                    }
                }
            }
        }
    }
    out
}

/// How far rays start from the surface: far enough for numbers of this size.
fn lift(p: Vec3) -> f32 {
    2e-3 + p.abs().max_element() * 4e-6
}

impl Scene<'_> {
    fn texel(&self, spot: Spot, seed: u32) -> Texel {
        let mut dice = Dice(seed);
        let turn = dice.pair();
        let from = spot.at + spot.normal * lift(spot.at);
        let (x, y) = spot.normal.any_orthonormal_pair();
        let mut out = Texel { valid: true, ..Default::default() };
        let mut inside = 0;
        let rays = self.options.rays.max(1);
        for i in 0..rays {
            // An even spread instead of pure chance needs far fewer rays.
            let n = i as f32 + 0.5;
            let u = ((n * 0.754_877_7 + turn.x).fract(), (n * 0.569_840_3 + turn.y).fract());
            let dir = lobe(Vec2::new(u.0, u.1), x, y, spot.normal);
            let (light, sky, back) = self.follow(from, dir, &mut dice);
            inside += u32::from(back);
            out.light += light;
            out.sky += sky;
            out.from += dir * (light + sky * 0.5).element_sum();
        }
        // Mostly the insides of other things: the texel is buried and takes its light from the neighbours.
        if inside * 4 > rays {
            return Texel::default();
        }
        let share = 1.0 / rays as f32;
        out.light *= share;
        out.sky *= share;
        out.from *= share;
        let near = self.near.get(&cell(spot.at)).into_iter().flatten().map(|&i| &self.lamps[i as usize]);
        for lamp in near.filter(|l| l.light.baked) {
            // Soft edges come from lamps with a size.
            let tries = if matches!(lamp.light.kind, crate::LightKind::Rect { .. }) { 32 } else { 1 };
            for _ in 0..tries {
                if let Some((light, dir)) = lamp.reaches(self.tracer, spot.at, spot.normal, lift(spot.at), dice.pair()) {
                    out.light += light / tries as f32;
                    out.from += dir * light.element_sum() / tries as f32;
                }
            }
        }
        let all = (out.light + out.sky * 0.5).element_sum();
        out.from = if all > 1e-6 { (out.from / all).clamp_length_max(1.0) } else { Vec3::ZERO };
        out
    }

    /// Light, share of the sky, and whether the first thing hit was seen from behind.
    fn follow(&self, mut from: Vec3, mut dir: Vec3, dice: &mut Dice) -> (Vec3, Vec3, bool) {
        let (mut light, mut left) = (Vec3::ZERO, Vec3::ONE);
        for bounce in 0..self.options.bounces.max(1) {
            let Some(hit) = self.tracer.nearest(from, dir, 1e6) else { return (light, left, false) };
            let triangle = &self.tracer.triangles[hit.triangle as usize];
            let m = &self.tracer.matter[triangle.surface as usize];
            if hit.back && bounce == 0 && hit.distance < 1e5 && self.solid(triangle.surface) {
                return (Vec3::ZERO, Vec3::ZERO, true);
            }
            let at = from + dir * hit.distance;
            light += left * m.glow(hit.uv).min(Vec3::splat(50.0));
            left *= m.color(hit.uv) * triangle.tint;
            if left.max_element() < 0.003 {
                break;
            }
            light += left * self.direct(at, hit.normal, dice);
            let (x, y) = hit.normal.any_orthonormal_pair();
            dir = lobe(dice.pair(), x, y, hit.normal);
            from = at + hit.normal * lift(at);
        }
        (light, Vec3::ZERO, false)
    }

    fn solid(&self, surface: u32) -> bool {
        !self.tracer.matter[surface as usize].thin
    }

    /// Sun and lamps on a surface that a ray found.
    fn direct(&self, at: Vec3, normal: Vec3, dice: &mut Dice) -> Vec3 {
        let mut out = Vec3::ZERO;
        if let Some((to, color, layers)) = self.sun {
            let facing = normal.dot(to);
            if facing > 0.0 && !self.tracer.blocked(at + normal * lift(at), to, 1e6, layers) {
                out += color * facing;
            }
        }
        for &i in self.near.get(&cell(at)).into_iter().flatten() {
            let lamp = &self.lamps[i as usize];
            out += lamp.reaches(self.tracer, at, normal, lift(at), dice.pair()).map_or(Vec3::ZERO, |l| l.0);
        }
        out
    }
}

/// A direction around `normal`, more often along it: by the cosine.
fn lobe(u: Vec2, x: Vec3, y: Vec3, normal: Vec3) -> Vec3 {
    let r = u.x.sqrt();
    let (sin, cos) = (u.y * std::f32::consts::TAU).sin_cos();
    (x * (r * cos) + y * (r * sin) + normal * (1.0 - u.x).max(1e-4).sqrt()).normalize()
}

/// Takes the grain out, only between texels that lie side by side on the same face.
fn smooth(texels: &mut [Texel], spots: &[Option<Spot>], size: [u32; 2], density: f32) {
    let [width, height] = size.map(|v| v as i32);
    for step in [1, 2] {
        let old = texels.to_vec();
        for (i, texel) in texels.iter_mut().enumerate() {
            let Some(spot) = spots[i].filter(|_| old[i].valid) else { continue };
            let (x, y) = (i as i32 % width, i as i32 / width);
            let (mut light, mut sky, mut from, mut sum) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 0.0);
            for (dx, dy) in (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx * step, dy * step))) {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= width || ny >= height {
                    continue;
                }
                let n = (ny * width + nx) as usize;
                let Some(near) = spots[n].filter(|_| old[n].valid) else { continue };
                let gap = near.at.distance(spot.at) * density / step as f32;
                if gap > 2.0 || near.normal.dot(spot.normal) < 0.9 {
                    continue;
                }
                let bright = |t: &Texel| (t.light + t.sky).element_sum();
                let (a, b) = (bright(&old[i]), bright(&old[n]));
                // Edges of shadows stay.
                let same = 1.0 - ((a - b).abs() / (a.max(b) * 0.35 + 0.01)).min(1.0);
                let weight = if n == i { 1.0 } else { 0.7 * same };
                light += old[n].light * weight;
                sky += old[n].sky * weight;
                from += old[n].from * weight;
                sum += weight;
            }
            (texel.light, texel.sky, texel.from) = (light / sum, sky / sum, from / sum);
        }
    }
}

/// Gives empty and buried texels the light of their neighbours, so that filtering finds something sensible there.
fn spread(texels: &mut [Texel], size: [u32; 2]) {
    let [width, height] = size.map(|v| v as i32);
    for _ in 0..8 {
        let old = texels.to_vec();
        let mut changed = false;
        for (i, texel) in texels.iter_mut().enumerate().filter(|t| !t.1.valid) {
            let (x, y) = (i as i32 % width, i as i32 / width);
            let (mut sum, mut count) = (Texel::default(), 0.0);
            for (nx, ny) in (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (x + dx, y + dy))) {
                if nx < 0 || ny < 0 || nx >= width || ny >= height {
                    continue;
                }
                let near = &old[(ny * width + nx) as usize];
                if near.valid {
                    (sum.light, sum.sky, sum.from) = (sum.light + near.light, sum.sky + near.sky, sum.from + near.from);
                    count += 1.0;
                }
            }
            if count > 0.0 {
                *texel = Texel { light: sum.light / count, sky: sum.sky / count, from: sum.from / count, valid: true };
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}
