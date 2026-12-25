//! Pre-fractured destructible objects: a mesh breaks into chunks when a hit is strong enough.
//!
//! The fracture is deterministic: the same seed and mesh give the same chunks. A closed mesh is cut along the cells of a
//! 3D Voronoi diagram ([`shape`]) and keeps its surface; for an open one, or when asked, the cells are clipped by the
//! object's local bounding box, and each becomes a convex mesh. Every chunk has its own mass. The original
//! object stays in the scene after it breaks (hidden, without a mesh or a body) so that listeners on its `broken` event
//! stay alive; the chunks are transient objects with dynamic bodies.

use std::collections::BTreeMap;

use glam::{Mat4, Vec3};

use crate::color::Color;
use crate::material::Material;
use crate::mesh::{Aabb, MeshData, ShapeHint, Vertex};
use crate::physics::{Body, BodyKind, Collision};
use crate::scene::{Object, ObjectId, Transform};
use crate::world::World;

mod shape;
pub(crate) use shape::mix;
pub use shape::{is_closed, weld};

/// Fewest chunks a destructible object may have.
pub const MIN_PIECES: u32 = 2;
/// Most chunks a destructible object may have: more is a fracture, not debris (and a per-frame cost).
pub const MAX_PIECES: u32 = 64;
/// Smallest chunk mass in kg: a sliver still moves instead of becoming a static artifact.
const MIN_CHUNK_MASS: f32 = 0.01;
/// Smallest total mass in kg used when an object has no explicit mass.
const MIN_TOTAL_MASS: f32 = 1e-4;
/// Geometric tolerance, relative to the object's largest side.
const RELATIVE_EPS: f32 = 1e-5;
/// A chunk with less volume than this (m^3) is a sliver, not a piece.
const MIN_CHUNK_VOLUME: f32 = 1e-12;
/// Force units to m/s: a chunk hit with `force` flies this fast times the force, before `impulse_scale`.
const DEBRIS_SPEED_PER_FORCE: f32 = 0.01;
/// No chunk leaves faster than this (m/s), however large the force.
const MAX_DEBRIS_SPEED: f32 = 100.0;
/// Most pending `broken` events kept before the oldest are dropped (the script host drains them every frame).
const MAX_PENDING_EVENTS: usize = 256;

/// What the chunks follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum DestructibleShape {
    /// The mesh with everything below the object, when its surface is closed.
    #[default]
    #[reflect(name = "mesh")]
    Mesh,
    /// The box around the object.
    #[reflect(name = "box")]
    Box,
}

/// Options of `obj:destructible`.
#[derive(Clone, Debug, PartialEq, spark_reflect::Reflect)]
pub struct DestructibleOptions {
    /// How many convex chunks the object breaks into (2..=64).
    #[reflect(range = 2..=64)]
    pub pieces: u32,
    /// Impact force that breaks it; a contact breaks it when the impulse is above this.
    #[reflect(range = 0.0..=100000.0)]
    pub strength: f32,
    /// Seed of the fracture pattern: the same seed gives the same chunks.
    pub seed: u64,
    /// Seconds until the chunks are removed (0 = they stay).
    #[reflect(unit = "s", range = 0.0..=3600.0)]
    pub debris_life: f32,
    /// Multiplier of the speed chunks fly away from the hit point.
    #[reflect(range = 0.0..=100.0)]
    pub impulse_scale: f32,
    /// What the chunks follow: the mesh or the box around it.
    pub shape: DestructibleShape,
    /// Colour of what was inside; absent = the material of the surface.
    pub inside_color: Option<Color>,
    /// Texture of what was inside.
    #[reflect(asset = "texture")]
    pub inside_texture: String,
}

impl Default for DestructibleOptions {
    fn default() -> Self {
        Self {
            pieces: 12,
            strength: 100.0,
            seed: 1,
            debris_life: 10.0,
            impulse_scale: 1.0,
            shape: DestructibleShape::Mesh,
            inside_color: None,
            inside_texture: String::new(),
        }
    }
}

