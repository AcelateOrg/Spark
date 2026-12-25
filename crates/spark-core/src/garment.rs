//! Clothes with weight (`cloth.wear`): parts of a skinned character that follow its animation and hang, swing and
//! flutter around it. The mesh is the artist's own: a cape, a skirt, the tails of a coat.
//!
//! Every point of the part has a place the skeleton gives it and a distance it may leave that place by: nothing at the
//! belt, much at the hem. Between the two it is a cloth: edges keep their length, gravity and wind pull, capsules fitted
//! to the bones push it out of the body. It runs once per drawn frame, after the pose, so it never trembles against the
//! animation; it is a picture and does not push anything back.
//!
//! A garment far from the camera goes back to plain skinning (on the graphics card) and wakes up when it is near again.

use std::collections::{BTreeMap, HashMap};

use glam::{Mat3, Mat4, Quat, Vec3};
use spark_anim::animation::{Instance, SkinnedPart};

use crate::animation::{NodeMatrices, cpu_vertices, eyes, publish_cpu_pose, skin_matrices};
use crate::cloth::{ClothCollider, wind_at};
use crate::mesh::Vertex;
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// Steps are at most this long, so a hem stays calm at any frame rate.
const STEP: f32 = 1.0 / 240.0;
const MAX_STEPS: u32 = 12;
/// Points closer than this to their animated place are held by the skeleton.
const HELD: f32 = 1e-3;
/// A bone with fewer points of the body than this gets no capsule.
const MIN_BODY: usize = 8;

#[derive(Clone, Debug)]
pub struct GarmentOptions {
    /// How far a completely loose point may go from its animated place, metres.
    pub loose: f32,
    /// How far it may go against its normal (into the body). `None` = as far as `loose`.
    pub inward: Option<f32>,
    /// 0 = silk, 1 = leather.
    pub stiffness: f32,
    /// Share of the speed lost per second, 0..1.
    pub damping: f32,
    pub wind: Vec3,
    pub gust: f32,
    pub gravity_scale: f32,
    /// How much of the walk and turn of the character the cloth feels, 0..1.
    pub inertia: f32,
    /// The cloth keeps this far from the body, metres.
    pub thickness: f32,
    pub friction: f32,
    /// Fit capsules to the bones of the character.
    pub body: bool,
    pub colliders: Vec<ClothCollider>,
    /// Beyond this distance from the camera the part is skinned as usual.
    pub distance: f32,
}

impl Default for GarmentOptions {
    fn default() -> Self {
        Self {
            loose: 0.4,
            inward: None,
            stiffness: 0.3,
            damping: 0.6,
            wind: Vec3::ZERO,
            gust: 0.0,
            gravity_scale: 1.0,
            inertia: 1.0,
            thickness: 0.01,
            friction: 0.3,
            body: true,
            colliders: Vec::new(),
            distance: 40.0,
        }
    }
}

/// A capsule on a bone, in the bone's space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyCapsule {
    /// Node of the model.
    pub node: usize,
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
}

/// One drawn mesh of the garment.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    part: SkinnedPart,
    /// Point of the cloth behind each vertex: seams of the texture split vertices, not the cloth.
    points: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    a: u32,
    b: u32,
    rest: f32,
    bend: bool,
}

#[derive(Clone, Copy, Debug)]
struct Tie {
    point: u32,
    to: u32,
    length: f32,
}

/// The way from a garment to the points of a script: what it can decide how loose each of them is by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// Place in the box of the garment as the character stands now, 0..1 on every axis; y = 1 is the top.
    pub at: Vec3,
    pub color: [f32; 4],
}

/// A garment before it is put on: its points are known, how loose they are is not.
pub struct Fitting {
    root: ObjectId,
    node: ObjectId,
    pieces: Vec<Piece>,
    /// Points as modelled.
    bind: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    places: Vec<Place>,
}

