//! Simple, deterministic cloth (`Object::cloth`): flags, capes, curtains and banners.
//!
//! A cloth owns a `columns x rows` grid of particles in world space, integrated with Verlet substeps driven by the fixed
//! step. Distance constraints keep the grid together (structural, shear and bend), gravity and wind move it, and pins
//! follow the object's transform so a flag on a pole moves with the pole. Every fixed step the grid is written back into
//! the object's mesh (positions, normals and 0..1 UVs), which the renderer re-uploads when its version changes.
//!
//! No wall clock and no random source: the gust noise is an integer hash of `(seed, particle, time)`, the constraint
//! order is fixed, so the same inputs produce the same cloth. A particle that goes non-finite resets the cloth to its
//! rest pose instead of poisoning every later frame.
//!
//! A cloth is authored like a vehicle: a scene file writes `[node.cloth]`, the inspector and the commands edit it through
//! the registry, and `cloth.of(obj)` returns the one an object already has. Its reflected form is [`ClothMeta`]: the
//! grid, the pins and the forces. Colliders, the mesh and the simulated particles are runtime state and never reach a
//! file; an authored cloth gets its mesh on its first step and settles from its rest pose at the object.

use std::collections::BTreeMap;

use glam::{Mat4, Vec3};
use spark_reflect::{Reflect, ReflectError, TypeInfo, Value};

use crate::assets::MeshId;
use crate::mesh::{MeshData, Vertex};
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// A two-metre flag reads as a flag at gameplay distance.
pub const DEFAULT_WIDTH: f32 = 2.0;
/// Slightly taller than a person's torso, a useful cape / curtain height.
pub const DEFAULT_HEIGHT: f32 = 1.2;
/// Twenty columns show a wave without making the mesh heavy.
pub const DEFAULT_COLUMNS: u32 = 20;
/// Twelve rows are enough to see folds and still keep the constraint count modest.
pub const DEFAULT_ROWS: u32 = 12;
/// Below two particles a side there is no quad to draw.
pub const MIN_GRID: u32 = 2;
/// A 128 x 128 grid is 16k particles, the most a script may ask for: about 50 ms a step, so a 60 fps game keeps one
/// cloth at 48 x 48 or less (cost is linear in particles; see docs/api/cloth.md).
pub const MAX_GRID: u32 = 128;
/// Near-rigid edges without the jitter of an over-stiff solver.
pub const DEFAULT_STIFFNESS: f32 = 0.9;
/// Each fixed step keeps 98% of the velocity; a released cloth settles within a few seconds.
pub const DEFAULT_DAMPING: f32 = 0.02;
/// Wind is off unless the game asks for it (a curtain in a still room).
pub const DEFAULT_GUST: f32 = 0.0;
/// One scene gravity by default, as for every other dynamic body.
pub const DEFAULT_GRAVITY_SCALE: f32 = 1.0;
/// An object collider without mesh bounds behaves like a half-metre body.
pub const DEFAULT_COLLIDER_RADIUS: f32 = 0.5;
/// Four substeps per fixed step: enough for stable hanging and wind without a visible cost.
pub const SUBSTEPS: u32 = 4;
/// Eight relaxation passes keep structural edges close to their rest length.
pub const SOLVER_ITERATIONS: u32 = 8;
/// One m/s of wind gives 4 m/s^2; a light flag answers quickly without being torn away.
pub const WIND_ACCELERATION: f32 = 4.0;
/// Gust noise changes about 1.5 times a second (a slow flapping wave).
pub const GUST_FREQUENCY: f32 = 1.5;
/// Longest substep: a huge fixed delta is cut, so Verlet stays stable.
pub const MAX_SUBSTEP: f32 = 1.0 / 120.0;
/// Below this distance a constraint direction is meaningless (two particles on top of each other).
const MIN_DISTANCE: f32 = 1e-5;
/// A correction longer than 10 cm in one pass means the cloth exploded; clamp it.
const MAX_CORRECTION: f32 = 0.1;
/// Faster than any cloth should move; a larger Verlet step is clamped instead of exploding.
const MAX_SPEED: f32 = 100.0;
/// The default gust seed: two cloths with the same inputs flap the same way.
const DEFAULT_SEED: u64 = 0x5eed_c10c;

/// One particle of the grid: current and previous world position (Verlet) and whether it is pinned.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Particle {
    position: Vec3,
    previous: Vec3,
    pinned: bool,
}

/// A runtime-only anchor on a scene node (including an animated joint). The solver
/// reads the cached world point during substeps, never the pose hierarchy.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NodePin {
    target: ObjectId,
    offset: Vec3,
    position: Vec3,
}

/// A distance constraint between two particles, with the rest length measured at the last reset.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Constraint {
    a: u32,
    b: u32,
    rest: f32,
}

/// A sphere the cloth collides with: a fixed one or an object's world position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClothCollider {
    /// A fixed world-space sphere.
    Sphere {
        /// Centre in world space, metres.
        center: Vec3,
        /// Radius in metres.
        radius: f32,
    },
    /// The world position of an object, with a radius taken from its mesh bounds at attach time.
    Object {
        /// The object whose world position is the centre.
        object: ObjectId,
        /// Radius in metres.
        radius: f32,
    },
}

/// A resolved sphere for one step (object colliders are looked up by [`Cloth::step`]'s caller).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClothSphere {
    /// Centre in world space, metres.
    pub center: Vec3,
    /// Radius in metres.
    pub radius: f32,
}