/// One piece of a fractured object, in the object's local space.
#[derive(Clone, Debug)]
pub struct Chunk {
    /// Volume centroid (local).
    centroid: Vec3,
    /// Volume in local units cubed.
    volume: f32,
    /// Mesh centered on the centroid (chunk-local space). It holds the corners of the whole chunk, for the collider.
    mesh: MeshData,
    /// The material of the mesh, by its number in the destructible.
    slot: u32,
    /// What the chunk has of other materials.
    rest: Vec<(u32, MeshData)>,
}

impl Chunk {
    /// Volume centroid in the object's local space.
    pub fn centroid(&self) -> Vec3 {
        self.centroid
    }

    /// Volume in local units cubed.
    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// The mesh, centered on [`Chunk::centroid`].
    pub fn mesh(&self) -> &MeshData {
        &self.mesh
    }
}

/// The destructible state of one object.
#[derive(Clone, Debug)]
pub struct Destructible {
    strength: f32,
    debris_life: f32,
    impulse_scale: f32,
    chunks: Vec<Chunk>,
    /// The materials of the object's parts, its own first, then the one of the inside.
    materials: Vec<Material>,
    broken: bool,
}

impl Destructible {
    /// Impact force that breaks the object.
    pub fn strength(&self) -> f32 {
        self.strength
    }

    /// Seconds until the chunks are removed (0 = they stay).
    pub fn debris_life(&self) -> f32 {
        self.debris_life
    }

    /// Multiplier of the speed chunks fly away from the hit point.
    pub fn impulse_scale(&self) -> f32 {
        self.impulse_scale
    }

    /// How many chunks a hit makes.
    pub fn piece_count(&self) -> usize {
        self.chunks.len()
    }

    /// `true` once the object broke (and stayed in the scene, hidden and inert).
    pub fn is_broken(&self) -> bool {
        self.broken
    }
}

/// One `broken` event, delivered to Lua by the script host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BreakEvent {
    /// The object that broke (still in the scene, hidden).
    pub object: ObjectId,
    /// World-space point of the hit.
    pub point: Vec3,
    /// Force of the hit.
    pub force: f32,
}

/// Destructible objects, their debris and pending `broken` events. Lives on [`World`].
#[derive(Clone, Debug, Default)]
pub struct Destruction {
    entries: BTreeMap<ObjectId, Destructible>,
    /// Chunk object -> seconds left before it is removed.
    debris: BTreeMap<ObjectId, f32>,
    events: Vec<BreakEvent>,
}

impl Destruction {
    pub(crate) fn remove_object(&mut self, id: ObjectId) {
        self.entries.remove(&id);
        self.debris.remove(&id);
    }
    /// The destructible state of an object, if it was made destructible.
    pub fn get(&self, id: ObjectId) -> Option<&Destructible> {
        self.entries.get(&id)
    }

    /// Broken events since the last call, leaving the list empty.
    pub fn take_events(&mut self) -> Vec<BreakEvent> {
        std::mem::take(&mut self.events)
    }

    /// How many debris chunks are alive (for tests and inspection).
    pub fn debris_count(&self) -> usize {
        self.debris.len()
    }

    /// Drops every destructible, its debris and its events (world reset).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.debris.clear();
        self.events.clear();
    }

    fn push_event(&mut self, event: BreakEvent) {
        if self.events.len() == MAX_PENDING_EVENTS {
            self.events.remove(0);
        }
        self.events.push(event);
    }
}