impl Fitting {
    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// How loose each point is when nobody says: the red of the vertex colours if the mesh has any, else from the top of
    /// the part (held) to its hem (loose).
    pub fn looseness(&self) -> Vec<f32> {
        let painted = self.places.iter().any(|p| p.color[0] < 0.999);
        self.places.iter().map(|p| if painted { p.color[0] } else { ((0.9 - p.at.y) / 0.9).clamp(0.0, 1.0) }).collect()
    }
}

#[derive(Clone, Debug)]
pub struct Garment {
    root: ObjectId,
    pub options: GarmentOptions,
    pieces: Vec<Piece>,
    triangles: Vec<[u32; 3]>,
    /// 0..1 per point.
    mask: Vec<f32>,
    edges: Vec<Edge>,
    ties: Vec<Tie>,
    capsules: Vec<BodyCapsule>,
    /// How near each point came to each capsule as modelled: a belt may lie inside the capsule of the hips.
    near: Vec<Vec<f32>>,
    /// Points as modelled, and how much bigger the character is drawn than modelled.
    scale: f32,
    points: Vec<Vec3>,
    velocities: Vec<Vec3>,
    /// The places the skeleton gave in the last frame.
    targets: Vec<Vec3>,
    shapes: Vec<(Vec3, Vec3, f32)>,
    frame: Mat4,
    time: f32,
    awake: bool,
}

/// The garments of a world, by the object of the part.
#[derive(Debug, Default)]
pub struct Garments {
    map: BTreeMap<ObjectId, Garment>,
}