/// A simulated cloth component on an object.
#[derive(Clone, Debug)]
pub struct Cloth {
    /// Grid width in metres.
    pub width: f32,
    /// Grid height in metres.
    pub height: f32,
    /// Particles across the width.
    pub columns: u32,
    /// Particles down the height.
    pub rows: u32,
    /// Constraint stiffness, 0..1.
    pub stiffness: f32,
    /// Share of the velocity lost per fixed step, 0..1.
    pub damping: f32,
    /// World-space wind velocity in m/s.
    pub wind: Vec3,
    /// Strength of the deterministic gusts added to `wind`.
    pub gust: f32,
    /// Multiplier of scene gravity.
    pub gravity_scale: f32,
    /// Spheres the cloth is pushed out of.
    pub colliders: Vec<ClothCollider>,
    /// The mesh this cloth writes every fixed step (`None` before [`cloth::attach`](crate::cloth)).
    pub mesh: Option<MeshId>,
    /// Authored pins in particle order. Runtime bindings override them until detached.
    pub pins: Vec<bool>,
    node_pins: BTreeMap<usize, NodePin>,
    particles: Vec<Particle>,
    rest: Vec<Vec3>,
    constraints: Vec<Constraint>,
    time: f32,
    seed: u64,
}

impl Cloth {
    /// A rest-pose cloth of `columns x rows` particles spanning `width x height` metres, with every default.
    pub fn new(width: f32, height: f32, columns: u32, rows: u32) -> Self {
        let columns = columns.clamp(MIN_GRID, MAX_GRID);
        let rows = rows.clamp(MIN_GRID, MAX_GRID);
        let width = if width.is_finite() && width > 0.0 { width } else { DEFAULT_WIDTH };
        let height = if height.is_finite() && height > 0.0 { height } else { DEFAULT_HEIGHT };
        let mut cloth = Self {
            width,
            height,
            columns,
            rows,
            stiffness: DEFAULT_STIFFNESS,
            damping: DEFAULT_DAMPING,
            wind: Vec3::ZERO,
            gust: DEFAULT_GUST,
            gravity_scale: DEFAULT_GRAVITY_SCALE,
            colliders: Vec::new(),
            mesh: None,
            pins: vec![false; (columns * rows) as usize],
            node_pins: BTreeMap::new(),
            particles: Vec::new(),
            rest: Vec::new(),
            constraints: Vec::new(),
            time: 0.0,
            seed: DEFAULT_SEED,
        };
        cloth.build_rest();
        cloth.reset(&Mat4::IDENTITY);
        cloth
    }

    /// Number of particles (`columns * rows`).
    pub fn particle_count(&self) -> usize {
        self.particles.len()
    }

    /// Current world-space particle positions, row-major. Read-only: the solver owns them.
    pub fn particles(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.particles.iter().map(|p| p.position)
    }

    /// Pins or unpins one particle. `false` when `(col, row)` is outside the grid (nothing changes).
    pub fn set_pin(&mut self, col: u32, row: u32, on: bool) -> bool {
        if col >= self.columns || row >= self.rows {
            return false;
        }
        let index = self.index(col, row);
        self.node_pins.remove(&index);
        self.pins[index] = on;
        if let Some(particle) = self.particles.get_mut(index) {
            particle.pinned = on;
        }
        true
    }

    /// Whether one particle is pinned. `false` outside the grid.
    pub fn is_pinned(&self, col: u32, row: u32) -> bool {
        if col >= self.columns || row >= self.rows {
            return false;
        }
        let index = self.index(col, row);
        self.pins[index] || self.node_pins.contains_key(&index)
    }

    /// Puts every particle back at its rest pose in `object`'s space and forgets the simulation time.
    pub fn reset(&mut self, object: &Mat4) {
        let count = (self.columns * self.rows) as usize;
        self.rest.resize(count, Vec3::ZERO);
        self.build_rest();
        self.particles.clear();
        self.particles.reserve(count);
        for (i, local) in self.rest.iter().enumerate() {
            let position = finite_point(*object, *local);
            self.particles.push(Particle { position, previous: position, pinned: self.pins.get(i).copied().unwrap_or(false) });
        }
        self.build_constraints(object);
        self.follow_pins(object);
        self.time = 0.0;
    }

    /// One fixed step: `SUBSTEPS` Verlet substeps, constraints, collisions and pins. `object` is the object's
    /// object-to-world matrix (pins follow it), `gravity` is the scene gravity in m/s^2, and `spheres` are the resolved
    /// colliders. Non-finite input is ignored and a non-finite particle resets the cloth.
    pub fn step(&mut self, dt: f32, object: &Mat4, gravity: Vec3, spheres: &[ClothSphere]) {
        if !dt.is_finite() || dt <= 0.0 || !object.is_finite() {
            return;
        }
        if self.particles.len() != (self.columns * self.rows) as usize {
            self.reset(object);
        }
        let substep = (dt / SUBSTEPS as f32).min(MAX_SUBSTEP);
        if !substep.is_finite() || substep <= 0.0 {
            return;
        }
        let gravity = if gravity.is_finite() { gravity * self.gravity_scale } else { Vec3::ZERO };
        let gravity = if gravity.is_finite() { gravity } else { Vec3::ZERO };
        let wind = if self.wind.is_finite() { self.wind } else { Vec3::ZERO };
        let gust = if self.gust.is_finite() { self.gust.max(0.0) } else { 0.0 };
        let damping = if self.damping.is_finite() { self.damping.clamp(0.0, 1.0) } else { DEFAULT_DAMPING };
        // The public damping is per fixed step; split it over the substeps so the result does not depend on SUBSTEPS.
        let retain = (1.0 - damping).powf(1.0 / SUBSTEPS as f32).clamp(0.0, 1.0);

        for _ in 0..SUBSTEPS {
            self.time += substep;
            self.follow_pins(object);
            self.integrate(substep, retain, gravity, wind, gust);
            for _ in 0..SOLVER_ITERATIONS {
                self.solve_constraints();
            }
            self.collide(spheres);
            self.follow_pins(object);
            if !self.is_finite() {
                self.reset(object);
                return;
            }
        }
    }