/// The meshes of an object and of what hangs on it without a body of its own, in the object's space.
fn sources(world: &World, id: ObjectId) -> Vec<(crate::MeshId, Mat4, Material)> {
    let to_local = world.scene.world_matrix(id).inverse();
    let mut out = Vec::new();
    let mut stack = vec![id];
    while let Some(next) = stack.pop() {
        let Some(o) = world.scene.get(next) else { continue };
        if next != id && (!o.visible || o.body.is_some()) {
            continue;
        }
        if let Some(mesh) = o.mesh {
            let place = if next == id { Mat4::IDENTITY } else { to_local * world.scene.world_matrix(next) };
            out.push((mesh, place, o.material));
        }
        stack.extend(world.scene.children(next).into_iter().rev());
    }
    out
}

/// The chunks that follow the meshes. `None` = they do not close around a volume.
fn mesh_chunks(world: &World, parts: &[(crate::MeshId, Mat4, Material)], options: &DestructibleOptions, plain: bool) -> Option<Vec<Chunk>> {
    let sources: Vec<shape::Source> = parts
        .iter()
        .enumerate()
        .filter_map(|(i, (mesh, place, _))| Some(shape::Source { mesh: world.assets.mesh(*mesh)?, place: *place, slot: i as u32 }))
        .collect();
    let inside = parts.len() as u32;
    let pieces = shape::split(&sources, options.pieces, options.seed)?;
    let chunk = |piece: shape::Piece| {
        let mut meshes = piece.meshes;
        // Without a material of its own the inside looks like the biggest part of the surface.
        if let Some(cap) = meshes.iter().position(|m| m.0 == shape::INSIDE) {
            let (_, cap) = meshes.remove(cap);
            match meshes.first_mut().filter(|_| plain) {
                Some((_, first)) => {
                    let base = first.vertices.len() as u32;
                    first.vertices.extend(cap.vertices);
                    first.indices.extend(cap.indices.iter().map(|i| i + base));
                }
                None => meshes.push((if plain { 0 } else { inside }, cap)),
            }
        }
        let mut meshes = meshes.into_iter();
        let (slot, mut mesh) = meshes.next()?;
        let rest: Vec<(u32, MeshData)> = meshes.collect();
        for (_, other) in &rest {
            mesh.vertices.extend_from_slice(&other.vertices);
        }
        Some(Chunk { centroid: piece.centroid, volume: piece.volume, mesh, slot, rest })
    };
    Some(pieces.into_iter().filter_map(chunk).collect())
}

/// Makes an object destructible. The fracture is built now from its mesh, so the chunks do not change later. `inside` is
/// the material of what the mesh hides; it goes before the one of the options.
pub fn make_destructible(world: &mut World, id: ObjectId, options: DestructibleOptions, inside: Option<Material>) -> Result<(), String> {
    check_options(&options)?;
    if world.destruction.entries.contains_key(&id) {
        return Err("destructible: the object is already destructible".into());
    }
    let object = world.scene.get(id).ok_or("destructible: the object does not exist")?;
    let mut bounds = object.local_bounds;
    let own = object.material;
    let parts = sources(world, id);
    if world.scene.get(id).is_some_and(|o| o.mesh.is_none()) {
        let boxes = parts.iter().filter_map(|(mesh, place, _)| Some(world.assets.mesh(*mesh)?.bounds().transform(place)));
        bounds = boxes.fold(Aabb::EMPTY, |a, b| a.union(&b));
        if bounds.is_empty() {
            return Err("destructible: the object has no mesh".into());
        }
    }
    let inside = match inside {
        None if options.inside_color.is_some() || !options.inside_texture.is_empty() => {
            let mut material = Material::color(options.inside_color.unwrap_or(Color::WHITE));
            if !options.inside_texture.is_empty() {
                material.texture = Some(world.assets.load_texture(&options.inside_texture)?);
            }
            Some(material)
        }
        given => given,
    };
    let size = bounds.size();
    let eps = size.max_element().max(1.0) * RELATIVE_EPS;
    if size.min_element() <= eps {
        return Err("destructible: the mesh has no volume (a flat mesh cannot break into chunks)".into());
    }
    let mut materials: Vec<Material> = parts.iter().map(|p| p.2).collect();
    let followed = match options.shape {
        DestructibleShape::Mesh => mesh_chunks(world, &parts, &options, inside.is_none()),
        DestructibleShape::Box => None,
    };
    let chunks = match followed {
        Some(chunks) => chunks,
        None => {
            materials = vec![parts.first().map_or(own, |p| p.2)];
            fracture(bounds, &options)
        }
    };
    materials.extend(inside);
    if chunks.is_empty() {
        return Err("destructible: the fracture produced no chunks".into());
    }
    world.destruction.entries.insert(
        id,
        Destructible {
            strength: options.strength,
            debris_life: options.debris_life,
            impulse_scale: options.impulse_scale,
            chunks,
            materials,
            broken: false,
        },
    );
    Ok(())
}