impl Garments {
    pub fn get(&self, id: ObjectId) -> Option<&Garment> {
        self.map.get(&id)
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut Garment> {
        self.map.get_mut(&id)
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
    }

    pub(crate) fn shift(&mut self, by: Vec3) {
        for g in self.map.values_mut() {
            g.points.iter_mut().chain(&mut g.targets).for_each(|p| *p += by);
            g.shapes.iter_mut().for_each(|s| {
                s.0 += by;
                s.1 += by;
            });
            g.frame.w_axis += by.extend(0.0);
            for c in &mut g.options.colliders {
                if let ClothCollider::Sphere { center, .. } = c {
                    *center += by;
                }
            }
        }
    }
}

/// Finds the points of the part `id`: a mesh of a character, or the character itself for all of its meshes.
pub fn fit(world: &World, id: ObjectId) -> Result<Fitting, String> {
    let mine = |i: &Instance, root: ObjectId| -> Vec<SkinnedPart> {
        i.parts.iter().filter(|p| root == id || p.object == id || p.node_object == id).filter(|p| p.skin.is_some()).cloned().collect()
    };
    let (root, parts) = world
        .animator
        .instances
        .iter()
        .map(|(&root, i)| (root, mine(i, root)))
        .find(|(_, parts)| !parts.is_empty())
        .ok_or("the object is not a skinned mesh of a model: pass a part of a character, such as actor:find(\"Cape\")")?;
    let inst = &world.animator.instances[&root];
    let model = world.assets.model(inst.model).ok_or("model was unloaded")?;
    let to_root = world.scene.world_matrix(root).inverse();
    let mut matrices = NodeMatrices::new(&world.scene, model, &inst.nodes);
    let mut known: HashMap<[i32; 3], u32> = HashMap::new();
    let mut out =
        Fitting { root, node: parts[0].node_object, pieces: Vec::new(), bind: Vec::new(), triangles: Vec::new(), places: Vec::new() };
    let mut seen = std::collections::HashSet::new();
    for part in parts {
        let prim = &model.meshes[part.mesh_index][part.prim];
        let base = world.assets.mesh(prim.mesh).ok_or("the mesh of the part was unloaded")?;
        let weights = inst.morph_evaluated.get(&part.node).map(Vec::as_slice).unwrap_or_default();
        let joints = skin_matrices(&world.scene, model, &part, &mut matrices);
        let posed = cpu_vertices(base, prim, weights, joints.as_deref());
        let to_root = to_root * world.scene.world_matrix(part.node_object);
        let mut points = Vec::with_capacity(base.vertices.len());
        for (v, now) in base.vertices.iter().zip(&posed) {
            let key = v.position.map(|x| (x * 20_000.0).round() as i32);
            let point = *known.entry(key).or_insert_with(|| {
                out.bind.push(Vec3::from_array(v.position));
                out.places.push(Place { at: to_root.transform_point3(Vec3::from_array(now.position)), color: v.color });
                out.bind.len() as u32 - 1
            });
            points.push(point);
        }
        for t in base.indices.as_chunks::<3>().0 {
            let t = t.map(|i| points[i as usize]);
            let mut key = t;
            key.sort_unstable();
            // The lining of a cape made of two sheets is the same cloth.
            if key[0] != key[1] && key[1] != key[2] && seen.insert(key) {
                out.triangles.push(t);
            }
        }
        out.pieces.push(Piece { part, points });
    }
    if out.triangles.is_empty() {
        return Err("the part has no triangles".into());
    }
    let low = out.places.iter().fold(Vec3::INFINITY, |a, p| a.min(p.at));
    let high = out.places.iter().fold(Vec3::NEG_INFINITY, |a, p| a.max(p.at));
    let size = (high - low).max(Vec3::splat(1e-6));
    out.places.iter_mut().for_each(|p| p.at = (p.at - low) / size);
    Ok(out)
}

/// Puts a garment on: `mask` says how loose each point of the fitting is, 0..1. Returns the object it is known by.
pub fn wear(world: &mut World, fitting: Fitting, mask: Vec<f32>, options: GarmentOptions) -> Result<ObjectId, String> {
    if mask.len() != fitting.bind.len() {
        return Err("one number for every point is needed".into());
    }
    let mask: Vec<f32> = mask.into_iter().map(|m| if m.is_finite() { m.clamp(0.0, 1.0) } else { 0.0 }).collect();
    if mask.iter().all(|&m| m <= HELD) {
        return Err("no point of the part is loose".into());
    }
    let Fitting { root, node, pieces, bind, triangles, .. } = fitting;
    let edges = edges(&bind, &triangles, &mask);
    let ties = ties(&bind, &edges, &mask);
    let capsules = if options.body { body(world, root, &pieces, &mask) } else { Vec::new() };
    let near = {
        let inst = &world.animator.instances[&root];
        let model = world.assets.model(inst.model).ok_or("model was unloaded")?;
        let shapes: Vec<_> = capsules.iter().map(|c| (bind_place(model, c.node), c)).collect();
        let to = |p: Vec3| shapes.iter().map(|(m, c)| segment(p, m.transform_point3(c.a), m.transform_point3(c.b)).length()).collect();
        bind.iter().map(|&p| to(p)).collect()
    };
    let count = bind.len();
    world.garments.map.insert(
        node,
        Garment {
            root,
            options,
            pieces,
            triangles,
            mask,
            edges,
            ties,
            capsules,
            near,
            scale: 0.0,
            points: vec![Vec3::ZERO; count],
            velocities: vec![Vec3::ZERO; count],
            targets: Vec::new(),
            shapes: Vec::new(),
            frame: Mat4::IDENTITY,
            time: 0.0,
            awake: false,
        },
    );
    Ok(node)
}

/// Takes a garment off: the part is skinned as before.
pub fn take_off(world: &mut World, id: ObjectId) -> bool {
    let Some(mut garment) = world.garments.map.remove(&id) else { return false };
    garment.sleep(world);
    true
}

impl Garment {
    pub fn is_awake(&self) -> bool {
        self.awake
    }

    /// Where the points are, in the world.
    pub fn points(&self) -> &[Vec3] {
        &self.points
    }

    pub fn capsules(&self) -> &[BodyCapsule] {
        &self.capsules
    }

    /// Back to the animated pose in the next frame.
    pub fn reset(&mut self) {
        self.targets.clear();
    }

