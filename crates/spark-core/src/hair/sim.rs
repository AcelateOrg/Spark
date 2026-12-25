//! Moves the guide strands: chains of points that hang on the skin, keep their length, want back into the form they
//! were grown in, and slide along the body. Every strand is on its own, so they are spread over the threads.

use std::sync::Arc;

use glam::{Mat3, Mat4, Quat, Vec3, Vec4};

use super::grow::{Grown, GuideSeed, NO_TRIANGLE};
use super::{Hair, HairComponent, MAX_COLLIDERS, Origin, Skin, surface};
use crate::animation::{NodeMatrices, cpu_vertex, eyes, skin_matrices};
use crate::garment::{segment, spheres};
use crate::mesh::{Aabb, MeshData, Vertex};
use crate::model::Primitive;
use crate::scene::ObjectId;
use crate::tasks;
use crate::world::World;

/// Steps are at most this long, so the strands move alike at any frame rate.
const STEP: f32 = 1.0 / 240.0;
const MAX_STEPS: u32 = 12;
/// New strands fall this long before anybody sees them.
const SETTLE: f32 = 1.5;
/// How firmly the stiffest hair is pulled into its form, as an acceleration for every metre it is away.
const FIRM: f32 = 2500.0;
/// Hair may stretch by this much in a violent moment, never more.
const STRETCH: f32 = 1.05;
/// The wind of the scene says how far plants bend for every metre of height: the same lean, as a share of the weight.
const WEIGHT: f32 = 9.81;
const MAX_SPEED: f32 = 40.0;

#[derive(Clone, Debug)]
pub(super) struct Guide {
    seed: GuideSeed,
    points: Vec<Vec3>,
    speed: Vec<Vec3>,
    turns: Vec<Quat>,
    /// Where the skin was in the last frame, and how it was turned against rest space.
    root: (Vec3, Quat),
}

impl Guide {
    pub(super) fn shift(&mut self, by: Vec3) {
        self.points.iter_mut().for_each(|p| *p += by);
        self.root.0 += by;
    }

    /// As grown, at the place the skin has now.
    fn start(&mut self, root: (Vec3, Quat), scale: f32) {
        self.root = root;
        self.points = self.seed.points.iter().map(|&p| root.0 + root.1 * p * scale).collect();
        self.speed = vec![Vec3::ZERO; self.points.len()];
        self.turns = vec![root.1; self.points.len()];
    }
}

/// Sets the strands up. They are in no pose yet: the next [`advance`] gives them one.
pub(super) fn start(world: &World, spec: HairComponent, origin: Origin, grown: Grown, version: u64) -> Hair {
    let empty =
        |seed: GuideSeed| Guide { seed, points: Vec::new(), speed: Vec::new(), turns: Vec::new(), root: (Vec3::ZERO, Quat::IDENTITY) };
    let mut groom = grown.groom;
    groom.version = version;
    Hair {
        spec,
        target: origin.target,
        failed: groom.roots.is_empty(),
        groom: Arc::new(groom),
        grown_scale: size_of(world, &origin),
        origin,
        scale: 1.0,
        guides: grown.guides.into_iter().map(empty).collect(),
        capsules: grown.capsules,
        core: grown.core,
        shapes: Vec::new(),
        pose: Vec::new(),
        revision: 0,
        colliders: Vec::new(),
        push: Vec3::ZERO,
        lag: (Vec3::ZERO, Vec3::ZERO),
        frame: Mat4::IDENTITY,
        time: 0.0,
        bounds: Aabb::EMPTY,
        settled: false,
    }
}

fn size_of(world: &World, origin: &Origin) -> f32 {
    let object = if let Skin::Part { root, .. } = origin.skin { root } else { origin.target };
    let m = world.scene.world_matrix(object);
    (m.x_axis.truncate().length() + m.y_axis.truncate().length() + m.z_axis.truncate().length()) / 3.0
}