    /// Rest-pose mesh in the object's local space: positions, +Z normals and 0..1 UVs across the grid.
    pub fn build_mesh(&self) -> MeshData {
        let count = (self.columns * self.rows) as usize;
        let mut vertices = Vec::with_capacity(count);
        for row in 0..self.rows {
            for col in 0..self.columns {
                let u = if self.columns > 1 { col as f32 / (self.columns - 1) as f32 } else { 0.0 };
                let v = if self.rows > 1 { row as f32 / (self.rows - 1) as f32 } else { 0.0 };
                vertices.push(Vertex::new(self.rest[self.index(col, row)], Vec3::Z, [u, v]));
            }
        }
        MeshData { vertices, indices: grid_indices(self.columns, self.rows), shape: crate::mesh::ShapeHint::Plane }
    }

    /// The current grid as mesh vertices in the object's local space, with normals from the deformed surface.
    fn mesh_vertices(&self, inverse: &Mat4) -> Vec<Vertex> {
        let count = (self.columns * self.rows) as usize;
        let mut local = Vec::with_capacity(count);
        for (i, particle) in self.particles.iter().enumerate() {
            let p = if inverse.is_finite() { inverse.transform_point3(particle.position) } else { Vec3::ZERO };
            local.push(if p.is_finite() { p } else { self.rest.get(i).copied().unwrap_or(Vec3::ZERO) });
        }
        let indices = grid_indices(self.columns, self.rows);
        let mut normals = vec![Vec3::ZERO; count];
        for tri in indices.as_chunks::<3>().0 {
            let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            let n = (local[b] - local[a]).cross(local[c] - local[a]);
            if n.is_finite() {
                normals[a] += n;
                normals[b] += n;
                normals[c] += n;
            }
        }
        local
            .into_iter()
            .enumerate()
            .map(|(i, position)| {
                let normal = normals[i].normalize_or(Vec3::Z);
                let col = i as u32 % self.columns;
                let row = i as u32 / self.columns;
                let u = if self.columns > 1 { col as f32 / (self.columns - 1) as f32 } else { 0.0 };
                let v = if self.rows > 1 { row as f32 / (self.rows - 1) as f32 } else { 0.0 };
                Vertex::new(position, normal, [u, v])
            })
            .collect()
    }

    fn index(&self, col: u32, row: u32) -> usize {
        (row * self.columns + col) as usize
    }

    fn build_rest(&mut self) {
        self.rest.clear();
        self.rest.reserve((self.columns * self.rows) as usize);
        let half_w = self.width * 0.5;
        let half_h = self.height * 0.5;
        for row in 0..self.rows {
            let v = if self.rows > 1 { row as f32 / (self.rows - 1) as f32 } else { 0.0 };
            let y = half_h - v * self.height;
            for col in 0..self.columns {
                let u = if self.columns > 1 { col as f32 / (self.columns - 1) as f32 } else { 0.0 };
                self.rest.push(Vec3::new(-half_w + u * self.width, y, 0.0));
            }
        }
    }

    fn build_constraints(&mut self, object: &Mat4) {
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for row in 0..self.rows {
            for col in 0..self.columns {
                let i = self.index(col, row);
                if col + 1 < self.columns {
                    pairs.push((i, self.index(col + 1, row))); // structural across
                }
                if row + 1 < self.rows {
                    pairs.push((i, self.index(col, row + 1))); // structural down
                }
                if col + 1 < self.columns && row + 1 < self.rows {
                    pairs.push((i, self.index(col + 1, row + 1))); // shear
                }
                if col + 1 < self.columns && row > 0 {
                    pairs.push((i, self.index(col + 1, row - 1))); // shear the other diagonal
                }
                if col + 2 < self.columns {
                    pairs.push((i, self.index(col + 2, row))); // bend across
                }
                if row + 2 < self.rows {
                    pairs.push((i, self.index(col, row + 2))); // bend down
                }
            }
        }
        self.constraints.clear();
        self.constraints.reserve(pairs.len());
        for (a, b) in pairs {
            let pa = finite_point(*object, self.rest[a]);
            let pb = finite_point(*object, self.rest[b]);
            let rest = pa.distance(pb);
            if rest.is_finite() && rest > MIN_DISTANCE {
                self.constraints.push(Constraint { a: a as u32, b: b as u32, rest });
            }
        }
    }

    fn follow_pins(&mut self, object: &Mat4) {
        for (i, particle) in self.particles.iter_mut().enumerate() {
            if !self.pins.get(i).copied().unwrap_or_default() {
                continue;
            }
            let local = self.rest.get(i).copied().unwrap_or(Vec3::ZERO);
            let position = finite_point(*object, local);
            particle.position = position;
            particle.previous = position;
        }
        for (&index, pin) in &self.node_pins {
            if let Some(p) = self.particles.get_mut(index) {
                *p = Particle { position: pin.position, previous: pin.position, pinned: true };
            }
        }
    }