    /// Gives the part back to the animation.
    fn sleep(&mut self, world: &mut World) {
        self.awake = false;
        self.targets.clear();
        for piece in &self.pieces {
            world.animator.worn.remove(&piece.part.object);
        }
        if let Some(inst) = world.animator.instances.get_mut(&self.root) {
            inst.skinned_once = false;
        }
    }
}

/// The transform of a node as modelled, from its rest pose.
fn bind_place(model: &crate::model::ModelData, node: usize) -> Mat4 {
    for skin in &model.skins {
        if let Some(i) = skin.joints.iter().position(|&j| j == node) {
            return skin.inverse_bind.get(i).copied().unwrap_or(Mat4::IDENTITY).inverse();
        }
    }
    Mat4::IDENTITY
}

/// From the nearest point of the segment to `p`.
pub(crate) fn segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
    p - (a + ab * t)
}

fn edges(bind: &[Vec3], triangles: &[[u32; 3]], mask: &[f32]) -> Vec<Edge> {
    // Edge -> the points opposite to it.
    let mut sides: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
    for t in triangles {
        for i in 0..3 {
            let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            sides.entry((a.min(b), a.max(b))).or_default().push(c);
        }
    }
    let free = |i: u32| mask[i as usize] > HELD;
    let mut out = Vec::new();
    let mut add = |a: u32, b: u32, bend: bool| {
        let rest = bind[a as usize].distance(bind[b as usize]);
        if (free(a) || free(b)) && rest > 1e-6 {
            out.push(Edge { a, b, rest, bend });
        }
    };
    for (&(a, b), across) in &sides {
        add(a, b, false);
        if let [c, d] = across[..] {
            add(c, d, true);
        }
    }
    out
}

/// The way along the cloth from every loose point to the nearest held one: however heavy the cape, it does not get
/// longer than that.
fn ties(bind: &[Vec3], edges: &[Edge], mask: &[f32]) -> Vec<Tie> {
    let mut next: Vec<Vec<(u32, f32)>> = vec![Vec::new(); bind.len()];
    for e in edges {
        next[e.a as usize].push((e.b, e.rest));
        next[e.b as usize].push((e.a, e.rest));
    }
    let mut best: Vec<(f32, u32)> = vec![(f32::INFINITY, u32::MAX); bind.len()];
    // Millionths of a metre order exactly, floats do not.
    let mut queue = std::collections::BinaryHeap::new();
    let order = |d: f32| std::cmp::Reverse((f64::from(d) * 1e6) as u64);
    for (i, _) in mask.iter().enumerate().filter(|(_, m)| **m <= HELD) {
        best[i] = (0.0, i as u32);
        queue.push((order(0.0), i as u32));
    }
    while let Some((at, i)) = queue.pop() {
        let (d, from) = best[i as usize];
        if order(d) != at {
            continue;
        }
        for &(j, length) in &next[i as usize] {
            if d + length < best[j as usize].0 {
                best[j as usize] = (d + length, from);
                queue.push((order(d + length), j));
            }
        }
    }
    let loose = best.iter().enumerate().filter(|(i, (d, _))| mask[*i] > HELD && d.is_finite());
    loose.map(|(i, &(length, to))| Tie { point: i as u32, to, length }).collect()
}