/// See [`super::lines`]. The same as `shaders/hair/pose.wgsl`, without wind and colliders.
pub(super) fn lines(world: &World, hair: &Hair, most: usize) -> Vec<(Vec<Vec3>, [f32; 3])> {
    let Some(surface) = surface_of(world, hair) else { return Vec::new() };
    let (groom, points) = (&hair.groom, hair.groom.points as usize);
    let place = hair.frame;
    let (_, turn, _) = place.to_scale_rotation_translation();
    let to = Mat3::from_mat4(place).inverse().transpose();
    let point = |strand: usize, k: usize| Vec3::from_slice(&groom.shape[strand * points + k][..3]);
    let guide = |g: u32, k: usize| hair.guides[g as usize].points[k];
    let one = |(i, r): (usize, &super::StrandRoot)| {
        let loose = r.triangle[0] == NO_TRIANGLE;
        let (root, axes) = if loose {
            (place.w_axis.truncate() + turn * (point(i, 0) * hair.scale), turn)
        } else {
            let v = r.triangle.map(|v| surface.vertex(v));
            super::surface(v.map(|v| place.transform_point3(v.0)), v.map(|v| (to * v.1).normalize_or_zero()), r.bary)
        };
        let mut line = vec![root];
        let soft = (1.0 - hair.spec.stiffness.clamp(0.0, 1.0)).powi(2) * 1.6;
        for k in 1..points {
            let f = k as f32 / (points - 1) as f32;
            let last = line[k - 1];
            if hair.guides.is_empty() {
                let before = if k == 1 && loose { Vec3::ZERO } else { point(i, k - 1) };
                let piece = axes * (point(i, k) - before) * hair.scale;
                let out = if loose { Vec3::ZERO } else { axes * Vec3::Y };
                let mut way = piece.normalize_or(axes * Vec3::Y) + hair.push * (soft * (0.35 + 0.65 * f));
                way += out * (0.06 - way.dot(out)).max(0.0);
                line.push(last + way.normalize_or(axes * Vec3::Y) * piece.length());
                continue;
            }
            let at = k as f32 * r.reach;
            let (from, near) = ((at as usize).min(points - 2), (at.round() as usize).min(points - 1));
            let own = point(i, k) * hair.scale;
            let carried = (0..3).map(|g| {
                let (id, weight) = (r.guides[g], r.weights[g]);
                let moved = guide(id, from).lerp(guide(id, from + 1), at - from as f32) - guide(id, 0);
                (moved + hair.guides[id as usize].turns[near] * own) * weight
            });
            line.push(root + carried.sum::<Vec3>());
        }
        (line, [0, 8, 16].map(|shift| (r.tint >> shift & 255) as f32 / 255.0))
    };
    let lines = groom.roots.iter().take(most).enumerate().map(one);
    lines.filter(|(line, _)| line.iter().all(|p| p.is_finite())).collect()
}

/// The vertices of the skin as they are drawn in this frame.
enum Surface<'a> {
    Bones { base: &'a MeshData, prim: &'a Primitive, weights: &'a [f32], joints: Option<Vec<Mat4>> },
    Mesh(&'a [Vertex]),
    None,
}

impl Surface<'_> {
    /// Place and normal in the space of the target.
    fn vertex(&self, i: u32) -> (Vec3, Vec3) {
        let i = i as usize;
        let v = match self {
            Surface::Bones { base, prim, weights, joints } => {
                let mut v = base.vertices[i];
                cpu_vertex(i, &mut v, prim, weights, joints.as_deref());
                v
            }
            Surface::Mesh(vertices) => vertices[i],
            Surface::None => return (Vec3::ZERO, Vec3::Y),
        };
        (Vec3::from_array(v.position), Vec3::from_array(v.normal))
    }
}

/// What the threads need to know for one object in one frame.
struct Frame<'a> {
    surface: Surface<'a>,
    /// Space of the target, and its turn alone.
    place: Mat4,
    turn: Quat,
    scale: f32,
    before: Vec<(Vec3, Vec3, f32)>,
    shapes: Vec<(Vec3, Vec3, f32)>,
    spheres: Vec<(Vec3, f32)>,
    gravity: Vec3,
    wind: Vec3,
    /// Place of the origin of the world, so that gusts do not jump with it.
    origin: Vec3,
    time: f32,
    dt: f32,
    settle: bool,
}