    fn resolve_pins(&mut self, scene: &Scene) {
        if self.node_pins.is_empty() {
            return;
        }
        let mut displacement = Vec3::ZERO;
        let mut smallest_jump = f32::INFINITY;
        self.node_pins.retain(|&index, pin| {
            if !scene.contains(pin.target) {
                // A recycled scene slot cannot silently capture a deleted bone's cloth.
                if let Some(p) = self.particles.get_mut(index) {
                    p.pinned = self.pins[index];
                }
                return false;
            }
            let position = scene.world_matrix(pin.target).transform_point3(pin.offset);
            if position.is_finite() {
                let delta = position - pin.position;
                displacement += delta;
                smallest_jump = smallest_jump.min(delta.length());
                pin.position = position;
            } else {
                smallest_jump = 0.0;
            }
            true
        });
        // A teleported character must not drag a cape across the map. Carry both Verlet
        // samples by the same shift to preserve velocity; never drag a stationary pin.
        let threshold = 2.0 * self.width.max(self.height).max(0.5);
        if smallest_jump > threshold && !self.node_pins.is_empty() && displacement.is_finite() {
            let delta = displacement / self.node_pins.len() as f32;
            if delta.length() > threshold && !self.pins.iter().enumerate().any(|(i, &on)| on && !self.node_pins.contains_key(&i)) {
                for particle in &mut self.particles {
                    particle.position += delta;
                    particle.previous += delta;
                }
            }
        }
    }

    fn integrate(&mut self, dt: f32, retain: f32, gravity: Vec3, wind: Vec3, gust: f32) {
        let dt2 = dt * dt;
        let seed = self.seed;
        let time = self.time;
        for (i, particle) in self.particles.iter_mut().enumerate() {
            if particle.pinned {
                continue;
            }
            let speed = (particle.position - particle.previous) * retain;
            let mut velocity = speed + (gravity + wind_at(seed, time, i, wind, gust)) * dt2;
            if !velocity.is_finite() {
                velocity = Vec3::ZERO;
            }
            let max = MAX_SPEED * dt;
            if velocity.length_squared() > max * max {
                velocity = velocity.normalize_or_zero() * max;
            }
            particle.previous = particle.position;
            particle.position += velocity;
        }
    }

    fn solve_constraints(&mut self) {
        let stiffness = if self.stiffness.is_finite() { self.stiffness.clamp(0.0, 1.0) } else { DEFAULT_STIFFNESS };
        for index in 0..self.constraints.len() {
            let constraint = self.constraints[index];
            let a = self.particles[constraint.a as usize];
            let b = self.particles[constraint.b as usize];
            let wa = if a.pinned { 0.0 } else { 1.0 };
            let wb = if b.pinned { 0.0 } else { 1.0 };
            let total = wa + wb;
            if total <= 0.0 {
                continue;
            }
            let delta = b.position - a.position;
            let distance = delta.length();
            if !distance.is_finite() || distance < MIN_DISTANCE {
                continue;
            }
            let correction = ((distance - constraint.rest) / distance * stiffness).clamp(-1.0, 1.0);
            let mut offset = delta * correction;
            if offset.length() > MAX_CORRECTION {
                offset = offset.normalize_or_zero() * MAX_CORRECTION;
            }
            if wa > 0.0 {
                self.particles[constraint.a as usize].position += offset * (wa / total);
            }
            if wb > 0.0 {
                self.particles[constraint.b as usize].position -= offset * (wb / total);
            }
        }
    }

    fn collide(&mut self, spheres: &[ClothSphere]) {
        for particle in &mut self.particles {
            if particle.pinned {
                continue;
            }
            // Ground plane y = 0: the cloth can drape over it but never sinks through.
            if particle.position.y < 0.0 {
                particle.position.y = 0.0;
                if particle.previous.y < 0.0 {
                    particle.previous.y = 0.0;
                }
            }
            for sphere in spheres {
                if !sphere.center.is_finite() || !sphere.radius.is_finite() || sphere.radius <= 0.0 {
                    continue;
                }
                let delta = particle.position - sphere.center;
                let distance = delta.length();
                if distance < sphere.radius {
                    let direction = if distance > MIN_DISTANCE { delta / distance } else { Vec3::Y };
                    particle.position = sphere.center + direction * sphere.radius;
                    if (particle.position - particle.previous).dot(direction) < 0.0 {
                        particle.previous = particle.position;
                    }
                }
            }
        }
    }

    fn is_finite(&self) -> bool {
        self.time.is_finite()
            && self.particles.iter().all(|p| p.position.is_finite() && p.previous.is_finite())
            && self.constraints.iter().all(|c| c.rest.is_finite())
    }
}

/// Wind plus a deterministic gust for one particle at simulation time `time`.
fn wind_at(seed: u64, time: f32, index: usize, wind: Vec3, gust: f32) -> Vec3 {
    if gust <= 0.0 {
        return wind * WIND_ACCELERATION;
    }
    let t = time * GUST_FREQUENCY;
    let n = noise(seed, index as u64, t);
    let sideways = Vec3::new(n, n * 0.35, n * 0.6);
    (wind + sideways * gust) * WIND_ACCELERATION
}

/// `columns x rows` grid triangles, counter-clockwise seen from +Z.
fn grid_indices(columns: u32, rows: u32) -> Vec<u32> {
    let mut indices = Vec::with_capacity(((columns.saturating_sub(1)) * (rows.saturating_sub(1)) * 6) as usize);
    for row in 0..rows.saturating_sub(1) {
        for col in 0..columns.saturating_sub(1) {
            let a = row * columns + col;
            let b = a + columns;
            indices.extend([a, a + 1, b + 1, a, b + 1, b]);
        }
    }
    indices
}

fn finite_point(matrix: Mat4, local: Vec3) -> Vec3 {
    let p = matrix.transform_point3(local);
    if p.is_finite() { p } else { local }
}