/// Capsules around the bones, from the points of the character that hang on them (as modelled).
pub(crate) fn body(world: &World, root: ObjectId, pieces: &[Piece], mask: &[f32]) -> Vec<BodyCapsule> {
    let inst = &world.animator.instances[&root];
    let Some(model) = world.assets.model(inst.model) else { return Vec::new() };
    let mut on: BTreeMap<usize, Vec<Vec3>> = BTreeMap::new();
    for part in &inst.parts {
        let prim = &model.meshes[part.mesh_index][part.prim];
        let (Some(skin), Some(weights), Some(base)) = (part.skin, &prim.skin, world.assets.mesh(prim.mesh)) else { continue };
        let piece = pieces.iter().find(|p| p.part.object == part.object);
        for (i, v) in base.vertices.iter().enumerate() {
            // The held places of the garment are a body too: the legs of a figure made of one mesh.
            if piece.is_some_and(|p| mask[p.points[i] as usize] > HELD) {
                continue;
            }
            let (js, ws) = (weights.joints[i], weights.weights[i]);
            if let Some(k) = (0..4).find(|&k| ws[k] >= 0.5)
                && let Some(&node) = model.skins[skin].joints.get(js[k] as usize)
            {
                on.entry(node).or_default().push(Vec3::from_array(v.position));
            }
        }
    }
    let mut out = Vec::new();
    for (&node, points) in on.iter().filter(|(_, p)| p.len() >= MIN_BODY) {
        let place = bind_place(model, node);
        let start = place.w_axis.truncate();
        let middle = points.iter().sum::<Vec3>() / points.len() as f32;
        // Along the bone: to its children, else through the middle of what hangs on it.
        let children: Vec<Vec3> =
            model.nodes[node].children.iter().filter(|c| on.contains_key(c)).map(|&c| bind_place(model, c).w_axis.truncate()).collect();
        let end = if children.is_empty() { start + (middle - start) * 2.0 } else { children.iter().sum::<Vec3>() / children.len() as f32 };
        let axis = (end - start).normalize_or(Vec3::Y);
        let (low, high) = points.iter().map(|p| (*p - start).dot(axis)).fold((f32::MAX, f32::MIN), |(l, h), d| (l.min(d), h.max(d)));
        // How wide it is across, both ways: a chest is wider than it is deep and takes two capsules side by side.
        let across = axis.any_orthonormal_vector();
        let other = axis.cross(across);
        let (mut xx, mut xy, mut yy) = (0.0f32, 0.0f32, 0.0f32);
        for p in points {
            let d = *p - middle;
            let (x, y) = (d.dot(across), d.dot(other));
            xx += x * x;
            xy += x * y;
            yy += y * y;
        }
        let n = points.len() as f32;
        let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
        let wide = across * angle.cos() + other * angle.sin();
        let mean = (xx + yy) / (2.0 * n);
        let spread = ((xx - yy) * (xx - yy) * 0.25 + xy * xy).sqrt() / n;
        // The mean square of the points of a ring is half the square of its radius.
        let half = (2.0 * (mean + spread)).sqrt();
        let deep = (2.0 * (mean - spread).max(0.0)).sqrt().max(half * 0.3);
        if half < 1e-5 {
            continue;
        }
        let center = middle - axis * (middle - start).dot(axis);
        let (radius, sides): (f32, &[f32]) = if half > deep * 1.3 { (deep, &[-1.0, 1.0]) } else { ((half * deep).sqrt(), &[0.0]) };
        let inset = radius.min((high - low) * 0.5);
        let back = place.inverse();
        for side in sides {
            let shift = center + wide * (half - deep) * *side;
            let (a, b) = (shift + axis * (low + inset), shift + axis * (high - inset));
            // Lengths in the bone's space may be in centimetres.
            let radius = radius * back.x_axis.truncate().length();
            out.push(BodyCapsule { node, a: back.transform_point3(a), b: back.transform_point3(b), radius });
        }
    }
    out
}

/// What the animation says in this frame.
struct Pose {
    vertices: Vec<Vec<Vertex>>,
    matrices: Vec<Mat4>,
    targets: Vec<Vec3>,
    shapes: Vec<(Vec3, Vec3, f32)>,
}

/// What the threads need of the world.
struct Stage<'a> {
    scene: &'a Scene,
    assets: &'a crate::assets::Assets,
    animator: &'a spark_anim::animation::Animator,
}

fn pose(world: &Stage<'_>, g: &Garment) -> Option<Pose> {
    let inst = world.animator.instances.get(&g.root)?;
    let model = world.assets.model(inst.model)?;
    let mut nodes = NodeMatrices::new(world.scene, model, &inst.nodes);
    let mut out = Pose { vertices: Vec::new(), matrices: Vec::new(), targets: vec![Vec3::ZERO; g.points.len()], shapes: Vec::new() };
    for piece in &g.pieces {
        let part = &piece.part;
        let prim = &model.meshes[part.mesh_index][part.prim];
        let base = world.assets.mesh(prim.mesh)?;
        let weights = inst.morph_evaluated.get(&part.node).map(Vec::as_slice).unwrap_or_default();
        let joints = skin_matrices(world.scene, model, part, &mut nodes);
        let vertices = cpu_vertices(base, prim, weights, joints.as_deref());
        let matrix = world.scene.world_matrix(part.node_object);
        for (v, &p) in vertices.iter().zip(&piece.points) {
            out.targets[p as usize] = matrix.transform_point3(Vec3::from_array(v.position));
        }
        out.vertices.push(vertices);
        out.matrices.push(matrix);
    }
    for c in &g.capsules {
        let m = nodes.get(c.node);
        out.shapes.push((m.transform_point3(c.a), m.transform_point3(c.b), c.radius * m.x_axis.truncate().length()));
    }
    out.targets.iter().all(|p| p.is_finite()).then_some(out)
}