impl Frame<'_> {
    fn root(&self, seed: &GuideSeed) -> (Vec3, Quat) {
        if seed.triangle[0] == NO_TRIANGLE {
            // Kept at the size it was grown in.
            return (self.place.w_axis.truncate() + self.turn * (seed.root * self.scale), self.turn);
        }
        let v = seed.triangle.map(|i| {
            let (at, normal) = self.surface.vertex(i);
            (self.place.transform_point3(at), normal)
        });
        // Normals go through the inverse transpose: a stretched ball stays a ball to its hair.
        let to = Mat3::from_mat4(self.place).inverse().transpose();
        let (at, axes) = surface(v.map(|v| v.0), v.map(|v| (to * v.1).normalize_or_zero()), seed.bary);
        (at, axes * seed.frame.inverse())
    }

    /// A gust runs over the scene, the same one that bends the plants.
    fn blow(&self, at: Vec3, time: f32, own: f32) -> Vec3 {
        if self.wind == Vec3::ZERO {
            return Vec3::ZERO;
        }
        let at = at - self.origin;
        let slow = at.x * 0.21 + at.z * 0.17;
        let fast = at.x * 1.7 + at.y * 2.3 + at.z * 1.3;
        let gust = 0.6 + 0.4 * (time * 1.3 - slow).sin() + 0.25 * (time * 3.7 - fast).sin() + 0.15 * (time * 9.1 + own * 6.0).sin();
        let side = Vec3::new(-self.wind.z, 0.35 * self.wind.length(), self.wind.x) * (time * 5.3 + own * 20.0 - fast).sin() * 0.22;
        self.wind * gust + side
    }
}

impl Guide {
    fn advance(&mut self, spec: &HairComponent, frame: &Frame) {
        let root = frame.root(&self.seed);
        if !root.0.is_finite() || !root.1.is_finite() {
            return;
        }
        if self.points.is_empty() || frame.settle {
            self.start(root, frame.scale);
        }
        let (dt, longest) = if frame.settle { (SETTLE, STEP * 2.0) } else { (frame.dt, STEP) };
        if dt <= 0.0 {
            return;
        }
        // Set down somewhere else: the strands go along as they hang.
        let moved = root.0.distance(self.root.0);
        if moved > 1.0 && moved > 60.0 * dt {
            let turn = root.1 * self.root.1.inverse();
            for p in &mut self.points {
                *p = root.0 + turn * (*p - self.root.0);
            }
            self.speed.iter_mut().for_each(|v| *v = turn * *v);
            self.turns.iter_mut().for_each(|q| *q = turn * *q);
            self.root = root;
        }
        let steps = (dt / longest).ceil().max(1.0) as u32;
        let steps = if frame.settle { steps } else { steps.min(MAX_STEPS) };
        let h = dt / steps as f32;
        let last = (self.points.len() - 1) as f32;
        let firm = spec.stiffness.clamp(0.0, 1.0).powi(4) * FIRM;
        let loss = if frame.settle { 0.995 } else { spec.damping.clamp(0.0, 0.9999) };
        let keep = (1.0 - loss).powf(h);
        let own = self.seed.root.dot(Vec3::new(127.1, 311.7, 74.7)).sin().abs();
        let gravity = frame.gravity * spec.gravity_scale;
        let lengths: Vec<f32> = self.seed.points.windows(2).map(|p| p[0].distance(p[1]) * frame.scale).collect();
        let mut old = self.points.clone();
        let mut links = Vec::with_capacity(lengths.len());
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let time = frame.time + if frame.settle { 0.0 } else { t * dt };
            let base = self.root.0.lerp(root.0, t);
            let turn = self.root.1.slerp(root.1, t);
            let push = gravity + frame.blow(base, time, own) * WEIGHT;
            old.copy_from_slice(&self.points);
            // The pull is towards a place that hangs on the skin and not on the point before: a spring like that only ever
            // gives back what it took, so the strands come to rest.
            for (k, ((p, v), rest)) in self.points.iter_mut().zip(&self.speed).zip(&self.seed.points).enumerate().skip(1) {
                let f = 1.0 - k as f32 / last;
                let bend = 1.0 - (-firm * (1.0 + 8.0 * f * f) * h * h).exp();
                *p = (*p + (*v + push * h) * keep * h).lerp(base + turn * (*rest * frame.scale), bend);
                *p = outside(&self.seed.near, *p, t, spec, frame);
            }
            self.points[0] = base;
            tighten(&mut self.points, &lengths, &mut links);
            for ((p, v), old) in self.points.iter_mut().zip(&mut self.speed).zip(&old).skip(1) {
                *p = outside(&self.seed.near, *p, t, spec, frame);
                *v = ((*p - *old) / h).clamp_length_max(MAX_SPEED);
            }
            // What is still too long is cut without a word to the speed: it would shake the strand.
            let mut parent = base;
            for (p, length) in self.points.iter_mut().skip(1).zip(&lengths) {
                *p = parent + (*p - parent).clamp_length_max(length * STRETCH);
                parent = *p;
            }
        }
        let mut turn = root.1;
        self.turns[0] = turn;
        for ((ends, rest), to) in self.points.windows(2).zip(self.seed.points.windows(2)).zip(self.turns.iter_mut().skip(1)) {
            let was = (turn * (rest[1] - rest[0])).normalize_or(Vec3::Y);
            turn = (Quat::from_rotation_arc(was, (ends[1] - ends[0]).normalize_or(was)) * turn).normalize();
            *to = turn;
        }
        self.root = root;
        if !self.points.iter().chain(&self.speed).all(|p| p.is_finite()) {
            self.start(root, frame.scale);
        } else if frame.settle {
            self.speed.fill(Vec3::ZERO);
        }
    }
}