/// An object that a scene file made destructible is split at the first hit.
fn authored(world: &mut World, id: ObjectId) -> Result<(), String> {
    if world.destruction.entries.contains_key(&id) {
        return Ok(());
    }
    match world.scene.get(id).and_then(|o| o.destructible.clone()) {
        Some(options) => make_destructible(world, id, options, None),
        None => Ok(()),
    }
}

/// Breaks an object when `force` is above its strength. Returns `true` when it broke now, `false` when it was already
/// broken or the force is too low. `point` is the world-space hit point (`None` = the object's position).
pub fn break_object(world: &mut World, id: ObjectId, point: Option<Vec3>, force: f32) -> Result<bool, String> {
    if !force.is_finite() || force < 0.0 {
        return Err("break: force must be a finite number, 0 or more".into());
    }
    authored(world, id)?;
    let Some(state) = world.destruction.entries.get(&id) else {
        return Err("break: the object is not destructible (call obj:destructible first)".into());
    };
    if state.broken || force <= state.strength {
        return Ok(false);
    }
    let chunks = state.chunks.clone();
    let materials = state.materials.clone();
    let impulse_scale = state.impulse_scale;
    let debris_life = state.debris_life;
    if let Some(state) = world.destruction.entries.get_mut(&id) {
        state.broken = true;
    }

    let Some(object) = world.scene.get(id) else { return Err("break: the object was destroyed".into()) };
    let (scale, rotation, position) = world.scene.world_parts(id);
    let own = object.material;
    let material = |slot: u32| materials.get(slot as usize).copied().unwrap_or(own);
    let name = if object.name.is_empty() { "object".to_string() } else { object.name.clone() };
    let source_body = object.body.clone();
    let hit = point.unwrap_or(position);
    let velocity = source_body.as_ref().map_or(Vec3::ZERO, |b| b.velocity);
    let total_volume: f32 = chunks.iter().map(Chunk::volume).sum();
    let total_volume = total_volume.max(MIN_CHUNK_VOLUME);
    let mass = source_body
        .as_ref()
        .and_then(|b| b.mass)
        .unwrap_or_else(|| volume_of(object.local_bounds.size()) * scale.abs().element_product().abs())
        .max(MIN_TOTAL_MASS);

    // The original stays for its listeners: hidden, without a mesh and without a body.
    if let Some(object) = world.scene.get_mut(id) {
        object.visible = false;
        object.mesh = None;
        object.body = None;
    }

    let speed = (force * impulse_scale * DEBRIS_SPEED_PER_FORCE).min(MAX_DEBRIS_SPEED);
    for (i, chunk) in chunks.into_iter().enumerate() {
        let center = position + rotation * (chunk.centroid * scale);
        let direction = (center - hit).normalize_or(Vec3::Y);
        let mut body = Body::dynamic();
        if let Some(source) = &source_body {
            body.friction = source.friction;
            body.bounciness = source.bounciness;
            body.layer = source.layer.clone();
            body.sensor = source.sensor;
            body.gravity_scale = source.gravity_scale;
            body.linear_damping = source.linear_damping;
            body.angular_damping = source.angular_damping;
        }
        body.mass = Some((mass * chunk.volume / total_volume).max(MIN_CHUNK_MASS));
        body.velocity = velocity + direction * speed;

        let bounds = chunk.mesh.bounds();
        let mesh = world.assets.add_mesh(chunk.mesh);
        let mut object = Object::empty();
        object.name = format!("{name} debris {}", i + 1);
        object.mesh = Some(mesh);
        object.local_bounds = bounds;
        object.material = material(chunk.slot);
        object.transform = Transform { position: center, rotation, scale };
        object.body = Some(body);
        object.transient = true;
        let debris = world.scene.add(object);
        for (slot, mesh) in chunk.rest {
            let bounds = mesh.bounds();
            let mut part = Object::empty();
            part.mesh = Some(world.assets.add_mesh(mesh));
            part.local_bounds = bounds;
            part.material = material(slot);
            part.transient = true;
            let part = world.scene.add(part);
            let _ = world.scene.set_parent(part, Some(debris));
        }
        // 0 means "keep it": the entry stays so the count, reset and destroy paths still see the chunk.
        world.destruction.debris.insert(debris, debris_life);
    }

    world.destruction.push_event(BreakEvent { object: id, point: hit, force });
    Ok(true)
}