fn normals(points: &[Vec3], triangles: &[[u32; 3]]) -> Vec<Vec3> {
    let mut out = vec![Vec3::ZERO; points.len()];
    for t in triangles {
        let [a, b, c] = t.map(|i| points[i as usize]);
        let n = (b - a).cross(c - a);
        t.iter().for_each(|&i| out[i as usize] += n);
    }
    out.iter_mut().for_each(|n| *n = n.normalize_or_zero());
    out
}

impl Garment {
    /// Lengths as drawn against lengths as modelled, from the middle one of all edges.
    fn measure(&self, targets: &[Vec3]) -> f32 {
        let ratio = |e: &Edge| targets[e.a as usize].distance(targets[e.b as usize]) / e.rest;
        let mut all: Vec<f32> = self.edges.iter().filter(|e| !e.bend).map(ratio).filter(|r| r.is_finite()).collect();
        if all.is_empty() {
            return 1.0;
        }
        let middle = all.len() / 2;
        (*all.select_nth_unstable_by(middle, f32::total_cmp).1).max(1e-6)
    }

    fn start(&mut self, pose: &Pose, frame: Mat4) {
        self.scale = self.measure(&pose.targets);
        self.points.clone_from(&pose.targets);
        self.velocities.fill(Vec3::ZERO);
        self.targets.clone_from(&pose.targets);
        self.shapes.clone_from(&pose.shapes);
        self.frame = frame;
    }