/// One piece of a strand while its lengths are put right.
#[derive(Clone, Copy)]
struct Link {
    way: Vec3,
    /// How much of what the piece before it does comes through to it.
    share: f32,
    weight: f32,
    gap: f32,
}

/// Gives all pieces of a strand their length back at once: every point is pulled by the two pieces it holds, which for a
/// chain is a system of three diagonals and takes one walk down and one up. No point is favoured, so the strand keeps its
/// swing and gains none.
fn tighten(points: &mut [Vec3], lengths: &[f32], links: &mut Vec<Link>) {
    links.clear();
    let mut last = Link { way: Vec3::ZERO, share: 0.0, weight: 1.0, gap: 0.0 };
    for (ends, length) in points.windows(2).zip(lengths) {
        let piece = ends[1] - ends[0];
        let way = piece.normalize_or(Vec3::Y);
        let both = -last.way.dot(way);
        let share = both / last.weight;
        // The root does not give way.
        let loose = if links.is_empty() { 1.001 } else { 2.001 };
        let weight = loose - both * share;
        let gap = (piece.length() - length - both * last.gap) / weight;
        last = Link { way, share, weight, gap };
        links.push(last);
    }
    let (mut pull, mut share) = (Vec3::ZERO, 0.0);
    let mut much = 0.0;
    for (p, link) in points.iter_mut().skip(1).zip(links.iter()).rev() {
        much = link.gap - share * much;
        *p += pull - link.way * much;
        (pull, share) = (link.way * much, link.share);
    }
}

/// Out of the body and of the balls of the script.
fn outside(near: &[f32], mut p: Vec3, t: f32, spec: &HairComponent, frame: &Frame) -> Vec3 {
    for (i, (&(a, b, r), &(a0, b0, _))) in frame.shapes.iter().zip(&frame.before).enumerate() {
        let from = segment(p, a0.lerp(a, t), b0.lerp(b, t));
        let radius = near.get(i).map_or(r, |n| skin_radius(r, n * frame.scale)) + spec.thickness;
        let distance = from.length();
        if distance < radius {
            p += from.normalize_or(Vec3::Y) * (radius - distance);
        }
    }
    for &(center, radius) in &frame.spheres {
        let from = p - center;
        let distance = from.length();
        if distance < radius + spec.thickness {
            p += from.normalize_or(Vec3::Y) * (radius + spec.thickness - distance);
        }
    }
    p
}

/// How far the skin is from the middle of a capsule, for a strand whose root is `near` away from it. A body is no
/// capsule: hair on a flat back or a wide jaw has to stay out of that, and a root inside keeps the depth it has. The arm
/// that hangs beside a body does not carry its hair.
fn skin_radius(radius: f32, near: f32) -> f32 {
    let wide = near / radius.max(1e-6);
    if wide <= 1.45 { near } else { radius * (1.45 - (wide - 1.45) * 0.8).max(1.0) }
}