/// Ticks debris and breaks objects hit hard enough by a contact. Called by [`crate::physics::step`] after the solver,
/// before scripts read the collision events, so a contact event and its `broken` event belong to the same frame.
pub fn step(world: &mut World, dt: f32) {
    remove_dead(world);
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let collisions = world.physics.events.clone();
    for collision in collisions {
        if !collision.started || collision.sensor || collision.speed <= 0.0 {
            continue;
        }
        contact_break(world, &collision);
    }
    let expired: Vec<ObjectId> = world
        .destruction
        .debris
        .iter_mut()
        .filter_map(|(id, life)| {
            if *life <= 0.0 {
                // `debris_life = 0` keeps the chunk for the rest of the level.
                return None;
            }
            *life -= dt;
            (*life <= 0.0).then_some(*id)
        })
        .collect();
    for id in expired {
        world.destruction.debris.remove(&id);
        free_chunk(world, id);
    }
}

/// The fracture geometry: one clipped Voronoi cell per chunk, deterministic from `options.seed`.
fn fracture(bounds: Aabb, options: &DestructibleOptions) -> Vec<Chunk> {
    let size = bounds.size();
    let eps = size.max_element().max(1.0) * RELATIVE_EPS;
    let mut rng = options.seed ^ SPLITMIX_GOLDEN;
    let mut sites = Vec::with_capacity(options.pieces as usize);
    let wanted = options.pieces as usize;
    // Rejection sampling keeps sites apart, so no cell is an empty sliver.
    while sites.len() < wanted {
        let p = Vec3::new(rand01(&mut rng), rand01(&mut rng), rand01(&mut rng));
        let p = bounds.min + p * size;
        if sites.iter().all(|s: &Vec3| s.distance_squared(p) > (eps * 4.0).powi(2)) {
            sites.push(p);
        } else if sites.len() + 8 < wanted {
            // A tiny box: stop rejecting and take what we have (still a partition, just less even).
            sites.push(p);
        }
    }
    let box_planes = [
        Plane::new(Vec3::X, bounds.max.x),
        Plane::new(Vec3::NEG_X, -bounds.min.x),
        Plane::new(Vec3::Y, bounds.max.y),
        Plane::new(Vec3::NEG_Y, -bounds.min.y),
        Plane::new(Vec3::Z, bounds.max.z),
        Plane::new(Vec3::NEG_Z, -bounds.min.z),
    ];
    let mut chunks = Vec::with_capacity(sites.len());
    for (i, &site) in sites.iter().enumerate() {
        let mut planes = box_planes.to_vec();
        for (j, &other) in sites.iter().enumerate() {
            if i == j {
                continue;
            }
            let delta = other - site;
            let length = delta.length();
            if length <= eps {
                continue;
            }
            let normal = delta / length;
            planes.push(Plane::new(normal, normal.dot((site + other) * 0.5)));
        }
        if let Some(chunk) = cell_chunk(&planes, bounds, eps) {
            chunks.push(chunk);
        }
    }
    chunks
}