    /// Moves the cloth over one drawn frame.
    fn step(&mut self, pose: &Pose, frame: Mat4, spheres: &[(Vec3, f32)], gravity: Vec3, dt: f32) {
        if self.targets.len() != pose.targets.len() {
            self.start(pose, frame);
            return;
        }
        let moved = frame.w_axis.truncate() - self.frame.w_axis.truncate();
        // Set down somewhere else: the cloth goes along as it hangs.
        let jump = moved.length() > 1.0 && moved.length() > 60.0 * dt;
        let keep = if jump { 1.0 } else { 1.0 - self.options.inertia.clamp(0.0, 1.0) };
        if keep > 0.0 {
            let whole = frame * self.frame.inverse();
            if whole.is_finite() {
                for p in &mut self.points {
                    *p = p.lerp(whole.transform_point3(*p), keep);
                }
                if jump {
                    let turn = Mat3::from_mat4(whole);
                    self.velocities.iter_mut().for_each(|v| *v = turn * *v);
                    self.targets.clone_from(&pose.targets);
                    self.shapes.clone_from(&pose.shapes);
                }
            }
        }
        let steps = ((dt / STEP).ceil() as u32).clamp(1, MAX_STEPS);
        let h = (dt / steps as f32).min(1.0 / 60.0);
        let normal = normals(&self.points, &self.triangles);
        let posed = normals(&pose.targets, &self.triangles);
        let o = &self.options;
        let (gravity, loose, inward) = (gravity * o.gravity_scale, o.loose.max(0.0), o.inward.map_or(f32::MAX, |i| i.max(0.0)));
        let retain = (1.0 - o.damping.clamp(0.0, 0.999)).powf(h);
        let bend = 1.0 - (1.0 - o.stiffness.clamp(0.0, 1.0)).powf(0.25);
        let free: Vec<usize> = (0..self.points.len()).filter(|&i| self.mask[i] * loose > HELD).collect();
        // Only the capsules the cloth can reach at all.
        let (low, high) = pose.targets.iter().fold((Vec3::MAX, Vec3::MIN), |(l, h), p| (l.min(*p), h.max(*p)));
        let reach = |i: &usize| {
            let (a, b, r) = pose.shapes[*i];
            let pad = Vec3::splat(r + loose + o.thickness);
            a.max(b).cmpge(low - pad).all() && a.min(b).cmple(high + pad).all()
        };
        let shapes: Vec<usize> = (0..pose.shapes.len()).filter(reach).collect();
        let mut before = self.points.clone();
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            self.time += h;
            let target = |i: usize| self.targets[i].lerp(pose.targets[i], t);
            for (i, p) in self.points.iter_mut().enumerate() {
                if self.mask[i] * loose <= HELD {
                    *p = target(i);
                }
            }
            for &i in &free {
                before[i] = self.points[i];
                // Wind pushes a sheet across it and slides along it.
                let blow = wind_at(0x6a12, self.time, i, o.wind, o.gust);
                let push = normal[i] * blow.dot(normal[i]) + blow * 0.15;
                let v = (self.velocities[i] + (gravity + push) * h) * retain;
                self.points[i] += v * h;
            }
            for e in &self.edges {
                let (a, b) = (e.a as usize, e.b as usize);
                let w = |i: usize| if self.mask[i] * loose > HELD { 1.0 } else { 0.0 };
                let (wa, wb) = (w(a), w(b));
                let d = self.points[b] - self.points[a];
                let length = d.length();
                if length < 1e-7 || wa + wb == 0.0 {
                    continue;
                }
                let pull = d * ((length - e.rest * self.scale) / length / (wa + wb) * if e.bend { bend } else { 1.0 });
                self.points[a] += pull * wa;
                self.points[b] -= pull * wb;
            }
            for tie in &self.ties {
                let way = self.points[tie.point as usize] - self.points[tie.to as usize];
                let (length, most) = (way.length(), tie.length * self.scale * 1.01);
                if length > most {
                    self.points[tie.point as usize] -= way * (1.0 - most / length);
                }
            }
            for &i in &free {
                let mut p = self.points[i];
                let mut out_of = |from: Vec3, radius: f32| {
                    let distance = from.length();
                    if distance < radius {
                        let n = if distance > 1e-6 { from / distance } else { Vec3::Y };
                        p += n * (radius - distance);
                        let slide = p - before[i];
                        p -= (slide - n * slide.dot(n)) * o.friction.clamp(0.0, 1.0);
                    }
                    p
                };
                let mut at = self.points[i];
                for &s in &shapes {
                    let (a, b, r) = pose.shapes[s];
                    let (a0, b0, _) = self.shapes[s];
                    let radius = (r + o.thickness).min(self.near[i][s] * self.scale);
                    at = out_of(segment(at, a0.lerp(a, t), b0.lerp(b, t)), radius);
                }
                for &(center, radius) in spheres {
                    at = out_of(at - center, radius + o.thickness);
                }
                let home = target(i);
                let most = self.mask[i] * loose;
                let mut away = at - home;
                let sunk = -away.dot(posed[i]);
                if sunk > inward {
                    away += posed[i] * (sunk - inward);
                }
                let place = home + away.clamp_length_max(most);
                self.velocities[i] = ((place - before[i]) / h).clamp_length_max(50.0);
                self.points[i] = place;
            }
        }
        if !self.points.iter().chain(&self.velocities).all(|p| p.is_finite()) {
            self.start(pose, frame);
            return;
        }
        self.targets.clone_from(&pose.targets);
        self.shapes.clone_from(&pose.shapes);
        self.frame = frame;
    }

    /// The drawn vertices: the posed ones, moved and turned as the cloth did.
    fn drawn(&self, pose: &mut Pose) {
        let (still, now) = (normals(&pose.targets, &self.triangles), normals(&self.points, &self.triangles));
        for ((piece, vertices), matrix) in self.pieces.iter().zip(&mut pose.vertices).zip(&pose.matrices) {
            let back = matrix.inverse();
            for (v, &p) in vertices.iter_mut().zip(&piece.points) {
                let p = p as usize;
                if still[p] == now[p] && self.points[p] == pose.targets[p] {
                    continue;
                }
                v.position = back.transform_point3(self.points[p]).to_array();
                if still[p] == Vec3::ZERO || now[p] == Vec3::ZERO {
                    continue;
                }
                let turn = Quat::from_rotation_arc(
                    back.transform_vector3(still[p]).normalize_or(Vec3::Y),
                    back.transform_vector3(now[p]).normalize_or(Vec3::Y),
                );
                v.normal = (turn * Vec3::from_array(v.normal)).to_array();
                let [x, y, z, w] = v.tangent;
                v.tangent = (turn * Vec3::new(x, y, z)).extend(w).to_array();
            }
        }
    }
}