fn surface_of<'a>(world: &'a World, hair: &Hair) -> Option<Surface<'a>> {
    let mesh = || world.scene.get(hair.target)?.mesh.and_then(|m| world.assets.mesh(m)).map(|m| Surface::Mesh(&m.vertices));
    match hair.origin.skin {
        Skin::None => Some(Surface::None),
        Skin::Mesh => mesh(),
        // A garment moves the vertices itself.
        Skin::Part { .. } if world.animator.worn.contains(&hair.target) => mesh(),
        Skin::Part { root, index } => {
            let inst = world.animator.instances.get(&root)?;
            let model = world.assets.model(inst.model)?;
            let part = inst.parts.get(index)?;
            let prim = &model.meshes[part.mesh_index][part.prim];
            let mut nodes = NodeMatrices::new(&world.scene, model, &inst.nodes);
            Some(Surface::Bones {
                base: world.assets.mesh(prim.mesh)?,
                prim,
                weights: inst.morph_evaluated.get(&part.node).map(Vec::as_slice).unwrap_or_default(),
                joints: skin_matrices(&world.scene, model, part, &mut nodes),
            })
        }
    }
}

fn shapes_of(world: &World, hair: &Hair, place: &Mat4, scale: f32) -> Vec<(Vec3, Vec3, f32)> {
    if !hair.spec.collide {
        return Vec::new();
    }
    if let Some((a, b, r)) = hair.core {
        // Grown at the size of then: back into the axes of the mesh.
        let (_, turn, at) = place.to_scale_rotation_translation();
        return vec![(at + turn * a * scale, at + turn * b * scale, r * scale)];
    }
    let Skin::Part { root, .. } = hair.origin.skin else { return Vec::new() };
    let Some(inst) = world.animator.instances.get(&root) else { return Vec::new() };
    let Some(model) = world.assets.model(inst.model) else { return Vec::new() };
    let mut nodes = NodeMatrices::new(&world.scene, model, &inst.nodes);
    let one = |c: &crate::garment::BodyCapsule| {
        let m = nodes.get(c.node);
        (m.transform_point3(c.a), m.transform_point3(c.b), c.radius * m.x_axis.truncate().length())
    };
    hair.capsules.iter().map(one).collect()
}

/// Moves the strands of `only` (or of all objects near a camera) over one drawn frame.
pub(super) fn advance(world: &mut World, dt: f32, only: Option<&[ObjectId]>) {
    let mut map = std::mem::take(&mut world.hairs.map);
    let eyes = eyes(world);
    for (id, hair) in &mut map {
        if hair.failed || only.is_some_and(|o| !o.contains(id)) || world.serve.is_some() {
            hair.settled |= hair.failed;
            continue;
        }
        let place = world.scene.world_matrix(hair.target);
        let center = place.w_axis.truncate();
        let seen = eyes.is_empty() || eyes.iter().any(|(c, _)| c.position.distance(center) <= hair.spec.distance * 1.1 + hair.groom.length);
        if hair.settled && !(seen && world.scene.is_visible(hair.target)) {
            continue;
        }
        let colliders = spheres(&world.scene, world.hairs.colliders(*id));
        step(world, hair, colliders, place, dt);
    }
    world.hairs.map = map;
}

fn step(world: &World, hair: &mut Hair, spheres: Vec<(Vec3, f32)>, place: Mat4, dt: f32) {
    let Some(surface) = surface_of(world, hair) else { return };
    let scale = size_of(world, &hair.origin) / hair.grown_scale.max(1e-9);
    let (_, turn, _) = place.to_scale_rotation_translation();
    if !place.is_finite() || !turn.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let shapes = shapes_of(world, hair, &place, scale);
    let settle = !hair.settled;
    let wind = world.render.wind * hair.spec.wind;
    let frame = Frame {
        surface,
        place,
        turn,
        scale,
        before: if settle || hair.shapes.len() != shapes.len() { shapes.clone() } else { std::mem::take(&mut hair.shapes) },
        shapes,
        spheres,
        gravity: world.physics.gravity,
        wind: Vec3::new(wind.x, 0.0, wind.y),
        origin: world.origin.at(),
        time: hair.time,
        dt,
        settle,
    };
    let spec = &hair.spec;
    tasks::for_each_chunk(&mut hair.guides, 16, |_, chunk| chunk.iter_mut().for_each(|g| g.advance(spec, &frame)));
    hair.time += dt;
    hair.scale = scale;
    publish(hair, frame);
}