/// A half-space `normal · x <= offset`.
#[derive(Clone, Copy, Debug)]
struct Plane {
    normal: Vec3,
    offset: f32,
}

impl Plane {
    fn new(normal: Vec3, offset: f32) -> Self {
        Self { normal, offset }
    }

    fn signed_distance(self, point: Vec3) -> f32 {
        self.normal.dot(point) - self.offset
    }
}

/// Clips one Voronoi cell, builds its convex mesh and measures it.
fn cell_chunk(planes: &[Plane], bounds: Aabb, eps: f32) -> Option<Chunk> {
    let points = cell_vertices(planes, eps);
    if points.len() < 4 {
        return None;
    }
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut sum6 = 0.0f32;
    let mut weighted = Vec3::ZERO;
    let extent = bounds.size().max(Vec3::splat(eps));
    for plane in planes {
        let mut face: Vec<Vec3> = points.iter().copied().filter(|p| plane.signed_distance(*p).abs() <= eps * 4.0).collect();
        if face.len() < 3 {
            continue;
        }
        let center = face.iter().copied().sum::<Vec3>() / face.len() as f32;
        let (u, v) = plane_basis(plane.normal);
        face.sort_by(|a, b| {
            let aa = angle(*a - center, u, v);
            let bb = angle(*b - center, u, v);
            aa.total_cmp(&bb)
        });
        let base = vertices.len() as u32;
        let uv = |p: Vec3| {
            let d = p - center;
            [d.dot(u) / extent.dot(u.abs()).max(eps) + 0.5, d.dot(v) / extent.dot(v.abs()).max(eps) + 0.5]
        };
        vertices.push(Vertex::new(center, plane.normal, uv(center)));
        for &p in &face {
            vertices.push(Vertex::new(p, plane.normal, uv(p)));
        }
        let count = face.len() as u32;
        for k in 0..count {
            let a = face[k as usize];
            let b = face[((k + 1) % count) as usize];
            indices.extend([base, base + 1 + k, base + 1 + (k + 1) % count]);
            let vol6 = a.dot(b.cross(center));
            sum6 += vol6;
            weighted += (a + b + center) * vol6;
        }
    }
    if indices.is_empty() || sum6.abs() <= MIN_CHUNK_VOLUME {
        return None;
    }
    let volume = sum6.abs() / 6.0;
    if volume <= MIN_CHUNK_VOLUME {
        return None;
    }
    let centroid = weighted / (4.0 * sum6);
    for vertex in &mut vertices {
        vertex.position = (Vec3::from_array(vertex.position) - centroid).to_array();
    }
    let mesh = MeshData { vertices, indices, shape: ShapeHint::Custom };
    Some(Chunk { centroid, volume, mesh, slot: 0, rest: Vec::new() })
}

/// The vertices of the convex region where all half-spaces meet. The first six planes are the bounding box: the cell
/// starts as that box (as polygons) and every other plane clips it, so the cost is planes x vertices rather than the
/// planes^4 of intersecting every triple of planes (a 64-piece fracture used to stall a frame).
fn cell_vertices(planes: &[Plane], eps: f32) -> Vec<Vec3> {
    let Some(mut faces) = box_faces(&planes[..planes.len().min(6)]) else { return Vec::new() };
    for plane in planes.iter().skip(6) {
        faces = clip_polyhedron(faces, *plane, eps);
        if faces.is_empty() {
            return Vec::new();
        }
    }
    let mut points: Vec<Vec3> = Vec::new();
    for p in faces.iter().flatten() {
        if !points.iter().any(|q| q.distance_squared(*p) <= (eps * 4.0).powi(2)) {
            points.push(*p);
        }
    }
    points
}