/// One hash step of the gust noise (SplitMix64's finalizer), like the camera shake.
fn hash(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

/// Deterministic value noise in `-1..=1`, smooth between integer samples.
fn noise(seed: u64, channel: u64, t: f32) -> f32 {
    let floor = t.floor();
    let i = floor as i64 as u64;
    let f = t - floor;
    let smooth = f * f * (3.0 - 2.0 * f);
    let salt = seed ^ channel.rotate_left(17);
    let a = unit(hash(salt ^ i.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    let b = unit(hash(salt ^ (i.wrapping_add(1)).wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    a + (b - a) * smooth
}

/// `u64` -> `-1..=1`.
fn unit(h: u64) -> f32 {
    ((h >> 40) as f32) * (2.0 / ((1u64 << 24) as f32)) - 1.0
}

/// Pins a particle to a node-local point. A joint on a spawned model is itself a
/// scene node. Keep the cloth on a separate object so its mesh never replaces the skin.
pub fn pin_to(world: &mut World, owner: ObjectId, col: u32, row: u32, target: ObjectId, offset: Vec3) -> Result<bool, String> {
    if !world.scene.contains(target) {
        return Err("cloth:pin_to: target was destroyed".into());
    }
    let position = world.scene.world_matrix(target).transform_point3(offset);
    if !offset.is_finite() || !position.is_finite() {
        return Err("cloth:pin_to: offset and target pose must be finite".into());
    }
    let object = world.scene.world_matrix(owner);
    let cloth =
        world.scene.get_mut(owner).and_then(|o| o.cloth.as_mut()).ok_or("cloth:pin_to: cloth is detached or its object was destroyed")?;
    if col >= cloth.columns || row >= cloth.rows {
        return Ok(false);
    }
    if cloth.particles.is_empty() {
        cloth.reset(&object);
    }
    let index = cloth.index(col, row);
    cloth.node_pins.insert(index, NodePin { target, offset, position });
    cloth.particles[index] = Particle { position, previous: position, pinned: true };
    world.physics.posed_cloths.insert(owner);
    Ok(true)
}

/// Replace the object's cloth, creating its rest-pose mesh immediately. The old mesh can
/// still be displayed by another object, so it is retired together with the other cloths.
pub fn attach(world: &mut World, id: ObjectId, mut cloth: Cloth) -> Result<(), String> {
    if !world.scene.contains(id) {
        return Err("cloth.attach: object was destroyed".into());
    }
    cloth.reset(&world.scene.world_matrix(id));
    install_mesh(world, id, &mut cloth);
    world.scene[id].cloth = Some(cloth);
    Ok(())
}

fn install_mesh(world: &mut World, id: ObjectId, cloth: &mut Cloth) -> MeshId {
    let mesh = world.assets.add_cloth_mesh(id, cloth.build_mesh());
    cloth.mesh = Some(mesh);
    world.set_mesh(id, mesh);
    mesh
}

/// Write the deformed grid in the owner's local space once the pose for this step is known.
fn publish(world: &mut World, id: ObjectId, cloth: &mut Cloth, object: &Mat4) {
    // A duplicated component must never overwrite its source object's simulation mesh.
    let mesh = match cloth.mesh {
        Some(mesh) if world.assets.owns_cloth_mesh(id, mesh) => mesh,
        _ => install_mesh(world, id, cloth),
    };
    let vertices = cloth.mesh_vertices(&object.inverse());
    world.assets.update_mesh_vertices(mesh, vertices);
    let bounds = world.assets.mesh_bounds(mesh);
    if let Some(o) = world.scene.get_mut(id)
        && o.mesh == Some(mesh)
    {
        o.local_bounds = bounds;
    }
}

/// The fixed simulation advances particles exactly once per fixed step, including
/// ragdoll bones already updated by physics. For node-bound cloth defer only mesh publication.
pub(crate) fn update(world: &mut World, dt: f32) {
    let ids: Vec<ObjectId> = world.scene.objects().filter(|(_, object)| object.cloth.is_some()).map(|(id, _)| id).collect();
    let gravity = world.physics().gravity;
    for id in ids {
        let Some(mut cloth) = world.scene.get_mut(id).and_then(|object| object.cloth.take()) else { continue };
        let object = world.scene.world_matrix(id);
        let spheres = resolve_spheres(&cloth.colliders, &world.scene);
        cloth.resolve_pins(&world.scene);
        cloth.step(dt, &object, gravity, &spheres);
        if cloth.node_pins.is_empty() {
            world.physics.posed_cloths.remove(&id);
            publish(world, id, &mut cloth, &object);
        } else {
            world.physics.posed_cloths.insert(id);
        }
        world.scene[id].cloth = Some(cloth);
    }
}

/// After the animation phase, sample the final IK/skinning pose without advancing time a second
/// time. Only cloths with node bindings are visited; no scan of unrelated scene objects.
pub(crate) fn sync_pins(world: &mut World) {
    let mut owners = std::mem::take(&mut world.physics.posed_cloths);
    owners.retain(|&id| {
        let Some(mut cloth) = world.scene.get_mut(id).and_then(|o| o.cloth.take()) else { return false };
        let object = world.scene.world_matrix(id);
        if cloth.particles.is_empty() {
            cloth.reset(&object);
        }
        cloth.resolve_pins(&world.scene);
        cloth.follow_pins(&object);
        publish(world, id, &mut cloth, &object);
        let keep = !cloth.node_pins.is_empty();
        world.scene[id].cloth = Some(cloth);
        keep
    });
    world.physics.posed_cloths = owners;
    // This also runs on frames without a fixed step, after object and mesh replacements.
    world.assets.reclaim_cloth_meshes(&world.scene);
}

fn resolve_spheres(colliders: &[ClothCollider], scene: &Scene) -> Vec<ClothSphere> {
    let mut spheres = Vec::with_capacity(colliders.len());
    for collider in colliders {
        match *collider {
            ClothCollider::Sphere { center, radius } => spheres.push(ClothSphere { center, radius }),
            ClothCollider::Object { object, radius } => {
                if scene.contains(object) {
                    spheres.push(ClothSphere { center: scene.world_position(object), radius });
                }
            }
        }
    }
    spheres
}

/// One pinned particle of an authored cloth: its column and row in the grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect)]
pub struct ClothPin {
    pub col: u32,
    pub row: u32,
}

/// The reflected form of [`Cloth`]: what a scene file, the inspector and the commands see. Colliders (they name other
/// objects) and the simulated particles are runtime state, set from a script.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct ClothMeta {
    /// Grid width in metres.
    #[reflect(range = 0.01..=1000.0, clamp, unit = "m", step = 0.1)]
    pub width: f32,
    /// Grid height in metres.
    #[reflect(range = 0.01..=1000.0, clamp, unit = "m", step = 0.1)]
    pub height: f32,
    /// Particles across the width.
    #[reflect(range = 2..=128, clamp)]
    pub columns: u32,
    /// Particles down the height.
    #[reflect(range = 2..=128, clamp)]
    pub rows: u32,
    /// Pinned particles (they follow the object): e.g. the whole top row of a curtain.
    pub pins: Vec<ClothPin>,
    /// Constraint stiffness, 0..1.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub stiffness: f32,
    /// Share of the velocity lost per fixed step, 0..1.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub damping: f32,
    /// World-space wind velocity in m/s.
    pub wind: Vec3,
    /// Strength of the deterministic gusts added to the wind.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.05)]
    pub gust: f32,
    /// Multiplier of scene gravity.
    #[reflect(step = 0.1)]
    pub gravity_scale: f32,
}

impl Default for ClothMeta {
    fn default() -> Self {
        Self::from(&Cloth::new(DEFAULT_WIDTH, DEFAULT_HEIGHT, DEFAULT_COLUMNS, DEFAULT_ROWS))
    }
}

impl From<&Cloth> for ClothMeta {
    fn from(c: &Cloth) -> Self {
        let pins = (0..c.rows)
            .flat_map(|row| (0..c.columns).map(move |col| (col, row)))
            .filter(|&(col, row)| c.pins[c.index(col, row)])
            .map(|(col, row)| ClothPin { col, row })
            .collect();
        Self {
            width: c.width,
            height: c.height,
            columns: c.columns,
            rows: c.rows,
            pins,
            stiffness: c.stiffness,
            damping: c.damping,
            wind: c.wind,
            gust: c.gust,
            gravity_scale: c.gravity_scale,
        }
    }
}

impl From<ClothMeta> for Cloth {
    /// The authored part of a cloth. It has no mesh and no particles yet: its first step places it at its object.
    fn from(m: ClothMeta) -> Self {
        let mut c = Cloth::new(m.width, m.height, m.columns, m.rows);
        c.stiffness = m.stiffness;
        c.damping = m.damping;
        c.wind = m.wind;
        c.gust = m.gust;
        c.gravity_scale = m.gravity_scale;
        for pin in m.pins {
            c.set_pin(pin.col, pin.row, true);
        }
        c.particles.clear();
        c
    }
}

impl PartialEq for Cloth {
    /// Two cloths are equal when they are authored the same; where the simulation has moved them is runtime state.
    fn eq(&self, other: &Self) -> bool {
        ClothMeta::from(self) == ClothMeta::from(other)
            && self.mesh == other.mesh
            && self.colliders == other.colliders
            && self.node_pins == other.node_pins
    }
}

impl Reflect for Cloth {
    /// The metadata of [`ClothMeta`], under the name `Cloth`.
    fn type_info() -> &'static TypeInfo {
        static INFO: std::sync::OnceLock<TypeInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(|| {
            let meta = ClothMeta::type_info();
            TypeInfo { name: "Cloth", doc: meta.doc, fields: meta.fields }
        })
    }
    fn to_value(&self) -> Value {
        ClothMeta::from(self).to_value()
    }
    fn from_value(v: &Value) -> Result<Self, ReflectError> {
        Ok(ClothMeta::from_value(v)?.into())
    }
    fn get(&self, path: &str) -> Result<Value, ReflectError> {
        ClothMeta::from(self).get(path)
    }
    fn set(&mut self, path: &str, v: Value) -> Result<(), ReflectError> {
        let mut m = ClothMeta::from(&*self);
        m.set(path, v)?;
        // An edit rebuilds the grid from the new settings; the mesh and the colliders are kept, and the next step
        // places the rebuilt cloth at its object (a new grid size gets a new mesh there).
        let (mesh, colliders) = (self.mesh, std::mem::take(&mut self.colliders));
        let resized = m.columns != self.columns || m.rows != self.rows;
        let mut next = Self::from(m);
        next.mesh = if resized { None } else { mesh };
        if !resized {
            next.node_pins = std::mem::take(&mut self.node_pins);
        }
        next.colliders = colliders;
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    /// A cloth hanging from its top row, high enough that the ground plane does not touch it.
    fn hanging(columns: u32, rows: u32) -> (Cloth, Mat4) {
        let mut cloth = Cloth::new(1.0, 1.0, columns, rows);
        cloth.stiffness = 1.0;
        for col in 0..columns {
            cloth.set_pin(col, 0, true);
        }
        let object = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
        cloth.reset(&object);
        (cloth, object)
    }

    fn energy(cloth: &Cloth) -> f32 {
        cloth.particles.iter().map(|p| (p.position - p.previous).length_squared()).sum()
    }

    fn grid_position(columns: u32, index: u32) -> (u32, u32) {
        (index % columns, index / columns)
    }

    #[test]
    fn cloth_mesh_reuse_keeps_detached_shared_and_checkpointed_geometry() {
        let mut world = World::new();
        let flag = world.spawn_empty();
        let mut baseline = 0;
        for i in 0..24 {
            attach(&mut world, flag, Cloth::new(1.0, 1.0, 8, 8)).unwrap();
            sync_pins(&mut world);
            if i == 0 {
                baseline = world.assets.mesh_bytes();
            }
            assert_eq!(world.assets.mesh_bytes(), baseline);
            assert!(world.assets.mesh_count() <= 2, "replaced cloth meshes must reuse retired slots");
        }
        let mesh = world.scene[flag].mesh.unwrap();
        let uid = world.assets.mesh_uid(mesh);
        assert!(!world.assets.free_mesh(mesh), "an active simulation needs its mesh");
        world.scene[flag].cloth = None;
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_uid(mesh), uid, "detach keeps the last pose");

        let shared = world.spawn(mesh, crate::Material::default());
        world.destroy_object(flag);
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_uid(mesh), uid, "another object still draws it");
        world.scene[shared].mesh = None;
        world.scene[shared].lod.push((5.0, mesh));
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_uid(mesh), uid, "an LOD still draws it");
        world.destroy_object(shared);
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_bytes(), 0, "last user retired");

        let owner = world.spawn_empty();
        attach(&mut world, owner, Cloth::new(1.0, 1.0, 4, 4)).unwrap();
        let saved = world.scene[owner].mesh.unwrap();
        let captured = world.snapshot();
        let checkpoint = captured.to_bytes();
        assert_eq!(captured, crate::snapshot::Snapshot::from_bytes(&checkpoint).unwrap());
        drop(captured);
        world.destroy_object(owner);
        sync_pins(&mut world);
        let other = world.add_mesh(MeshData::cube(1.0));
        assert_ne!(other, saved);
        world.restore(&crate::snapshot::Snapshot::from_bytes(&checkpoint).unwrap()).unwrap();
        assert_eq!(world.scene[owner].mesh, Some(saved));
        assert_eq!(world.assets.mesh(saved).unwrap().vertices.len(), 16);
    }

    #[test]
    fn rewind_ring_releases_evicted_cloth_meshes_except_for_live_snapshot_copies() {
        let mut world = World::new();
        let mut ring = crate::SnapshotRing::new(1);
        let flag = world.spawn_empty();
        attach(&mut world, flag, Cloth::new(1.0, 1.0, 8, 8)).unwrap();
        let mesh = world.scene[flag].mesh.unwrap();
        let uid = world.assets.mesh_uid(mesh);
        let one_flag = world.assets.mesh_bytes();
        assert!(ring.capture(&world) > 0);
        let rewind = ring.latest().unwrap().clone();
        world.destroy_object(flag);

        for _ in 0..8 {
            let next = world.spawn_empty();
            attach(&mut world, next, Cloth::new(1.0, 1.0, 8, 8)).unwrap();
            assert!(ring.capture(&world) > 0);
            world.destroy_object(next);
            sync_pins(&mut world);
            assert_eq!(world.assets.mesh_bytes(), 2 * one_flag, "only the ring head and the independent copy remain");
            assert!(world.assets.mesh_count() <= 3, "evicted mesh slots should be reused");
        }
        drop(ring);
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_bytes(), one_flag);
        world.restore(&rewind).unwrap();
        drop(rewind);
        sync_pins(&mut world);
        assert_eq!(world.scene[flag].mesh, Some(mesh));
        assert_eq!(world.assets.mesh_uid(mesh), uid, "the restored object takes over the reference");
        world.destroy_object(flag);
        sync_pins(&mut world);
        assert_eq!(world.assets.mesh_bytes(), 0);
    }

    #[test]
    fn node_pins_follow_the_final_pose_without_a_second_step_or_stale_target_reuse() {
        let mut world = World::new();
        let actor = world.spawn_empty();
        let shoulder = world.spawn_empty();
        world.scene.set_parent(shoulder, Some(actor)).unwrap();
        world.scene[actor].transform.position = Vec3::Y * 2.0;
        let owner = world.spawn_empty();
        world.scene[owner].transform.position = Vec3::Y * 2.0;
        world.scene[owner].cloth = Some(Cloth::new(1.0, 1.0, 4, 4));
        let offset = Vec3::X * 0.25;
        assert!(pin_to(&mut world, owner, 0, 0, shoulder, offset).unwrap());
        assert!(!pin_to(&mut world, owner, 9, 0, shoulder, offset).unwrap());
        assert!(pin_to(&mut world, owner, 0, 0, shoulder, Vec3::NAN).is_err());
        update(&mut world, 1.0 / 60.0);
        let elapsed = world.scene[owner].cloth.as_ref().unwrap().time;
        world.scene[shoulder].transform.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        sync_pins(&mut world);
        let cloth = world.scene[owner].cloth.as_ref().unwrap();
        assert_eq!(cloth.time, elapsed);
        assert!(cloth.is_pinned(0, 0));
        assert!(ClothMeta::from(cloth).pins.is_empty(), "a live target must not leak into scene data");
        let expected = Vec3::Y * 2.25;
        assert!(cloth.particles[0].position.distance(expected) < 1e-5);
        let mesh = world.assets.mesh(cloth.mesh.unwrap()).unwrap();
        let drawn = world.scene.world_matrix(owner).transform_point3(Vec3::from_array(mesh.vertices[0].position));
        assert!(drawn.distance(expected) < 1e-5);

        let free = cloth.particles[15];
        let jump = Vec3::X * 100.0;
        world.scene[actor].transform.position += jump;
        sync_pins(&mut world);
        let moved = world.scene[owner].cloth.as_ref().unwrap().particles[15];
        assert!(moved.position.distance(free.position + jump) < 1e-4);
        assert!(moved.previous.distance(free.previous + jump) < 1e-4);
        world.destroy_object(shoulder);
        let replacement = world.spawn_empty();
        world.scene[replacement].transform.position = Vec3::Y * 50.0;
        sync_pins(&mut world);
        assert!(!world.scene[owner].cloth.as_ref().unwrap().is_pinned(0, 0));
        assert!(world.physics().posed_cloths.is_empty());
        assert!(pin_to(&mut world, owner, 1, 0, shoulder, offset).is_err());
    }

    #[test]
    fn a_cloth_pinned_at_the_top_hangs_down_and_comes_to_rest() {
        let (mut cloth, object) = hanging(8, 8);
        cloth.damping = 0.02;
        // Let gravity pull it down, then leave it alone.
        for _ in 0..60 {
            cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        }
        let early = energy(&cloth);
        for _ in 0..240 {
            cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        }
        let late = energy(&cloth);
        assert!(late < early.max(1e-6), "energy must drop: {early} -> {late}");
        assert!(late < 1e-2, "the cloth must come to rest, energy = {late}");
        let top = object.transform_point3(Vec3::new(0.0, 0.5, 0.0));
        for row in 1..cloth.rows {
            for col in 0..cloth.columns {
                let index = cloth.index(col, row);
                assert!(cloth.particles[index].position.y < top.y, "row {row} hangs down, y = {}", cloth.particles[index].position.y);
            }
        }
    }

    #[test]
    fn pinned_particles_follow_the_object() {
        let (mut cloth, _) = hanging(6, 5);
        let object = Mat4::from_rotation_translation(Quat::from_rotation_z(0.3), Vec3::new(3.0, 2.0, 0.0));
        cloth.reset(&object);
        for _ in 0..30 {
            cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        }
        for col in 0..cloth.columns {
            let index = cloth.index(col, 0);
            let expected = object.transform_point3(cloth.rest[index]);
            assert!(
                cloth.particles[index].position.distance(expected) < 1e-4,
                "pin {col} moved: {} != {expected}",
                cloth.particles[index].position
            );
        }
    }

    #[test]
    fn constraints_keep_edge_lengths_within_five_percent() {
        let (mut cloth, object) = hanging(8, 8);
        for _ in 0..240 {
            cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        }
        for constraint in &cloth.constraints {
            let (a_col, a_row) = grid_position(cloth.columns, constraint.a);
            let (b_col, b_row) = grid_position(cloth.columns, constraint.b);
            let adjacent = a_col == b_col && a_row.abs_diff(b_row) == 1 || a_row == b_row && a_col.abs_diff(b_col) == 1;
            if !adjacent {
                // Shear and bend spans are meant to shorten when the sheet folds.
                continue;
            }
            let a = cloth.particles[constraint.a as usize].position;
            let b = cloth.particles[constraint.b as usize].position;
            let length = a.distance(b);
            let error = (length - constraint.rest).abs() / constraint.rest;
            assert!(error < 0.05, "edge {}..{} is {length}, rest {} ({:.1}%)", constraint.a, constraint.b, constraint.rest, error * 100.0);
        }
    }

    #[test]
    fn the_same_inputs_give_the_same_positions() {
        let run = || {
            let (mut cloth, object) = hanging(7, 6);
            cloth.wind = Vec3::new(2.0, 0.0, 0.5);
            cloth.gust = 0.6;
            for _ in 0..90 {
                cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
            }
            cloth.particles.iter().map(|p| p.position).collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn a_non_finite_wind_does_not_poison_the_cloth() {
        let (mut cloth, object) = hanging(6, 5);
        cloth.wind = Vec3::new(f32::NAN, f32::INFINITY, 0.0);
        cloth.gust = f32::NAN;
        for _ in 0..30 {
            cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        }
        assert!(cloth.is_finite(), "a bad wind must be ignored, not copied into the particles");
        assert!(cloth.particles.iter().all(|p| p.position.is_finite()));
    }

    #[test]
    fn a_non_finite_particle_resets_the_cloth() {
        let (mut cloth, object) = hanging(5, 5);
        let bad = cloth.index(2, 3);
        cloth.particles[bad].position = Vec3::new(f32::NAN, 0.0, 0.0);
        cloth.step(1.0 / 60.0, &object, Vec3::new(0.0, -9.81, 0.0), &[]);
        assert!(cloth.is_finite(), "the cloth resets instead of staying NaN");
        for (i, particle) in cloth.particles.iter().enumerate() {
            let expected = object.transform_point3(cloth.rest[i]);
            assert!(particle.position.distance(expected) < 1e-6, "particle {i} is back at its rest pose");
        }
    }

    #[test]
    fn grid_indices_draw_a_quad_per_cell() {
        let cloth = Cloth::new(1.0, 1.0, 3, 2);
        let mesh = cloth.build_mesh();
        assert_eq!(mesh.vertices.len(), 6);
        assert_eq!(mesh.indices.len(), 2 * 6);
        assert_eq!(mesh.vertices[0].uv, [0.0, 0.0]);
        assert_eq!(mesh.vertices[2].uv, [1.0, 0.0]);
        assert_eq!(mesh.vertices[5].uv, [1.0, 1.0]);
    }

    #[test]
    fn sphere_and_ground_collision_push_particles_out() {
        let mut cloth = Cloth::new(1.0, 1.0, 5, 5);
        cloth.reset(&Mat4::IDENTITY);
        let sphere = ClothSphere { center: Vec3::new(0.0, 0.0, 0.0), radius: 5.0 };
        for _ in 0..30 {
            cloth.step(1.0 / 60.0, &Mat4::IDENTITY, Vec3::new(0.0, -9.81, 0.0), &[sphere]);
        }
        for particle in &cloth.particles {
            if particle.pinned {
                continue;
            }
            assert!(particle.position.y >= -1e-5, "the ground holds: {}", particle.position.y);
            assert!(particle.position.length() >= 5.0 - 1e-3, "the sphere pushes out: {}", particle.position.length());
        }
    }
}