/// Writes the pose for the renderer, in the space of the target: it draws the object between two steps of the physics,
/// and the hair has to be there with it.
fn publish(hair: &mut Hair, frame: Frame) {
    let back = frame.place.inverse();
    let unturn = frame.turn.inverse();
    let mut pose = Vec::with_capacity(hair.guides.len() * hair.groom.points as usize * 2);
    let mut bounds = Aabb::EMPTY;
    for guide in &hair.guides {
        for (&p, &q) in guide.points.iter().zip(&guide.turns) {
            let at = back.transform_point3(p);
            bounds = bounds.union(&Aabb { min: at, max: at });
            pose.push(at.extend(0.0));
            pose.push(Vec4::from((unturn * q).normalize()));
        }
    }
    let mut colliders: Vec<[Vec4; 2]> = Vec::new();
    // The nearest ones matter: hair on a head does not touch the feet.
    let middle = if hair.guides.is_empty() { frame.place.w_axis.truncate() } else { frame.place.transform_point3(bounds.center()) };
    // The last number says that it belongs to the body: its skin is where the roots are.
    let balls = frame.spheres.iter().map(|&(c, r)| (c, c, r, 0.0));
    let mut all: Vec<(Vec3, Vec3, f32, f32)> = frame.shapes.iter().map(|&(a, b, r)| (a, b, r, 1.0)).chain(balls).collect();
    all.sort_by(|x, y| {
        let far = |s: &(Vec3, Vec3, f32, f32)| segment(middle, s.0, s.1).length() - s.2;
        far(x).total_cmp(&far(y))
    });
    for (a, b, r, body) in all.into_iter().take(MAX_COLLIDERS) {
        colliders.push([back.transform_point3(a).extend(r), back.transform_point3(b).extend(body)]);
    }
    let lag = hair.lag;
    push(hair, &frame);
    let near = |a: Vec4, b: Vec4| (a - b).abs().max_element() < 2e-5;
    let same = pose.len() == hair.pose.len()
        && pose.iter().zip(&hair.pose).all(|(a, b)| near(*a, *b))
        && colliders.len() == hair.colliders.len()
        && colliders.iter().zip(&hair.colliders).all(|(a, b)| near(a[0], b[0]) && near(a[1], b[1]));
    let windy = hair.guides.is_empty() && frame.wind != Vec3::ZERO && frame.dt > 0.0;
    if !same || windy || lag.1.distance(hair.lag.1) > 1e-4 || !hair.settled {
        hair.revision += 1;
        hair.pose = pose;
        hair.colliders = colliders;
        hair.bounds = bounds;
    }
    hair.shapes = frame.shapes;
    hair.frame = frame.place;
    hair.settled = true;
}

/// What bends a coat of fur: its weight, the wind (the gusts are made on the graphics card) and the body moving away
/// under it.
fn push(hair: &mut Hair, frame: &Frame) {
    let moved = frame.place.w_axis.truncate() - hair.frame.w_axis.truncate();
    if frame.dt > 0.0 && hair.settled && moved.length() < 1.0f32.max(60.0 * frame.dt) {
        // A spring that hangs behind by a tenth of the speed.
        let speed = moved / frame.dt;
        let steps = (frame.dt / STEP).ceil().max(1.0);
        let h = frame.dt / steps;
        let (mut v, mut x) = hair.lag;
        for _ in 0..steps as u32 {
            v += ((speed * -0.35 - x) * 180.0 - v * 14.0) * h;
            x += v * h;
        }
        hair.lag = (v, x.clamp_length_max(3.0));
    } else if frame.dt > 0.0 {
        hair.lag = (Vec3::ZERO, Vec3::ZERO);
    }
    hair.push = frame.gravity / WEIGHT * hair.spec.gravity_scale + hair.lag.1;
}