/// The six faces of the box given as its six planes (+X, -X, +Y, -Y, +Z, -Z, as `fracture` builds them).
fn box_faces(planes: &[Plane]) -> Option<Vec<Vec<Vec3>>> {
    if planes.len() < 6 {
        return None;
    }
    let max = Vec3::new(planes[0].offset, planes[2].offset, planes[4].offset);
    let min = Vec3::new(-planes[1].offset, -planes[3].offset, -planes[5].offset);
    let c = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
    Some(vec![
        vec![c(max.x, min.y, min.z), c(max.x, max.y, min.z), c(max.x, max.y, max.z), c(max.x, min.y, max.z)],
        vec![c(min.x, min.y, min.z), c(min.x, min.y, max.z), c(min.x, max.y, max.z), c(min.x, max.y, min.z)],
        vec![c(min.x, max.y, min.z), c(min.x, max.y, max.z), c(max.x, max.y, max.z), c(max.x, max.y, min.z)],
        vec![c(min.x, min.y, min.z), c(max.x, min.y, min.z), c(max.x, min.y, max.z), c(min.x, min.y, max.z)],
        vec![c(min.x, min.y, max.z), c(max.x, min.y, max.z), c(max.x, max.y, max.z), c(min.x, max.y, max.z)],
        vec![c(min.x, min.y, min.z), c(min.x, max.y, min.z), c(max.x, max.y, min.z), c(max.x, min.y, min.z)],
    ])
}

/// Keeps the part of a convex polyhedron (its faces as polygons) on the inside of `plane`, closing the cut with a cap.
fn clip_polyhedron(faces: Vec<Vec<Vec3>>, plane: Plane, eps: f32) -> Vec<Vec<Vec3>> {
    let mut out = Vec::with_capacity(faces.len() + 1);
    let mut cut: Vec<Vec3> = Vec::new();
    for face in faces {
        let mut kept = Vec::with_capacity(face.len() + 2);
        for k in 0..face.len() {
            let a = face[k];
            let b = face[(k + 1) % face.len()];
            let da = plane.signed_distance(a);
            let db = plane.signed_distance(b);
            if da <= eps {
                kept.push(a);
            }
            if (da < -eps && db > eps) || (da > eps && db < -eps) {
                let p = a + (b - a) * (da / (da - db));
                kept.push(p);
                cut.push(p);
            } else if da.abs() <= eps {
                cut.push(a);
            }
        }
        if kept.len() >= 3 {
            out.push(kept);
        }
    }
    if cut.len() >= 3 {
        let center = cut.iter().copied().sum::<Vec3>() / cut.len() as f32;
        let (u, v) = plane_basis(plane.normal);
        cut.sort_by(|a, b| angle(*a - center, u, v).total_cmp(&angle(*b - center, u, v)));
        cut.dedup_by(|a, b| a.distance_squared(*b) <= (eps * 4.0).powi(2));
        if cut.len() >= 3 {
            out.push(cut);
        }
    }
    out
}

/// Orthonormal axes of a plane with `u × v = normal`.
fn plane_basis(normal: Vec3) -> (Vec3, Vec3) {
    let helper = if normal.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let u = normal.cross(helper).normalize_or(Vec3::X);
    (u, normal.cross(u))
}

fn angle(direction: Vec3, u: Vec3, v: Vec3) -> f32 {
    direction.dot(v).atan2(direction.dot(u))
}

fn volume_of(size: Vec3) -> f32 {
    size.x.abs() * size.y.abs() * size.z.abs()
}