/// The part still belongs to the same character, and nobody gave it another mesh.
fn fits(world: &World, g: &Garment) -> bool {
    world.animator.instances.get(&g.root).is_some_and(|inst| {
        g.pieces.iter().all(|piece| {
            let p = &piece.part;
            world.scene.get(p.object).is_some_and(|o| o.mesh == Some(p.mesh))
                && inst.parts.iter().any(|q| q.object == p.object && q.mesh == p.mesh)
        })
    })
}

pub(crate) fn spheres(scene: &Scene, colliders: &[ClothCollider]) -> Vec<(Vec3, f32)> {
    let one = |c: &ClothCollider| match *c {
        ClothCollider::Sphere { center, radius } => Some((center, radius)),
        ClothCollider::Object { object, radius } => scene.contains(object).then(|| (scene.world_position(object), radius)),
    };
    colliders.iter().filter_map(one).collect()
}

/// Moves all garments to the pose of this frame. Runs after the animation.
pub(crate) fn update(world: &mut World, dt: f32) {
    if world.garments.map.is_empty() {
        return;
    }
    let mut all: Vec<(ObjectId, Garment, Option<Pose>)> =
        std::mem::take(&mut world.garments.map).into_iter().map(|(id, g)| (id, g, None)).collect();
    all.retain(|(_, g, _)| {
        let fits = fits(world, g);
        if !fits {
            g.pieces.iter().for_each(|p| _ = world.animator.worn.remove(&p.part.object));
        }
        fits
    });
    let eyes = eyes(world);
    for (_, g, _) in &mut all {
        let place = world.scene.world_position(g.root);
        let shown = g.pieces.iter().any(|p| world.scene.is_visible(p.part.object));
        let near = eyes.is_empty() || eyes.iter().any(|(c, _)| c.position.distance(place) <= g.options.distance);
        let awake = shown && near && world.serve.is_none();
        if g.awake && !awake {
            g.sleep(world);
        } else if awake && !g.awake {
            g.awake = true;
            g.targets.clear();
        }
        if g.awake {
            for piece in &g.pieces {
                world.animator.worn.insert(piece.part.object);
                world.animator.gpu_jobs.remove(&piece.part.object);
            }
        }
    }
    let gravity = world.physics.gravity;
    let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
    {
        let world = Stage { scene: &world.scene, assets: &world.assets, animator: &world.animator };
        crate::tasks::for_each_chunk(&mut all, 1, |_, chunk| {
            for (_, g, slot) in chunk.iter_mut().filter(|(_, g, _)| g.awake) {
                let Some(mut pose) = pose(&world, g) else { continue };
                let frame = world.scene.world_matrix(g.root);
                if dt > 0.0 || g.targets.is_empty() {
                    g.step(&pose, frame, &spheres(world.scene, &g.options.colliders), gravity, dt);
                }
                g.drawn(&mut pose);
                *slot = Some(pose);
            }
        });
    }
    for (id, g, pose) in all {
        for (piece, vertices) in g.pieces.iter().zip(pose.into_iter().flat_map(|p| p.vertices)) {
            publish_cpu_pose(world, piece.part.object, piece.part.mesh, vertices);
        }
        world.garments.map.insert(id, g);
    }
}