/// Mass of a body for a contact impulse: `None` for a static/kinematic body (infinite mass).
fn dynamic_mass(world: &World, id: ObjectId) -> Option<f32> {
    let object = world.scene.get(id)?;
    let body = object.body.as_ref()?;
    if body.kind != BodyKind::Dynamic {
        return None;
    }
    let (scale, _, _) = world.scene.world_parts(id);
    Some(body.mass.unwrap_or_else(|| volume_of(object.local_bounds.size()) * scale.abs().element_product().abs()).max(MIN_TOTAL_MASS))
}

/// A contact impulse above an object's strength breaks it. Sensors, endings and zero-speed contacts are skipped.
fn contact_break(world: &mut World, collision: &Collision) {
    for (me, other) in [(collision.a, collision.b), (collision.b, collision.a)] {
        let strength = match world.destruction.entries.get(&me) {
            Some(state) if state.broken => continue,
            Some(state) => state.strength,
            None => match world.scene.get(me).and_then(|o| o.destructible.as_ref()) {
                Some(options) => options.strength,
                None => continue,
            },
        };
        // Static and kinematic bodies have infinite mass: the other body's momentum is the whole impulse, and two
        // static objects cannot move into each other at all.
        let impulse = match (dynamic_mass(world, me), dynamic_mass(world, other)) {
            (Some(mine), Some(theirs)) if mine + theirs > 0.0 => mine * theirs / (mine + theirs),
            (Some(mine), _) => mine,
            (None, Some(theirs)) => theirs,
            (None, None) => continue,
        } * collision.speed;
        if impulse <= strength {
            continue;
        }
        let mut point = world.scene.world_position(me);
        if world.scene.contains(other) {
            point = (point + world.scene.world_position(other)) * 0.5;
        }
        let _ = break_object(world, me, Some(point), impulse);
    }
}

/// Destroys a debris chunk and frees its mesh: every chunk owns a mesh made for it, so a level that breaks walls all
/// game long would otherwise keep every chunk's geometry for good.
fn free_chunk(world: &mut World, id: ObjectId) {
    let parts = std::iter::once(id).chain(world.scene.children(id));
    let meshes: Vec<_> = parts.filter_map(|id| world.scene.get(id).and_then(|o| o.mesh)).collect();
    world.destroy_object(id);
    for mesh in meshes {
        world.assets.free_mesh(mesh);
    }
}

/// Drops entries whose object was destroyed (the scene was reset or a game destroyed it).
fn remove_dead(world: &mut World) {
    let dead: Vec<ObjectId> = world.destruction.entries.keys().copied().filter(|id| !world.scene.contains(*id)).collect();
    for id in dead {
        world.destruction.entries.remove(&id);
    }
    let gone: Vec<ObjectId> = world.destruction.debris.keys().copied().filter(|id| !world.scene.contains(*id)).collect();
    for id in gone {
        world.destruction.debris.remove(&id);
    }
}

fn check_options(options: &DestructibleOptions) -> Result<(), String> {
    if !(MIN_PIECES..=MAX_PIECES).contains(&options.pieces) {
        return Err(format!("destructible: pieces must be {MIN_PIECES}..{MAX_PIECES}, got {}", options.pieces));
    }
    if !options.strength.is_finite() || options.strength <= 0.0 {
        return Err("destructible: strength must be a finite number greater than 0".into());
    }
    if !options.debris_life.is_finite() || options.debris_life < 0.0 {
        return Err("destructible: debris_life must be a finite number, 0 or more".into());
    }
    if !options.impulse_scale.is_finite() || options.impulse_scale < 0.0 {
        return Err("destructible: impulse_scale must be a finite number, 0 or more".into());
    }
    Ok(())
}

/// SplitMix64 constant: starts a seed far from zero.
const SPLITMIX_GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// Deterministic 64-bit random step (SplitMix64).
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(SPLITMIX_GOLDEN);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A number in `[0, 1)` from 24 bits (every value an f32 can represent in that range).
fn rand01(state: &mut u64) -> f32 {
    ((splitmix(state) >> 40) as f32) / ((1u32 << 24) as f32)
}
