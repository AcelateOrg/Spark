//! Spark Engine - Physics: rapier3d backend for `spark_core::physics`.
//!
//! The scene stays the source of truth: every step the backend reads `Object::body` + transforms,
//! simulates, and writes transforms / velocities back. Moving an object by hand teleports its body.
//!
//! ```ignore
//! world.physics_mut().set_backend(Box::new(spark_physics::RapierBackend::new()));
//! ```
#![forbid(unsafe_code)]

mod collider_debug;
mod compound;
mod planar;
mod vehicle;

pub use collider_debug::ColliderDebug;
pub use planar::RapierBackend2d;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;

use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::prelude as rp;
use rapier3d::prelude::{
    ActiveCollisionTypes, ActiveEvents, ChannelEventCollector, ColliderBuilder, ColliderHandle, CollisionEvent, GenericJoint,
    GenericJointBuilder, Group, ImpulseJointHandle, InteractionGroups, InteractionTestMode, JointAxesMask, JointAxis, MultibodyJointHandle,
    PhysicsWorld, QueryFilter, Ray, RigidBodyBuilder, RigidBodyHandle, RopeJointBuilder, SharedShape, SpringCoefficients,
    SpringJointBuilder,
};
use spark_core::physics::{BallLimits, BallMotor, MAX_LAYERS};
use spark_core::{
    Body, BodyKind, CharacterMove, ColliderPart, Collision, Joint, JointKind, Mat3, MeshId, Object, ObjectId, PhysicsBackend, Quat,
    QueryOptions, RayHit, Scene, Shape, ShapeHint, Transform, Vec3, Water, WaterEvent, World, layer_name,
};

/// Teleport / velocity-change detection tolerance.
const EPS: f32 = 1e-4;

/// One buoyancy sample per this many meters of a collider gives 2-3 divisions per axis (8-27 samples).
const WATER_SAMPLE_METERS: f32 = 1.0;
/// A submerged share below this counts as dry, so boundary jitter does not spam enter / exit events.
const WATER_DRY_EPSILON: f32 = 1e-3;

/// Rapier's own default substep count for a step, kept for worlds that have no joints.
const DEFAULT_SOLVER_ITERATIONS: usize = 4;

/// Natural frequency of a joint at `softness = 0`: rapier's own rigid default.
const RIGID_JOINT_HZ: f32 = 1.0e6;
/// Natural frequency at `softness = 1`: a visibly springy joint (a rope segment spacing of ~5 cm).
const SOFT_JOINT_HZ: f32 = 6.0;
/// A joint spring is critically damped; rapier's joints use the same ratio.
const JOINT_DAMPING_RATIO: f32 = 1.0;

/// Installs both independent solvers in a fresh game world.
pub fn install(world: &mut World) {
    world.physics_mut().set_backend(Box::new(RapierBackend::new()));
    world.physics2d_mut().set_backend(Box::new(RapierBackend2d::new()));
}

/// One forward merge of the backend's ordered keys and the solver's validated scene bodies.
/// Both streams have unique keys in ObjectId order (slot, then generation, not to_bits).
/// Each key is consumed at most once; a replacement in the same slot is a different body.
fn live_body_cursor(ids: impl Iterator<Item = (ObjectId, BodyKind)>) -> impl FnMut(&ObjectId) -> Option<BodyKind> {
    let mut ids = ids.peekable();
    move |id| {
        while let Some((next, kind)) = ids.next_if(|(candidate, _)| candidate <= id) {
            if next == *id {
                return Some(kind);
            }
        }
        None
    }
}

fn rv(v: Vec3) -> rp::Vector {
    rp::Vector::new(v.x, v.y, v.z)
}

fn sv(v: rp::Vector) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn rq(q: Quat) -> rp::Rotation {
    rp::Rotation::from_xyzw(q.x, q.y, q.z, q.w)
}

fn sq(q: rp::Rotation) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w).normalize()
}

fn pose(pos: Vec3, rot: Quat) -> rp::Pose {
    rp::Pose::from_parts(rv(pos), rq(rot))
}

/// One point of a body's approximate submerged volume and the volume it stands for.
struct BuoyancySample {
    point: Vec3,
    cell_volume: f32,
    /// World-Y height of the cell (its rotated box projected on Y), so a cell cut by the surface counts the part that
    /// is under it and a rolled body does not keep the height it had when upright.
    cell_height: f32,
}

/// Divisions along one axis of a shape's box: 2 for small parts, 3 for a part at least two samples wide.
fn sample_divisions(extent: f32) -> usize {
    let extent = if extent.is_finite() { extent.abs() } else { 0.0 };
    ((extent / WATER_SAMPLE_METERS).ceil() as usize).clamp(2, 3)
}

/// Half extents and volume of one compound part, scaled by the object's world scale.
fn part_extents(shape: Shape, scale: Vec3) -> (Vec3, f32) {
    let s = scale.abs();
    let radial = s.x.max(s.z);
    match shape {
        // A compound `auto` part is a ball of radius 0.5, independent of the mesh (see the docs).
        Shape::Auto => {
            let radius = (0.5 * s.max_element()).max(0.0);
            (Vec3::splat(radius), 4.0 / 3.0 * std::f32::consts::PI * radius * radius * radius)
        }
        Shape::Sphere { radius } => {
            let radius = (radius * s.max_element()).max(0.0);
            (Vec3::splat(radius), 4.0 / 3.0 * std::f32::consts::PI * radius * radius * radius)
        }
        Shape::Box { size } => {
            let full = size * s;
            let half = full * 0.5;
            (half, full.x * full.y * full.z)
        }
        Shape::Capsule { radius, height } => {
            let r = (radius * radial).max(0.0);
            let h = (height * s.y).max(2.0 * r);
            let cylinder = (h - 2.0 * r).max(0.0);
            let volume = std::f32::consts::PI * r * r * cylinder + 4.0 / 3.0 * std::f32::consts::PI * r * r * r;
            (Vec3::new(r, h * 0.5, r), volume)
        }
        Shape::Cylinder { radius, height } => {
            let r = (radius * radial).max(0.0);
            let h = (height * s.y).max(0.0);
            (Vec3::new(r, h * 0.5, r), std::f32::consts::PI * r * r * h)
        }
    }
}

/// Fills `out` with the centers of a 2-3 per axis grid over a box and the volume each center stands for.
fn grid_samples(center: Vec3, rot: Quat, half: Vec3, volume: f32, out: &mut Vec<BuoyancySample>) {
    if !(volume.is_finite() && volume > 0.0) {
        return;
    }
    let half = half.abs().max(Vec3::splat(1e-5));
    let size = half * 2.0;
    let (nx, ny, nz) = (sample_divisions(size.x), sample_divisions(size.y), sample_divisions(size.z));
    let count = (nx * ny * nz) as f32;
    let cell_volume = volume / count;
    // How tall a cell is along world Y. An upright cell is `size.y / ny`; a rolled one is the projection of its three
    // local half extents on Y, so the surface cuts it in the right place instead of using the height it had upright.
    let (ax, ay, az) = (rot * Vec3::X, rot * Vec3::Y, rot * Vec3::Z);
    let cell_half = Vec3::new(half.x / nx as f32, half.y / ny as f32, half.z / nz as f32);
    let cell_height = 2.0 * (ax.y.abs() * cell_half.x + ay.y.abs() * cell_half.y + az.y.abs() * cell_half.z);
    for ix in 0..nx {
        let x = ((ix as f32 + 0.5) / nx as f32 * 2.0 - 1.0) * half.x;
        for iy in 0..ny {
            let y = ((iy as f32 + 0.5) / ny as f32 * 2.0 - 1.0) * half.y;
            for iz in 0..nz {
                let z = ((iz as f32 + 0.5) / nz as f32 * 2.0 - 1.0) * half.z;
                out.push(BuoyancySample { point: center + rot * Vec3::new(x, y, z), cell_volume, cell_height });
            }
        }
    }
}

/// Samples of a body with one shape, from the collider Rapier built (so `auto` follows the mesh).
fn single_shape_samples(world: &PhysicsWorld, collider: ColliderHandle) -> Vec<BuoyancySample> {
    let Some(collider) = world.colliders.get(collider) else { return Vec::new() };
    let volume = collider.volume();
    let aabb = collider.shape().compute_aabb(&rp::Pose::identity());
    let (min, max) = (sv(aabb.mins), sv(aabb.maxs));
    let local_center = (min + max) * 0.5;
    let half = (max - min) * 0.5;
    let at = collider.position();
    let center = sv(at.translation) + sq(at.rotation) * local_center;
    let mut out = Vec::new();
    grid_samples(center, sq(at.rotation), half, volume, &mut out);
    out
}

/// Samples of a compound body, one grid per part, placed by the object's world transform.
fn compound_samples(scene: &Scene, id: ObjectId, parts: &[ColliderPart]) -> Vec<BuoyancySample> {
    let (scale, rot, pos) = scene.world_parts(id);
    let mut out = Vec::new();
    for part in parts {
        let (half, volume) = part_extents(part.shape, scale);
        let center = pos + rot * (part.position * scale);
        grid_samples(center, (rot * part.rotation).normalize(), half, volume, &mut out);
    }
    out
}

/// Whether any collider of a body overlaps any water volume (its footprint, from its floor to the highest crest the
/// waves can reach). A cheap reject before buoyancy sampling.
fn near_water(world: &PhysicsWorld, body: RigidBodyHandle, waters: &[(u64, Water)]) -> bool {
    let Some(rb) = world.bodies.get(body) else { return false };
    let mut bounds: Option<(Vec3, Vec3)> = None;
    for &handle in rb.colliders() {
        let Some(collider) = world.colliders.get(handle) else { continue };
        let aabb = collider.compute_aabb();
        let (lo, hi) = (sv(aabb.mins), sv(aabb.maxs));
        bounds = Some(bounds.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
    }
    let Some((lo, hi)) = bounds else { return false };
    waters.iter().any(|(_, w)| {
        let crest = w.level + w.waves.map_or(0.0, |waves| waves.amplitude.abs());
        hi.x >= w.min.x && lo.x <= w.max.x && hi.z >= w.min.z && lo.z <= w.max.z && hi.y >= w.min.y && lo.y <= crest
    })
}

/// Index and surface height of the water volume whose surface is highest at `point`, if any surface reaches the
/// sample cell (`half_height` tall) and the point is above the volume's bottom.
fn water_at(waters: &[(u64, Water)], point: Vec3, half_height: f32, time: f32) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (i, (_, water)) in waters.iter().enumerate() {
        if !water.contains_xz(point.x, point.z) {
            continue;
        }
        let surface = water.height(point.x, point.z, time);
        // The box bottom matters: a body below a pool does not float in the water above it. The cell top may poke out
        // of the surface: a sample cut in half still displaces half its cell.
        if point.y >= water.min.y && point.y - half_height <= surface && best.is_none_or(|(_, h)| surface > h) {
            best = Some((i, surface));
        }
    }
    best
}

/// Rigid pose plus the remaining scale, reflection and shear to bake into compound parts.
fn compound_frame(scene: &Scene, id: ObjectId, local: Option<Transform>) -> (Quat, Vec3, Mat3) {
    if let Some(t) = local {
        (t.rotation.normalize(), t.position, Mat3::from_diagonal(t.scale))
    } else {
        let m = scene.world_matrix(id);
        let rot = scene.rigid_rotation(id);
        (rot, m.w_axis.truncate(), Mat3::from_quat(rot.conjugate()) * Mat3::from_mat4(m))
    }
}

/// The collider we actually installed (including scale before any sub-tolerance edits).
#[derive(Clone)]
struct ColliderKey {
    shape: Shape,
    mesh: Option<MeshId>,
    /// Terrain id and sculpt version: a changed height grid rebuilds the heightfield.
    terrain: Option<(u32, u64)>,
    scale: Vec3,
    /// Scene linear transform relative to the rigid rotation, for compound shapes and parented terrain.
    basis: Option<Mat3>,
    settings: ColliderSettings,
}

/// Editing a material, filter or mass doesn't require rebuilding a mesh or a compound hull.
#[derive(Clone, Copy, PartialEq)]
struct ColliderSettings {
    mass: Option<f32>,
    friction: f32,
    bounciness: f32,
    sensor: bool,
    groups: InteractionGroups,
}

impl ColliderSettings {
    fn apply(self, c: &mut rp::Collider) {
        c.set_friction(self.friction);
        c.set_restitution(self.bounciness);
        c.set_sensor(self.sensor);
        c.set_collision_groups(self.groups);
        match self.mass {
            Some(m) => c.set_mass(m.max(1e-4)),
            None => c.set_density(1.0),
        }
    }
}

impl ColliderKey {
    fn same_geometry(&self, o: &Self) -> bool {
        // Scale comes out of a matrix decomposition: float noise (rotating parents, interpolation)
        // must not rebuild the collider every step. Only real scale changes (> 0.01 %) count.
        let basis_same = match (self.basis, o.basis) {
            (Some(a), Some(b)) => [a.x_axis, a.y_axis, a.z_axis]
                .into_iter()
                .zip([b.x_axis, b.y_axis, b.z_axis])
                .all(|(a, b)| a.distance(b) <= a.length().max(1e-3) * 1e-4),
            (None, None) => (self.scale - o.scale).abs().cmple(self.scale.abs().max(Vec3::splat(1e-3)) * 1e-4).all(),
            _ => false,
        };
        basis_same && self.shape == o.shape && self.mesh == o.mesh && self.terrain == o.terrain
    }
}

/// Body settings applied with setters when they change.
#[derive(Clone, PartialEq)]
struct BodyConfig {
    lock_rotation: bool,
    gravity_scale: f32,
    linear_damping: f32,
    angular_damping: f32,
    ccd: bool,
}

impl BodyConfig {
    fn of(b: &Body) -> Self {
        Self {
            lock_rotation: b.lock_rotation,
            gravity_scale: b.gravity_scale,
            linear_damping: b.linear_damping,
            angular_damping: b.angular_damping,
            ccd: b.ccd,
        }
    }
}

struct Entry {
    body: RigidBodyHandle,
    collider: ColliderHandle,
    kind: BodyKind,
    key: ColliderKey,
    parts: Vec<ColliderPart>,
    config: BodyConfig,
    /// World transform / velocity as last seen or written by us.
    pos: Vec3,
    rot: Quat,
    vel: Vec3,
    angvel: Vec3,
    /// The local transform `pos` / `rot` / the scale came from, for objects without a parent: an equal one needs no look.
    local: Option<Transform>,
    /// Velocity before the step (impact speeds).
    before: Vec3,
    /// Asleep at the last write-back: nothing to copy.
    slept: bool,
    /// Share of the body below a water surface at the last step (0..1).
    in_water: f32,
    /// Water volume that shares the largest submerged part (0 = dry).
    water_id: u64,
    last_teleport_frame: Option<u64>,
    warned_teleport: bool,
}

/// rapier3d-based physics backend.
pub struct RapierBackend {
    world: PhysicsWorld,
    /// In object order: what happens to bodies does not depend on a hash seed.
    entries: BTreeMap<ObjectId, Entry>,
    /// Bit of every layer name seen so far.
    layers: Vec<String>,
    /// The joints in rapier, with the description and the bodies they were made of.
    joints: BTreeMap<u64, MadeJoint>,
    /// The heights of each terrain at its last build, so a sculpt can lift the bodies the old surface held.
    terrain_heights: BTreeMap<u32, Vec<f32>>,
    /// Authored object -> internal heightfield body. Queries see/ignore the owner,
    /// even if that object has a separate ordinary body of its own.
    terrain_colliders: BTreeMap<ObjectId, ObjectId>,
    /// The last step / sync failure (a layer beyond the budget), waiting for [`PhysicsBackend::take_error`].
    error: Option<String>,
}

/// The rapier handle of one joint: an articulation or a classic impulse joint.
#[derive(Clone, Copy)]
enum JointHandle {
    Impulse(ImpulseJointHandle),
    Multibody(MultibodyJointHandle),
}

impl JointHandle {
    fn remove(self, world: &mut PhysicsWorld) {
        match self {
            Self::Impulse(handle) => {
                world.remove_impulse_joint(handle);
            }
            Self::Multibody(handle) => world.remove_multibody_joint(handle),
        }
    }
}

/// A joint as rapier has it, with the description and bodies it was built from.
struct MadeJoint {
    handle: JointHandle,
    made: Joint,
    a: RigidBodyHandle,
    b: RigidBodyHandle,
}

impl Default for RapierBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RapierBackend {
    pub fn new() -> Self {
        Self {
            world: PhysicsWorld::new(),
            entries: BTreeMap::new(),
            layers: vec!["default".into()],
            joints: BTreeMap::new(),
            terrain_heights: BTreeMap::new(),
            terrain_colliders: BTreeMap::new(),
            error: None,
        }
    }

    /// Number of simulated bodies.
    pub fn body_count(&self) -> usize {
        self.entries.len()
    }

    /// The bit of a layer. A name beyond [`MAX_LAYERS`] is an error, never an alias of the last bit.
    fn layer_bit(&mut self, name: &str) -> Result<u32, String> {
        let name = layer_name(name);
        if let Some(i) = self.layers.iter().position(|l| l == name) {
            return Ok(1 << i);
        }
        if self.layers.len() >= MAX_LAYERS {
            return Err(format!("physics: layer '{name}' would exceed the {MAX_LAYERS} collision layers"));
        }
        self.layers.push(name.to_string());
        Ok(1 << (self.layers.len() - 1))
    }

    /// Bit of every layer and the layers it collides with. Recomputed every step: 32 entries.
    fn layer_filters(&mut self, world: &World) -> Result<Vec<u32>, String> {
        let mut filters = vec![u32::MAX; MAX_LAYERS];
        for (a, b) in world.physics().ignored_layers() {
            let (a, b) = (self.layer_bit(a)?, self.layer_bit(b)?);
            filters[a.trailing_zeros() as usize] &= !b;
            filters[b.trailing_zeros() as usize] &= !a;
        }
        Ok(filters)
    }

    fn filter<'a>(&self, opts: &QueryOptions) -> QueryFilter<'a> {
        let mut filter = QueryFilter::default();
        if !opts.sensors {
            filter = filter.exclude_sensors();
        }
        if let Some(e) = opts.ignore.and_then(|id| self.entries.get(&id)) {
            filter = filter.exclude_rigid_body(e.body);
        }
        if let Some(e) = opts.ignore.and_then(|id| self.terrain_colliders.get(&id)).and_then(|body| self.entries.get(body)) {
            filter = filter.exclude_collider(e.collider);
        }
        if !opts.layers.is_empty() {
            let bit = |name: &String| self.layers.iter().position(|l| l == layer_name(name)).map_or(0, |i| 1u32 << i);
            let mask = opts.layers.iter().map(bit).fold(0, |a, b| a | b);
            filter = filter.groups(InteractionGroups::new(Group::ALL, Group::from_bits_retain(mask), InteractionTestMode::And));
        }
        filter
    }

    /// Adds, rebuilds and removes rapier joints so that they match the world's.
    fn sync_joints(&mut self, world: &mut World) {
        let gone: Vec<u64> =
            world.physics().joints().filter(|(_, j)| !world.scene.contains(j.a) || !world.scene.contains(j.b)).map(|(id, _)| id).collect();
        for id in gone {
            world.physics_mut().remove_joint(id);
        }
        let stale: Vec<u64> = self
            .joints
            .iter()
            .filter(|(id, made)| {
                let same = world.physics().joint(**id).is_some_and(|j| j == &made.made);
                let body = |o: ObjectId| self.entries.get(&o).map(|e| e.body);
                !same || body(made.made.a) != Some(made.a) || body(made.made.b) != Some(made.b)
            })
            .map(|(id, _)| *id)
            .collect();
        // A rope is one articulation: remove its joints leaf first, so every removal shortens the chain instead of
        // splitting a subtree into its own multibody.
        for id in stale.into_iter().rev() {
            if let Some(made) = self.joints.remove(&id) {
                made.handle.remove(&mut self.world);
            }
        }
        // Built only when a compliant joint is inserted or re-framed. Existing cables and
        // ordinary rigid chains do not need an extra lookup or allocation on a steady step.
        let mut spans = None;
        for (id, j) in world.physics().joints() {
            if self.joints.contains_key(&id) {
                continue;
            }
            // Bodies that do not exist (yet): the joint waits.
            let (Some(a), Some(b)) = (self.entries.get(&j.a).map(|e| e.body), self.entries.get(&j.b).map(|e| e.body)) else { continue };
            let spring = j.softness.filter(|&s| s > 0.0 && matches!(j.kind, JointKind::Ball)).and_then(|s| {
                spans
                    .get_or_insert_with(|| world.physics().ropes().flat_map(|(_, r)| r.segment_joints()).collect::<BTreeMap<_, _>>())
                    .get(&id)
                    .map(|&span| CableSpring::new(span, s))
            });
            let mut generic = if let Some(spring) = spring {
                spring.joint(j)
            } else {
                let mut generic = rapier_joint(j);
                if let Some(softness) = j.softness {
                    generic.softness = joint_softness(softness);
                }
                generic
            };
            // Rapier accepts a non-dynamic child on insertion but asserts in forward kinematics.
            // Re-evaluate the live body kind on rebuild. Coupled distance axes (rope/spring)
            // and softened locked axes without a cable's extra degree of freedom need impulse joints.
            let articulated = j.multibody
                && self.world.bodies[b].is_dynamic()
                && !matches!(j.kind, JointKind::Rope { .. } | JointKind::Spring { .. })
                && (spring.is_some() || j.softness.unwrap_or_default() <= 0.0);
            let handle = if articulated && let Some(handle) = self.world.insert_multibody_joint(a, b, generic) {
                if let Some((multibody, index)) = self.world.multibody_joints.get_mut(handle) {
                    multibody.set_self_contacts_enabled(false);
                    if let Some(spring) = spring
                        && let Some(link) = multibody.link_mut(index)
                    {
                        // X is the only free linear degree of freedom and hence the first coordinate.
                        // Rapier integrates the spring and its damping implicitly, even on a long cable.
                        link.joint.set_spring(0, spring.stiffness, 0.0);
                        let axis = link.assembly_id();
                        multibody.damping_mut()[axis] = spring.damping;
                    }
                }
                JointHandle::Multibody(handle)
            } else {
                // A fixed far attachment or a body already belonging to another articulation.
                if let Some(spring) = spring {
                    generic.set_motor_position(JointAxis::LinX, 0.0, spring.stiffness, spring.damping);
                    generic.set_motor_model(JointAxis::LinX, rp::MotorModel::ForceBased);
                }
                JointHandle::Impulse(self.world.insert_impulse_joint(a, b, generic))
            };
            self.world.wake_up(a, true);
            self.world.wake_up(b, true);
            self.joints.insert(id, MadeJoint { handle, made: *j, a, b });
        }
    }

    fn remove(&mut self, id: ObjectId) {
        if let Some(e) = self.entries.remove(&id) {
            if let Some((terrain, _)) = e.key.terrain {
                self.terrain_heights.remove(&terrain);
                if let Some(owner) = self.object_of(e.collider) {
                    self.terrain_colliders.remove(&owner);
                }
            }
            self.world.remove_body(e.body);
        }
    }

    /// Drops every rapier joint that ends at one of the sorted `objects`, leaf first. Rapier tears an articulation down itself
    /// when a body in it goes, walking the chain; removing the joints here keeps that walk short and ordered.
    fn drop_joints_of(&mut self, objects: &[ObjectId]) {
        if objects.is_empty() || self.joints.is_empty() {
            return;
        }
        let ids: Vec<u64> = self
            .joints
            .iter()
            .filter(|(_, made)| objects.binary_search(&made.made.a).is_ok() || objects.binary_search(&made.made.b).is_ok())
            .map(|(id, _)| *id)
            .collect();
        for id in ids.into_iter().rev() {
            if let Some(made) = self.joints.remove(&id) {
                made.handle.remove(&mut self.world);
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // the eight inputs are the rapier body description; a one-use struct would only move the list
    fn create(&mut self, world: &World, id: ObjectId, o: &Object, body: &Body, pos: Vec3, rot: Quat, key: ColliderKey) {
        let builder = match body.kind {
            BodyKind::Dynamic => RigidBodyBuilder::dynamic(),
            BodyKind::Static => RigidBodyBuilder::fixed(),
            BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
        };
        let mut builder = builder
            .pose(pose(pos, rot))
            .linvel(rv(body.velocity))
            .angvel(rv(body.angular_velocity))
            .gravity_scale(body.gravity_scale)
            .linear_damping(body.linear_damping)
            .angular_damping(body.angular_damping)
            .ccd_enabled(body.ccd)
            .user_data(id.to_bits() as u128);
        if body.lock_rotation {
            builder = builder.lock_rotations();
        }
        let collider = make_collider(world, id, o, body, &key);
        let (bh, ch) = self.world.insert(builder, collider);
        self.entries.insert(
            id,
            Entry {
                body: bh,
                collider: ch,
                kind: body.kind,
                key,
                parts: body.colliders.clone(),
                config: BodyConfig::of(body),
                pos,
                rot,
                vel: body.velocity,
                angvel: body.angular_velocity,
                local: None,
                before: Vec3::ZERO,
                slept: false,
                in_water: 0.0,
                water_id: 0,
                last_teleport_frame: None,
                warned_teleport: false,
            },
        );
        if let Some(tid) = o.terrain()
            && let Some(terrain) = world.terrains.get(tid)
        {
            self.terrain_heights.insert(tid.0, terrain.heights().to_vec());
            if let Some(owner) = o.parent().filter(|&p| world.terrain_for_object(p) == Some(tid)) {
                self.terrain_colliders.insert(owner, id);
            }
        }
    }

    /// Lifts the dynamic bodies the old terrain surface held to the new one. A heightfield is a surface with no
    /// inside: a body left below it gets no contact and falls through, so a raise has to move the bodies it overtakes.
    /// Only bodies at or above the old surface and below the new one move; one already above the new surface (in the
    /// air, on a platform) keeps its height.
    fn lift_bodies_on_raised_terrain(
        &self,
        scene: &mut Scene,
        old: &[f32],
        terrain: &spark_core::Terrain,
        lifted: &mut BTreeSet<ObjectId>,
    ) {
        if old.len() != terrain.heights().len() {
            return;
        }
        let size = terrain.size();
        let Some(collider) = terrain.collider_object() else { return };
        let frame = scene.world_matrix(collider);
        if frame.determinant() == 0.0 {
            return;
        }
        let inverse = frame.inverse();
        // The script may have moved a body or its parent since the last step. Snapshot the scene
        // positions before touching any transform; a dynamic child must not inherit the same lift twice.
        let mut targets = Vec::new();
        let mut raised = false;
        for (&id, e) in self.entries.iter() {
            if e.kind != BodyKind::Dynamic || scene[id].body.as_ref().is_none_or(|b| b.kind != BodyKind::Dynamic) {
                continue;
            }
            let mut target = scene.world_position(id);
            let mut lift = false;
            let local = inverse.transform_point3(target);
            if local.x.abs() <= size.x * 0.5 && local.z.abs() <= size.y * 0.5 {
                let before = terrain_height_at(old, size.x, size.y, terrain.resolution(), local.x, local.z);
                let after = terrain.height(local.x, local.z);
                if after > before + EPS && local.y >= before - 0.05 && local.y < after {
                    target += frame.transform_vector3(Vec3::Y * (after - before));
                    lift = true;
                    raised = true;
                    lifted.insert(id);
                }
            }
            let parent = scene[id].parent();
            if lift || parent.is_some() {
                let depth = std::iter::successors(parent, |&p| scene[p].parent()).count();
                targets.push((depth, id, target));
            }
        }
        if !raised {
            return;
        }
        targets.sort_unstable_by_key(|&(depth, id, _)| (depth, id));
        for (_, id, target) in targets {
            let local = if let Some(p) = scene[id].parent() {
                if scene.world_position(id).distance(target) <= EPS {
                    continue;
                }
                let parent = scene.world_matrix(p);
                if parent.determinant() == 0.0 {
                    continue;
                }
                parent.inverse().transform_point3(target)
            } else {
                target
            };
            if local.is_finite() {
                scene[id].transform.position = local;
            }
        }
    }

    /// Brings rapier in line with the scene (creates / removes / updates bodies; applies impulses when a step follows).
    fn sync_bodies(&mut self, world: &mut World, step: bool) -> Result<(), String> {
        let ids: Vec<_> = world.scene.body_objects().filter_map(|(id, o)| o.body.as_ref().map(|b| (id, b.kind))).collect();
        // A kind change replaces the body too. Retire the entire sorted batch together:
        // scan the joint graph once, leaf first, instead of once for each changed body.
        let mut live_kind = live_body_cursor(ids.iter().copied());
        let retired: Vec<_> = self.entries.iter().filter_map(|(id, e)| (live_kind(id) != Some(e.kind)).then_some(*id)).collect();
        self.drop_joints_of(&retired);
        for id in retired {
            self.remove(id);
        }
        let filters = self.layer_filters(world)?;

        // Apply sculpted terrain before syncing *any* body: a child or collider can precede
        // the terrain in object order. The normal pose sync then preserves velocities and joints.
        let mut lifted = BTreeSet::new();
        for (tid, terrain) in world.terrains.iter() {
            let Some(id) = terrain.collider_object() else { continue };
            if let Some((old_id, version)) = self.entries.get(&id).and_then(|e| e.key.terrain)
                && old_id == tid.0
                && version != terrain.version()
            {
                if let Some(old) = self.terrain_heights.get(&tid.0) {
                    self.lift_bodies_on_raised_terrain(&mut world.scene, old, terrain, &mut lifted);
                }
                self.terrain_heights.insert(tid.0, terrain.heights().to_vec());
            }
        }
        for &(id, _) in &ids {
            let o = &world.scene[id];
            let local = o.parent().is_none().then_some(o.transform);
            let body = o.body.as_ref().expect("filtered");
            let (scale, rot, pos, basis) = if !body.colliders.is_empty() || (o.terrain().is_some() && o.parent().is_some()) {
                let (rot, pos, basis) = compound_frame(&world.scene, id, local);
                if o.terrain().is_some() && (!basis.is_finite() || basis.determinant() == 0.0) {
                    return Err(format!(
                        "terrain on '{}': heightfield requires finite, non-zero world scale",
                        world.scene[o.parent().unwrap_or(id)].name
                    ));
                }
                (Vec3::ONE, rot, pos, Some(basis))
            } else {
                let (scale, rot, pos) = match self.entries.get(&id) {
                    // Nobody moved it: the numbers are the ones of the last step.
                    Some(e) if e.key.basis.is_none() && local.is_some() && e.local == local => (e.key.scale, e.rot, e.pos),
                    _ => world.scene.world_parts(id),
                };
                (scale, rot, pos, None)
            };
            let layer = &body.layer;
            let bit = self.layer_bit(layer)?;
            // Keep the previous scale when it only differs by float noise.
            let scale = match self.entries.get(&id) {
                Some(e) if basis.is_none() && (e.key.scale - scale).abs().cmple(e.key.scale.abs().max(Vec3::splat(1e-3)) * 1e-4).all() => {
                    e.key.scale
                }
                _ => scale,
            };
            let terrain = o.terrain().and_then(|id| world.terrains.version(id).map(|version| (id.0, version)));
            let key = ColliderKey {
                shape: if basis.is_some() { Shape::Auto } else { body.shape },
                mesh: if basis.is_none() && body.shape == Shape::Auto { o.mesh } else { None },
                terrain,
                scale,
                basis,
                settings: ColliderSettings {
                    mass: body.mass,
                    friction: body.friction,
                    bounciness: body.bounciness,
                    sensor: body.sensor,
                    groups: InteractionGroups::new(
                        Group::from_bits_retain(bit),
                        Group::from_bits_retain(filters[bit.trailing_zeros() as usize]),
                        InteractionTestMode::And,
                    ),
                },
            };
            if let Some(e) = self.entries.get_mut(&id) {
                let geometry_changed = !e.key.same_geometry(&key) || e.parts != body.colliders;
                if geometry_changed || e.key.settings != key.settings {
                    // Keep the collider handle. Removing it would lose the old pair's stop event
                    // and report another start for a contact that never actually ended.
                    let (bodies, colliders) = (&mut self.world.bodies, &mut self.world.colliders);
                    let mass_changed = e.key.settings.mass != key.settings.mass;
                    if geometry_changed {
                        // Reattachment also refreshes Rapier's CCD extent for the new geometry.
                        let next = make_collider(world, id, o, body, &key);
                        colliders.set_parent(e.collider, None, bodies);
                        colliders[e.collider].copy_from(&next);
                        colliders.set_parent(e.collider, Some(e.body), bodies);
                        let c = &mut colliders[e.collider];
                        let offset = *next.position();
                        c.set_position_wrt_parent(offset);
                        c.set_position(*bodies[e.body].position() * offset);
                        e.key = key;
                        e.parts.clone_from(&body.colliders);
                    } else {
                        // The shape is shared. copy_from also invalidates cached contacts, which
                        // Rapier's friction/restitution setters alone don't do.
                        let mut next = colliders[e.collider].clone();
                        key.settings.apply(&mut next);
                        colliders[e.collider].copy_from(&next);
                        e.key.settings = key.settings;
                    }
                    if geometry_changed || mass_changed {
                        // Rapier defers the mass refresh until its pipeline runs. Queries,
                        // impulses and vehicles run first.
                        bodies[e.body].recompute_mass_properties_from_colliders(colliders);
                    }
                    // A changed collider (another layer, another shape) must be noticed by what lies on it.
                    self.world.wake_up(e.body, true);
                }
                let rb = &mut self.world.bodies[e.body];
                let config = BodyConfig::of(body);
                if e.config != config {
                    rb.lock_rotations(config.lock_rotation, true);
                    rb.set_gravity_scale(config.gravity_scale, true);
                    rb.set_linear_damping(config.linear_damping);
                    rb.set_angular_damping(config.angular_damping);
                    rb.enable_ccd(config.ccd);
                    e.config = config;
                }
                let moved = pos.distance(sv(rb.translation())) > EPS || turned(rot, sq(*rb.rotation()));
                if body.kind == BodyKind::Dynamic && pos.distance(sv(rb.translation())) > EPS && !o.is_transient() && !lifted.contains(&id)
                {
                    let frame = world.time.frame;
                    if !e.warned_teleport && e.last_teleport_frame.is_some_and(|last| frame > last && frame - last == 1) {
                        log::warn!(
                            "physics: dynamic object '{}' is being teleported on consecutive frames; use velocity or forces for collision-aware motion",
                            o.name
                        );
                        e.warned_teleport = true;
                    }
                    e.last_teleport_frame = Some(frame);
                }
                match body.kind {
                    BodyKind::Kinematic => rb.set_next_kinematic_position(pose(pos, rot)),
                    _ if moved => rb.set_position(pose(pos, rot), true),
                    _ => {}
                }
                if body.kind == BodyKind::Dynamic {
                    if body.velocity.distance(e.vel) > EPS {
                        rb.set_linvel(rv(body.velocity), true);
                    }
                    if body.angular_velocity.distance(e.angvel) > EPS {
                        rb.set_angvel(rv(body.angular_velocity), true);
                    }
                }
            } else {
                self.create(world, id, o, body, pos, rot, key);
            }

            // One-shot impulses / forces.
            let e = self.entries.get_mut(&id).expect("made above");
            if !step {
                continue;
            }
            let rb = &mut self.world.bodies[e.body];
            if body.kind == BodyKind::Dynamic {
                rb.reset_forces(false);
                // `reset_forces` clears only the linear force; buoyancy adds a torque at a point, and a torque that is
                // not cleared would keep spinning the body.
                rb.reset_torques(false);
                if body.impulse != Vec3::ZERO {
                    rb.apply_impulse(rv(body.impulse), true);
                }
                if body.torque_impulse != Vec3::ZERO {
                    rb.apply_torque_impulse(rv(body.torque_impulse), true);
                }
                if body.force != Vec3::ZERO {
                    rb.add_force(rv(body.force), true);
                }
            }
            let used = body.impulse != Vec3::ZERO || body.torque_impulse != Vec3::ZERO || body.force != Vec3::ZERO;
            if used && let Some(b) = world.scene.get_mut(id).and_then(|o| o.body.as_mut()) {
                b.impulse = Vec3::ZERO;
                b.torque_impulse = Vec3::ZERO;
                b.force = Vec3::ZERO;
            }
        }
        Ok(())
    }

    /// Copies simulated transforms and velocities back into the scene.
    fn write_back(&mut self, world: &mut World) {
        let mut parented = Vec::new();
        for (&id, e) in self.entries.iter_mut() {
            // A static body is where the scene put it.
            if e.kind == BodyKind::Static {
                continue;
            }
            let rb = &self.world.bodies[e.body];
            let parent = world.scene[id].parent();
            if e.kind == BodyKind::Dynamic
                && let Some(p) = parent
            {
                // Apply dynamic parents before their children, regardless of the order they were spawned in.
                let mut depth = 1;
                let mut ancestor = world.scene[p].parent();
                while let Some(a) = ancestor {
                    depth += 1;
                    ancestor = world.scene[a].parent();
                }
                parented.push((depth, id, p));
                continue;
            }
            Self::write_body(world, id, e, rb, parent);
        }
        parented.sort_unstable();
        for (_, id, p) in parented {
            let e = self.entries.get_mut(&id).expect("still in the world");
            Self::write_body(world, id, e, &self.world.bodies[e.body], Some(p));
        }
    }

    fn write_body(world: &mut World, id: ObjectId, e: &mut Entry, rb: &rp::RigidBody, parent: Option<ObjectId>) {
        let sleeping = rb.is_sleeping();
        if parent.is_none() && e.kind == BodyKind::Dynamic && sleeping && e.slept {
            return;
        }
        e.slept = sleeping;
        let (vel, angvel) = (sv(rb.linvel()), sv(rb.angvel()));
        if e.kind == BodyKind::Dynamic {
            let (pos, rot) = (sv(rb.translation()), sq(*rb.rotation()));
            let (lpos, lrot) = match parent {
                None => (pos, rot),
                Some(p) if e.key.basis.is_some() => {
                    let pos = world.scene.world_matrix(p).inverse().transform_point3(pos);
                    (pos, (world.scene.rigid_rotation(p).conjugate() * rot).normalize())
                }
                Some(p) => {
                    let m = world.scene.world_matrix(p).inverse() * spark_core::Mat4::from_rotation_translation(rot, pos);
                    let (_, r, t) = m.to_scale_rotation_translation();
                    (t, r.normalize())
                }
            };
            // Below a parent scaled to nothing there is no local place to write.
            if lpos.is_finite() && lrot.is_finite() {
                let t = &mut world.scene[id].transform;
                t.position = lpos;
                t.rotation = lrot;
            }
        }
        if e.key.basis.is_none() {
            let (_, rot, pos) = world.scene.world_parts(id);
            e.local = parent.is_none().then_some(world.scene[id].transform);
            e.pos = pos;
            e.rot = rot;
        }
        e.vel = vel;
        e.angvel = angvel;
        if let Some(b) = world.scene[id].body.as_mut() {
            b.velocity = vel;
            b.angular_velocity = angvel;
            b.in_water = e.in_water;
        }
    }

    fn object_of(&self, collider: ColliderHandle) -> Option<ObjectId> {
        self.world.colliders.get(collider).map(|c| ObjectId::from_bits(c.user_data as u64))
    }

    /// On a vertical ray Parry tests one heightfield cell. Normalising a world coordinate to
    /// that cell in f32 can round it *past* the edge and pick the adjacent triangle pair. Keep
    /// the original ray and the same filtered BVH candidates, including nearer ordinary bodies.
    fn vertical_hits(&self, ray: Ray, max: f32, opts: &QueryOptions, mut visit: impl FnMut(RayHit)) {
        if max.is_nan() || max < 0.0 {
            return;
        }
        let mut end = ray.origin;
        end.y = (ray.origin.y + ray.dir.y * max).clamp(f32::MIN, f32::MAX);
        let bounds = rapier3d::parry::bounding_volume::Aabb::new(ray.origin.min(end), ray.origin.max(end));
        let queries = self.world.query_pipeline_with_filter(self.filter(opts));
        for (_, co) in queries.intersect_aabb_conservative(bounds) {
            let shape = co.shape();
            let position = co.position();
            let (distance, normal) = if let Some(hit) = shape.cast_ray_and_get_normal(position, &ray, max, true) {
                (hit.time_of_impact, hit.normal)
            } else if let Some(field) = shape.as_heightfield()
                && let Some((distance, normal)) = terrain_edge_hit(field, ray.inverse_transform_by(position), max)
            {
                (distance, position.rotation * normal)
            } else {
                continue;
            };
            visit(RayHit {
                object: ObjectId::from_bits(co.user_data as u64),
                point: sv(ray.point_at(distance)),
                normal: sv(normal),
                distance,
            });
        }
    }

    fn speed_between(&self, a: ColliderHandle, b: ColliderHandle) -> f32 {
        let vel = |h: ColliderHandle| {
            self.world
                .colliders
                .get(h)
                .and_then(|c| c.parent())
                .and_then(|p| self.world.bodies.get(p))
                // Terrain reports its authored owner to scripts, not the helper
                // body. Resolve the actual participant, never a post-solver speed.
                .and_then(|rb| self.entries.get(&ObjectId::from_bits(rb.user_data as u64)))
                .map_or(Vec3::ZERO, |e| e.before)
        };
        (vel(a) - vel(b)).length()
    }

    /// Buoyancy, drag and flow of every dynamic body that overlaps a water volume, applied before the solver runs.
    fn apply_water(&mut self, world: &mut World, dt: f32) {
        let time = world.physics().water_time();
        let gravity = world.physics().gravity;
        // Volumes are copied once: the loop below needs the scene and the bodies at the same time.
        let waters: Vec<(u64, Water)> = world.physics().waters().map(|(id, w)| (id, *w)).collect();
        let mut events = Vec::new();
        // Almost every step has no water at all: only bodies that were wet need a look, to report that they are dry.
        if waters.is_empty() {
            for (&id, entry) in self.entries.iter_mut() {
                if entry.in_water > WATER_DRY_EPSILON {
                    events.push(WaterEvent { object: id, water: entry.water_id, entered: false });
                    entry.in_water = 0.0;
                    entry.water_id = 0;
                }
            }
            for event in events {
                world.physics_mut().push_water_event(event);
            }
            return;
        }
        for (&id, entry) in self.entries.iter_mut() {
            if entry.kind != BodyKind::Dynamic || world.scene.get(id).and_then(|o| o.body.as_ref()).is_none_or(|b| b.sensor) {
                continue;
            }
            // Most bodies are nowhere near water: one AABB test against each volume skips the sampling, the
            // allocations and the per-sample search for them (1000 crates on land beside one pond did all of it).
            if !near_water(&self.world, entry.body, &waters) {
                if entry.in_water > WATER_DRY_EPSILON {
                    events.push(WaterEvent { object: id, water: entry.water_id, entered: false });
                }
                entry.in_water = 0.0;
                entry.water_id = 0;
                continue;
            }
            let samples = if entry.parts.is_empty() {
                single_shape_samples(&self.world, entry.collider)
            } else {
                compound_samples(&world.scene, id, &entry.parts)
            };
            if samples.is_empty() {
                if entry.in_water > WATER_DRY_EPSILON {
                    events.push(WaterEvent { object: id, water: entry.water_id, entered: false });
                }
                entry.in_water = 0.0;
                entry.water_id = 0;
                continue;
            }
            let (mut total, mut submerged) = (0.0, 0.0);
            let (mut flow, mut drag, mut angular) = (Vec3::ZERO, 0.0, 0.0);
            let mut forces = Vec::new();
            // Displaced share per volume, so the event names the volume that holds the body, not the first one seen.
            let mut shares = vec![0.0f32; waters.len()];
            for sample in &samples {
                total += sample.cell_volume;
                let half_height = sample.cell_height * 0.5;
                let Some((i, surface)) = water_at(&waters, sample.point, half_height, time) else { continue };
                // A cell the surface crosses displaces only the part below the surface, so buoyancy is smooth instead
                // of jumping by a whole cell when the body rises by one sample.
                let wet = ((surface - (sample.point.y - half_height)) / sample.cell_height).clamp(0.0, 1.0);
                if wet <= 0.0 {
                    continue;
                }
                let displaced = sample.cell_volume * wet;
                let (_, water) = &waters[i];
                shares[i] += displaced;
                forces.push((-gravity * (water.density * displaced), sample.point));
                submerged += displaced;
                flow += water.flow * displaced;
                drag += water.drag * displaced;
                angular += water.angular_drag * displaced;
            }
            // Ties keep the earlier volume: the order of the map, not a hash seed, decides.
            let water_id = shares.iter().enumerate().fold((0, 0.0f32), |best, (i, &share)| if share > best.1 { (i, share) } else { best });
            let water_id = if water_id.1 > 0.0 { waters[water_id.0].0 } else { 0 };
            let fraction = if total > 0.0 { (submerged / total).clamp(0.0, 1.0) } else { 0.0 };
            if fraction > WATER_DRY_EPSILON && submerged > 0.0 {
                let inv = 1.0 / submerged;
                let flow = flow * inv;
                // `drag` is a rate (1/s): how quickly the body is pulled towards the flow, not a force per displaced
                // cubic meter. Scaling it by the submerged share leaves a light body that just touches the surface
                // with almost no damping, so it bobs forever; being wet means the water drags it at that rate.
                let linear = 1.0 - (-(drag * inv) * dt).exp();
                let spin = (-(angular * inv) * dt).exp();
                let rb = &mut self.world.bodies[entry.body];
                for (force, point) in forces {
                    rb.add_force_at_point(rv(force), rv(point), true);
                }
                let velocity = sv(rb.linvel());
                rb.set_linvel(rv(velocity + (flow - velocity) * linear), true);
                let angular_velocity = sv(rb.angvel());
                rb.set_angvel(rv(angular_velocity * spin), true);
            }
            let was_wet = entry.in_water > WATER_DRY_EPSILON;
            let is_wet = fraction > WATER_DRY_EPSILON;
            if was_wet != is_wet {
                events.push(WaterEvent { object: id, water: if is_wet { water_id } else { entry.water_id }, entered: is_wet });
            }
            entry.in_water = fraction;
            entry.water_id = if is_wet { water_id } else { 0 };
        }
        for event in events {
            world.physics_mut().push_water_event(event);
        }
    }

    /// Finish applying impulses and sample the velocities used by contact callbacks.
    fn prepare_motion(&mut self, world: &mut World, dt: f32) {
        // Rapier and the scene are disjoint. Borrow only the actual cars mutably: no per-step
        // clone of wheel buffers, gearbox ratios or torque curves, and no dirtied non-vehicle bodies.
        let inv_dt = self.world.integration_parameters.inv_dt();
        for (&id, entry) in &mut self.entries {
            if world.scene.get(id).is_some_and(|o| o.vehicle.is_some())
                && let Some(car) = world.scene[id].vehicle.as_mut()
            {
                vehicle::drive(&mut self.world, entry.body, car, dt);
            }
            // The scene still holds last tick's velocity. Read this tick's impulse
            // response before contacts can cancel it. A position-driven body's
            // velocity comes from the current target, including an offset centre of mass.
            entry.before = match entry.kind {
                BodyKind::Static => Vec3::ZERO,
                BodyKind::Dynamic => sv(self.world.bodies[entry.body].linvel()),
                BodyKind::Kinematic => {
                    let rb = &self.world.bodies[entry.body];
                    let centre = rb.local_center_of_mass();
                    sv(*rb.next_position() * centre - *rb.position() * centre) * inv_dt
                }
            };
        }
    }
}

impl PhysicsBackend for RapierBackend {
    fn step(&mut self, world: &mut World, dt: f32) {
        self.world.gravity = rv(world.physics().gravity);
        self.world.integration_parameters.dt = dt;
        // Rapier 0.36 counts `num_solver_iterations` as substeps per step (default four), and it freezes the external
        // forces at the start of the step before integrating positions per substep. For a stiff force field like
        // buoyancy that scheme adds energy every step: a floating body bobs harder instead of settling. Four substeps
        // keep a rope together, so a world with a rope pays for them; a world with only joints or water runs one
        // substep, which is plain symplectic Euler for the force fields and the inelastic joint assembly both want.
        let ropes = world.physics().ropes().next().is_some();
        let joints = world.physics().joints().next().is_some();
        let water = world.physics().waters().next().is_some();
        self.world.integration_parameters.num_solver_iterations = if ropes {
            DEFAULT_SOLVER_ITERATIONS
        } else if joints || water {
            1
        } else {
            DEFAULT_SOLVER_ITERATIONS
        };
        // (Relative speeds of impacts are the ones before the solver resolves them: `Entry::before`.)
        if let Err(e) = self.sync_bodies(world, true) {
            self.error = Some(e);
            return;
        }
        self.sync_joints(world);
        // A body moved by hand has a new pose already; its collider still has the old one until the pipeline runs.
        // Buoyancy samples the colliders it built, so it would float at the place the body left.
        self.world.bodies.propagate_modified_body_positions_to_colliders(&mut self.world.colliders);

        self.apply_water(world, dt);
        self.prepare_motion(world, dt);

        let (collision_send, collision_recv) = mpsc::channel();
        let (force_send, _force_recv) = mpsc::channel();
        let (tear_send, _tear_recv) = mpsc::channel();
        let collector = ChannelEventCollector::new(collision_send, force_send, tear_send);
        self.world.step_with_events(&(), &collector);
        self.write_back(world);

        while let Ok(event) = collision_recv.try_recv() {
            let (h1, h2, started) = match event {
                CollisionEvent::Started(a, b, _) => (a, b, true),
                CollisionEvent::Stopped(a, b, _) => (a, b, false),
            };
            let (Some(a), Some(b)) = (self.object_of(h1), self.object_of(h2)) else { continue };
            if a == b || !world.scene.contains(a) || !world.scene.contains(b) {
                continue;
            }
            let speed = if started { self.speed_between(h1, h2) } else { 0.0 };
            world.physics_mut().push_event(Collision { a, b, started, sensor: event.sensor(), speed });
        }
    }

    fn sync(&mut self, world: &mut World) {
        if let Err(e) = self.sync_bodies(world, false) {
            self.error = Some(e);
            return;
        }
        // What a step does for its queries, without the step.
        self.world.bodies.propagate_modified_body_positions_to_colliders(&mut self.world.colliders);
        for e in self.entries.values() {
            if let Some(c) = self.world.colliders.get(e.collider) {
                self.world.broad_phase.set_aabb(&self.world.integration_parameters, e.collider, c.compute_aabb());
            }
        }
    }

    fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    fn raycast(&self, origin: Vec3, dir: Vec3, max_distance: f32, ignore: Option<ObjectId>) -> Option<RayHit> {
        self.raycast_with(origin, dir, max_distance, &QueryOptions { ignore, ..QueryOptions::default() })
    }

    fn raycast_with(&self, origin: Vec3, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Option<RayHit> {
        let dir = dir.normalize_or_zero();
        if dir == Vec3::ZERO {
            return None;
        }
        let ray = Ray::new(rv(origin), rv(dir));
        if !self.terrain_heights.is_empty() && dir.x == 0.0 && dir.z == 0.0 {
            let mut first: Option<RayHit> = None;
            self.vertical_hits(ray, max_distance, opts, |hit| {
                if first.as_ref().is_none_or(|old| (hit.distance, hit.object) < (old.distance, old.object)) {
                    first = Some(hit);
                }
            });
            return first;
        }
        let (h, hit) = self.world.cast_ray_and_get_normal(&ray, max_distance, true, self.filter(opts))?;
        let object = self.object_of(h)?;
        Some(RayHit { object, point: origin + dir * hit.time_of_impact, normal: sv(hit.normal), distance: hit.time_of_impact })
    }

    fn raycast_all(&self, origin: Vec3, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Vec<RayHit> {
        let dir = dir.normalize_or_zero();
        if dir == Vec3::ZERO {
            return Vec::new();
        }
        let ray = Ray::new(rv(origin), rv(dir));
        let mut hits: Vec<RayHit> = if !self.terrain_heights.is_empty() && dir.x == 0.0 && dir.z == 0.0 {
            let mut hits = Vec::new();
            self.vertical_hits(ray, max_distance, opts, |hit| hits.push(hit));
            hits
        } else {
            self.world
                .intersect_ray(ray, max_distance, true, self.filter(opts))
                .filter_map(|(h, _, hit)| {
                    let object = self.object_of(h)?;
                    Some(RayHit { object, point: origin + dir * hit.time_of_impact, normal: sv(hit.normal), distance: hit.time_of_impact })
                })
                .collect()
        };
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance).then(a.object.cmp(&b.object)));
        hits
    }

    fn overlap(&self, shape: Shape, position: Vec3, rotation: Quat, opts: &QueryOptions) -> Vec<ObjectId> {
        let shape = query_shape(shape);
        let mut out: Vec<ObjectId> = self
            .world
            .intersect_shape(pose(position, rotation), &*shape, self.filter(opts))
            .filter_map(|(h, _)| self.object_of(h))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn sweep(&self, shape: Shape, from: Vec3, rotation: Quat, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Option<RayHit> {
        let dir = dir.normalize_or_zero();
        if dir == Vec3::ZERO {
            return None;
        }
        let shape = query_shape(shape);
        let options = rapier3d::parry::query::ShapeCastOptions { max_time_of_impact: max_distance, ..Default::default() };
        let (h, hit) = self.world.cast_shape(&pose(from, rotation), rv(dir), &*shape, options, self.filter(opts))?;
        let object = self.object_of(h)?;
        // The contact point and normal of the hit collider are in world space.
        Some(RayHit { object, point: sv(hit.witness1), normal: sv(hit.normal1), distance: hit.time_of_impact })
    }

    fn clear(&mut self) {
        self.world = PhysicsWorld::new();
        self.layers = vec!["default".into()];
        self.joints.clear();
        self.error = None;
        self.entries.clear();
        self.terrain_heights.clear();
        self.terrain_colliders.clear();
    }

    fn move_character(&self, id: ObjectId, position: Vec3, rotation: Quat, desired: Vec3, dt: f32) -> Option<CharacterMove> {
        self.move_character_configured(id, position, rotation, desired, dt, &spark_core::physics::CharacterConfig::default())
    }

    fn move_character_configured(
        &self,
        id: ObjectId,
        position: Vec3,
        rotation: Quat,
        desired: Vec3,
        dt: f32,
        options: &spark_core::physics::CharacterConfig,
    ) -> Option<CharacterMove> {
        let e = self.entries.get(&id)?;
        let collider = self.world.colliders.get(e.collider)?;
        let mut at = pose(position, rotation);
        if let Some(offset) = collider.position_wrt_parent() {
            at *= *offset;
        }
        // What the body does not collide with does not stop it either.
        let filter = QueryFilter::default().exclude_sensors().exclude_rigid_body(e.body).groups(collider.collision_groups());
        let queries = self.world.query_pipeline_with_filter(filter);
        let controller = KinematicCharacterController {
            up: rv(if options.up.is_finite() && options.up.length_squared() > 1e-8 { options.up.normalize() } else { Vec3::Y }),
            autostep: (options.step_height > 0.0).then(|| CharacterAutostep {
                max_height: CharacterLength::Absolute(options.step_height),
                min_width: CharacterLength::Absolute(options.step_width.max(0.001)),
                include_dynamic_bodies: options.include_dynamic,
            }),
            snap_to_ground: (options.snap > 0.0).then_some(CharacterLength::Absolute(options.snap)),
            max_slope_climb_angle: options.max_slope.clamp(0.0, std::f32::consts::FRAC_PI_2),
            min_slope_slide_angle: options.slide_slope.clamp(0.0, std::f32::consts::FRAC_PI_2),
            slide: options.slide,
            ..Default::default()
        };
        // A crouching character sweeps a shorter capsule than the body's collider.
        let custom = match (options.radius, options.height) {
            (Some(radius), Some(height)) => Some(SharedShape::capsule_y((height * 0.5 - radius).max(0.0), radius)),
            _ => None,
        };
        let shape: &dyn rapier3d::parry::shape::Shape = match &custom {
            Some(shape) => &**shape,
            None => collider.shape(),
        };
        // Rapier's platform carry comes from the kinematic body's velocity of the previous step, which can be stale
        // on the frame a platform starts moving. A controller that adds the platform shift to `desired` itself turns
        // it off; a zero step leaves the tangent carry at zero.
        let friction_dt = if options.platform_carry { dt } else { 0.0 };
        let m = controller.move_shape(friction_dt, &queries, shape, &at, rv(desired), |_| {});
        Some(CharacterMove { translation: sv(m.translation), grounded: m.grounded })
    }

    fn body_mass(&self, id: ObjectId) -> Option<f32> {
        let e = self.entries.get(&id)?;
        let body = self.world.bodies.get(e.body)?;
        Some(body.mass())
    }
}

/// A different rotation, beyond float noise. Compared by component: the angle between two (nearly) equal `f32`
/// quaternions comes out of `acos` as up to 1e-3, which would wake sleeping bodies every step.
fn turned(a: Quat, b: Quat) -> bool {
    !(a.abs_diff_eq(b, EPS) || a.abs_diff_eq(-b, EPS))
}

/// The shape of a query (`Auto` = a unit ball).
fn query_shape(shape: Shape) -> SharedShape {
    match shape {
        Shape::Box { size } => {
            let h = (size * 0.5).max(Vec3::splat(0.0005));
            SharedShape::cuboid(h.x, h.y, h.z)
        }
        Shape::Sphere { radius } => SharedShape::ball(radius),
        Shape::Capsule { radius, height } => SharedShape::capsule_y((height * 0.5 - radius).max(0.0), radius),
        Shape::Cylinder { radius, height } => SharedShape::cylinder(height * 0.5, radius),
        Shape::Auto => SharedShape::ball(0.5),
    }
}

/// Kelvin–Voigt cable material. The springs are in series: k = EA / rest_length,
/// so adding segments refines the curve without changing the compliance of the rope.
#[derive(Clone, Copy)]
struct CableSpring {
    stiffness: f32,
    damping: f32,
    travel: f32,
}

impl CableSpring {
    fn new(span: f32, softness: f32) -> Self {
        // At the softest setting a 5 kg hanging load stretches a light cable by about 10%.
        const AXIAL_RIGIDITY: f32 = 500.0; // N
        const RELAXATION_TIME: f32 = 0.1; // s
        const MAX_STRAIN: f32 = 0.5;
        let compliance_length = span * softness;
        let stiffness = AXIAL_RIGIDITY / compliance_length.max(1.0e-5);
        Self { stiffness, damping: RELAXATION_TIME * stiffness, travel: MAX_STRAIN * compliance_length }
    }

    fn joint(self, joint: &Joint) -> GenericJoint {
        // A ball joint's three linear axes are locked, so changing only its solver softness
        // cannot stretch an articulation. Free X along the parent capsule's local +Y. Rotate
        // both frames together to preserve the rest orientation on insertion and after a winch.
        let axial = Quat::from_rotation_arc(Vec3::X, Vec3::Y);
        let child = joint.frame_b.1 * joint.frame_a.1.inverse() * axial;
        GenericJointBuilder::new(JointAxesMask::LIN_Y | JointAxesMask::LIN_Z)
            .local_frame1(pose(joint.frame_a.0, axial))
            .local_frame2(pose(joint.frame_b.0, child))
            .limits(JointAxis::LinX, [0.0, self.travel])
            .contacts_enabled(false)
            .build()
    }
}

/// Spring coefficients of a joint: softness `0` is rapier's rigid default, `1` is a soft spring, interpolated in log
/// space so the middle of the range is a practical stiffness too.
fn joint_softness(softness: f32) -> SpringCoefficients<f32> {
    let s = if softness.is_finite() { softness.clamp(0.0, 1.0) } else { 0.0 };
    SpringCoefficients::new(RIGID_JOINT_HZ.powf(1.0 - s) * SOFT_JOINT_HZ.powf(s), JOINT_DAMPING_RATIO)
}

fn rapier_joint(j: &Joint) -> GenericJoint {
    let frames = |mask: JointAxesMask| {
        GenericJointBuilder::new(mask)
            .local_frame1(pose(j.frame_a.0, j.frame_a.1))
            .local_frame2(pose(j.frame_b.0, j.frame_b.1))
            .contacts_enabled(j.collide)
    };
    // The free axis of a hinge / slider, with its limits and motor.
    let free = |mask: JointAxesMask, axis: JointAxis, limits: Option<[f32; 2]>| {
        let mut b = frames(mask);
        if let Some(l) = limits {
            b = b.limits(axis, l);
        }
        if let Some(m) = j.motor {
            // A stiff servo: the force limit decides how fast it gets there.
            b = b.motor_velocity(axis, m.speed, 60.0).motor_max_force(axis, m.force);
        }
        b.build()
    };
    // A ball with a cone + twist limit, and optionally a position motor on every angular axis.
    let cone = |limits: BallLimits, motor: Option<BallMotor>| {
        let swing = limits.swing.clamp(0.0, std::f32::consts::PI);
        let twist = limits.twist.clamp(0.0, std::f32::consts::PI);
        let mut b = frames(JointAxesMask::LOCKED_SPHERICAL_AXES)
            .limits(JointAxis::AngX, [-twist, twist])
            .limits(JointAxis::AngY, [-swing, swing])
            .limits(JointAxis::AngZ, [-swing, swing]);
        if let Some(m) = motor {
            for axis in [JointAxis::AngX, JointAxis::AngY, JointAxis::AngZ] {
                b = b.motor_position(axis, 0.0, m.stiffness, m.damping).motor_max_force(axis, m.max_force);
            }
        }
        b.build()
    };
    match j.kind {
        JointKind::Fixed => frames(JointAxesMask::LOCKED_FIXED_AXES).build(),
        JointKind::Ball => frames(JointAxesMask::LOCKED_SPHERICAL_AXES).build(),
        JointKind::Cone { limits, motor } => cone(limits, motor),
        JointKind::Hinge { limits } => free(JointAxesMask::LOCKED_REVOLUTE_AXES, JointAxis::AngX, limits),
        JointKind::Slider { limits } => free(JointAxesMask::LOCKED_PRISMATIC_AXES, JointAxis::LinX, limits),
        JointKind::Rope { length } => RopeJointBuilder::new(length)
            .local_anchor1(rv(j.frame_a.0))
            .local_anchor2(rv(j.frame_b.0))
            .contacts_enabled(j.collide)
            .build()
            .into(),
        JointKind::Spring { length, stiffness, damping } => SpringJointBuilder::new(length, stiffness, damping)
            .local_anchor1(rv(j.frame_a.0))
            .local_anchor2(rv(j.frame_b.0))
            .contacts_enabled(j.collide)
            .build()
            .into(),
    }
}

/// Shape and local pose shared by the simulator and the editor preview.
fn collider_geometry(world: &World, o: &Object, body: &Body, scale: Vec3, basis: Option<Mat3>) -> ColliderBuilder {
    let s = scale.abs();
    let radial = s.x.max(s.z);
    if body.colliders.is_empty()
        && let Some(terrain) = o.terrain().and_then(|id| world.terrains.get(id))
    {
        return terrain_geometry(terrain, basis.unwrap_or_else(|| Mat3::from_diagonal(s)));
    }
    if let Some(basis) = basis {
        compound::collider(basis, &body.colliders)
    } else {
        match body.shape {
            Shape::Box { size } => cuboid(size * s * 0.5),
            Shape::Sphere { radius } => ColliderBuilder::ball(radius * s.max_element()),
            Shape::Capsule { radius, height } => {
                let r = radius * radial;
                ColliderBuilder::capsule_y((height * s.y * 0.5 - r).max(0.0), r)
            }
            Shape::Cylinder { radius, height } => ColliderBuilder::cylinder(height * s.y * 0.5, radius * radial),
            Shape::Auto => auto_collider(world, o, body.kind, scale),
        }
    }
}

/// Rapier's native heightfield has a positive diagonal scale. A rotation under a
/// non-uniformly scaled parent can shear the grid; a mirror can flip a single axis.
/// In those cases bake the actual LOD-0 surface into the rigid frame, never the skirts.
fn terrain_geometry(terrain: &spark_core::Terrain, basis: Mat3) -> ColliderBuilder {
    let n = terrain.resolution();
    let size = terrain.size();
    let scale = Vec3::new(basis.x_axis.x, basis.y_axis.y, basis.z_axis.z);
    let aligned = (basis - Mat3::from_diagonal(scale)).to_cols_array().into_iter().all(|v| v.abs() < scale.min_element() * 1e-5);
    if aligned {
        let heights = rapier3d::parry::utils::Array2::from_fn(n, n, |row, col| terrain.heights()[row * n + col]);
        let extent = rv(Vec3::new(size.x * scale.x, scale.y, size.y * scale.z));
        // Script-created terrain has a separate collider and retains its original collision surface.
        if terrain.object() != terrain.collider_object() {
            return ColliderBuilder::heightfield(heights, extent);
        }
        // LOD 0 and the affine fallback split p00 -> p11. Parry defaults to the other
        // diagonal, which cuts through the visible surface on a non-planar cell.
        use rapier3d::parry::shape::{HeightField, HeightFieldCellStatus};
        let mut field = HeightField::new(heights, extent);
        field.cells_statuses_mut().data_mut().fill(HeightFieldCellStatus::ZIGZAG_SUBDIVISION);
        return ColliderBuilder::new(SharedShape::new(field));
    }
    let step = size / (n - 1) as f32;
    let mut points = Vec::with_capacity(n * n);
    let mut triangles = Vec::with_capacity(2 * (n - 1) * (n - 1));
    let reflected = basis.determinant() < 0.0;
    for z in 0..n {
        for x in 0..n {
            let i = z * n + x;
            let p = Vec3::new(x as f32 * step.x - size.x * 0.5, terrain.heights()[i], z as f32 * step.y - size.y * 0.5);
            points.push(rv(basis * p));
            if x + 1 < n && z + 1 < n {
                let a = i as u32;
                let b = a + n as u32;
                if reflected {
                    triangles.extend([[a, a + 1, b + 1], [a, b + 1, b]]);
                } else {
                    triangles.extend([[a, b + 1, a + 1], [a, b, b + 1]]);
                }
            }
        }
    }
    ColliderBuilder::trimesh(points, triangles).expect("a validated terrain has at least one complete cell")
}

/// Adds contact and material properties to the collider's geometry.
fn make_collider(world: &World, id: ObjectId, o: &Object, body: &Body, key: &ColliderKey) -> rp::Collider {
    let reported = o.parent().filter(|&parent| o.terrain().is_some() && world.terrain_for_object(parent) == o.terrain()).unwrap_or(id);
    let mut collider = collider_geometry(world, o, body, key.scale, key.basis)
        .active_events(ActiveEvents::COLLISION_EVENTS)
        .active_collision_types(ActiveCollisionTypes::all())
        .user_data(reported.to_bits() as u128)
        .build();
    key.settings.apply(&mut collider);
    collider
}

fn cuboid(half: Vec3) -> ColliderBuilder {
    let h = half.max(Vec3::splat(0.005));
    ColliderBuilder::cuboid(h.x, h.y, h.z)
}

/// `scale` keeps its sign: a mirrored object has a mirrored mesh.
fn auto_collider(world: &World, o: &Object, kind: BodyKind, scale: Vec3) -> ColliderBuilder {
    let s = scale.abs();
    let bounds = o.local_bounds();
    if bounds.is_empty() {
        return ColliderBuilder::ball(0.5 * s.max_element());
    }
    let mesh = o.mesh.and_then(|m| world.assets.mesh(m));
    let hint = mesh.map(|m| m.shape).unwrap_or(ShapeHint::Box);
    let size = bounds.size() * s;
    let mut center = bounds.center() * scale;
    let builder = match hint {
        ShapeHint::Box => cuboid(size * 0.5),
        ShapeHint::Sphere => ColliderBuilder::ball(size.max_element() * 0.5),
        ShapeHint::Cylinder => ColliderBuilder::cylinder(size.y * 0.5, size.x.max(size.z) * 0.5),
        ShapeHint::Plane => {
            // Slab of 0.5 m behind the front face so fast objects don't tunnel through.
            const SLAB: f32 = 0.25;
            let mut half = size * 0.5;
            let thin = if size.y <= size.x && size.y <= size.z {
                1
            } else if size.z <= size.x {
                2
            } else {
                0
            };
            half[thin] = SLAB;
            center[thin] -= SLAB;
            cuboid(half)
        }
        ShapeHint::Custom => {
            let mesh = mesh.expect("custom hint comes from a mesh");
            let points: Vec<rp::Vector> = mesh.vertices.iter().map(|v| rv(Vec3::from_array(v.position) * scale)).collect();
            let built = if kind == BodyKind::Dynamic {
                ColliderBuilder::convex_hull(&points)
            } else {
                let tris: Vec<[u32; 3]> = mesh.indices.as_chunks::<3>().0.iter().map(|t| [t[0], t[1], t[2]]).collect();
                ColliderBuilder::trimesh(points, tris).ok()
            };
            match built {
                Some(b) => return b,
                None => cuboid(size * 0.5),
            }
        }
    };
    builder.translation(rv(center))
}

/// Only reached on a *miss* inside a heightfield's broadphase box. Test the cells on
/// both sides of each possible seam, with the original f32 vertices widened before
/// subtracting. No origin epsilon, bilinear smoothing or manufactured hits off the edge.
/// Using the collider's triangles respects the actual split on both .scene and Luau grids.
fn terrain_edge_hit(field: &rapier3d::parry::shape::HeightField, ray: Ray, max: f32) -> Option<(f32, rp::Vector)> {
    if ray.dir.x != 0.0 || ray.dir.z != 0.0 || ray.dir.y == 0.0 {
        return None;
    }
    let p = ray.origin;
    let (row, col) = field.closest_cell_at_point(p);
    for r in row.saturating_sub(1)..=(row + 1).min(field.nrows() - 1) {
        for c in col.saturating_sub(1)..=(col + 1).min(field.ncols() - 1) {
            let (left, right) = field.triangles_at(r, c);
            for t in [left, right].into_iter().flatten() {
                let a = sv(t.a).as_dvec3();
                let b = sv(t.b).as_dvec3();
                let c = sv(t.c).as_dvec3();
                let ab = b - a;
                let ac = c - a;
                let q = sv(p).as_dvec3() - a;
                let normal = ab.cross(ac);
                if normal.y == 0.0 {
                    continue;
                }
                let u = q.cross(ac).y / normal.y;
                let v = ab.cross(q).y / normal.y;
                if u < 0.0 || v < 0.0 || u + v > 1.0 {
                    continue;
                }
                let distance = ((ab.y * u + ac.y * v - q.y) / f64::from(ray.dir.y)) as f32;
                if (0.0..=max).contains(&distance) && distance.is_finite() {
                    let n = normal.normalize().as_vec3();
                    return Some((distance, rv(if n.y * ray.dir.y > 0.0 { -n } else { n })));
                }
            }
        }
    }
    None
}

/// Bilinear height of a terrain grid (row-major, z then x) at a world XZ point, clamped to the border.
fn terrain_height_at(heights: &[f32], size_x: f32, size_z: f32, resolution: usize, x: f32, z: f32) -> f32 {
    let last = (resolution - 1) as f32;
    let gx = (((x + size_x * 0.5) / size_x).clamp(0.0, 1.0) * last).min(last);
    let gz = (((z + size_z * 0.5) / size_z).clamp(0.0, 1.0) * last).min(last);
    let x0 = (gx.floor() as usize).min(resolution.saturating_sub(2));
    let z0 = (gz.floor() as usize).min(resolution.saturating_sub(2));
    let fx = gx - x0 as f32;
    let fz = gz - z0 as f32;
    let h00 = heights[z0 * resolution + x0];
    let h10 = heights[z0 * resolution + x0 + 1];
    let h01 = heights[(z0 + 1) * resolution + x0];
    let h11 = heights[(z0 + 1) * resolution + x0 + 1];
    (h00 * (1.0 - fx) + h10 * fx) * (1.0 - fz) + (h01 * (1.0 - fx) + h11 * fx) * fz
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_rays_on_either_side_of_a_cell_seam_hit_once_without_a_position_bias() {
        let mut world = World::new();
        let owner = world.spawn_empty();
        let node = world.node_id(owner).unwrap();
        world.apply(&spark_core::Command::AddComponent { node, component: "terrain".into(), value: None }).unwrap();
        let mut physics = RapierBackend::new();
        physics.sync(&mut world);
        assert_eq!(physics.take_error(), None);
        // The movement of a game actor can produce a value one representable float short of a boundary.
        for x in [(-2.0_f32).next_down(), -2.0, (-2.0_f32).next_up()] {
            for z in [2.0_f32.next_down(), 2.0, 2.0_f32.next_up()] {
                let origin = Vec3::new(x, 8.0, z);
                let hit = physics.raycast(origin, -Vec3::Y, 10.0, None).unwrap();
                assert_eq!(hit.object, owner);
                assert_eq!(hit.point, Vec3::new(x, 0.0, z));
                assert!(hit.normal.y > 0.999);
                let hits = physics.raycast_all(origin, -Vec3::Y, 10.0, &QueryOptions::default());
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].point, hit.point);
                assert!(physics.raycast(origin, -Vec3::Y, 7.99, None).is_none());
                assert!(physics.raycast(origin, -Vec3::Y, 10.0, Some(owner)).is_none());
                let up = physics.raycast(-origin, Vec3::Y, 10.0, None).unwrap();
                assert_eq!(up.object, owner);
                assert!(up.normal.y < -0.999);
            }
        }
        let terrain = world.terrains.get(world.terrain_for_object(owner).unwrap()).unwrap();
        let edge = terrain.size().x * 0.5;
        let outside = Vec3::new(edge.next_up(), 4.0, 0.0);
        assert!(physics.raycast(outside, -Vec3::Y, 8.0, None).is_none());
    }

    #[test]
    fn authored_heightfield_tracks_parent_pose_shear_mirror_and_removal() {
        use spark_core::Command;

        let mut world = World::new();
        let frame = world.spawn_empty();
        let owner = world.spawn_empty();
        world.scene.set_parent(owner, Some(frame)).unwrap();
        world.scene[owner].transform.position = Vec3::new(3.0, 2.0, 1.0);
        let node = world.node_id(owner).unwrap();
        world.apply(&Command::AddComponent { node: node.clone(), component: "terrain".into(), value: None }).unwrap();
        // Raise just p00 in the 2 m cell at the origin. At x=0.75, z=0.5 the rendered
        // triangle is 2.5 m high; the opposite diagonal would be 1.5 m high.
        let id = world.terrain_for_object(owner).unwrap();
        world.set_terrain_height(id, 0.0, 0.0, 0.5, 4.0).unwrap();
        let mut backend = RapierBackend::new();
        for (i, scale) in [Vec3::splat(1.5), Vec3::new(2.0, 0.75, 1.0), Vec3::new(-1.0, 2.0, 3.0)].into_iter().enumerate() {
            world.scene[frame].transform.position = Vec3::new(i as f32 * 250.0, 5.0, -9.0);
            world.scene[frame].transform.rotation = Quat::from_rotation_y(0.35);
            world.scene[frame].transform.scale = scale;
            world.scene[owner].transform.rotation = Quat::from_rotation_z(0.45);
            backend.sync(&mut world);
            assert_eq!(backend.take_error(), None);
            let matrix = world.scene.world_matrix(owner);
            let target = matrix.transform_point3(Vec3::new(0.75, 2.5, 0.5));
            let up = matrix.transform_vector3(Vec3::Y).normalize();
            let from = target + up * 8.0;
            let hit = backend.raycast(from, -up, 12.0, None).unwrap();
            assert_eq!(hit.object, owner);
            assert!(hit.point.distance(target) < 1e-3, "pose {i}: {:?} vs {target:?}", hit.point);
            assert!(backend.raycast(from, -up, 12.0, Some(owner)).is_none());
            assert_eq!(backend.body_count(), 1);
        }
        world.scene[frame].transform.scale = Vec3::ZERO;
        backend.sync(&mut world);
        assert!(backend.take_error().unwrap().contains("non-zero world scale"));
        world.scene[frame].transform.scale = Vec3::ONE;
        let undo = world.apply(&Command::RemoveComponent { node, component: "terrain".into() }).unwrap().inverse;
        backend.sync(&mut world);
        assert!(backend.terrain_heights.is_empty() && backend.terrain_colliders.is_empty());
        assert_eq!(backend.body_count(), 0);
        world.apply(&undo).unwrap();
        backend.sync(&mut world);
        assert_eq!(backend.body_count(), 1);
        assert!(world.destroy_object(frame));
        backend.sync(&mut world);
        assert!(backend.terrain_heights.is_empty() && world.terrains.is_empty());
        assert_eq!(backend.body_count(), 0);
    }

    #[test]
    fn a_body_lands_on_the_terrain_heightfield() {
        let mut world = World::new();
        let texture = world.assets.add_texture(spark_core::ImageData::solid(spark_core::Color::WHITE));
        // 32 m square, 1 m cells centred on the origin. Grid x 16..24, z 4..8 is world x 0..8,
        // z -12..-8, so the drop below is on the 5 m plateau. If parry swapped the axes (x/z or
        // rows/columns), the same world point would read a 0 m cell instead.
        let mut spec = spark_core::TerrainSpec::flat(spark_core::Vec2::new(32.0, 32.0), 33, 10.0, texture);
        for z in 4..=8 {
            for x in 16..=24 {
                spec.heights[z * 33 + x] = 5.0;
            }
        }
        let terrain = world.create_terrain(spec).unwrap();
        assert!(world.terrains.get(terrain).is_some());

        let ball = world.spawn_empty();
        world.scene[ball].transform.position = Vec3::new(4.0, 12.0, -10.0);
        world.scene[ball].body = Some(Body { shape: Shape::Sphere { radius: 0.5 }, ..Body::dynamic() });
        world.physics_mut().set_backend(Box::new(RapierBackend::new()));
        for _ in 0..300 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let y = world.scene[ball].transform.position.y;
        assert!((y - 5.5).abs() < 0.35, "the ball rests on the 5 m plateau (y = {y})");
    }

    #[test]
    fn sculpt_sync_uses_current_world_poses_before_moving_a_body_hierarchy() {
        for terrain_first in [true, false] {
            let mut world = World::new();
            let texture = world.assets.add_texture(spark_core::ImageData::solid(spark_core::Color::WHITE));
            let create = |world: &mut World| {
                world.create_terrain(spark_core::TerrainSpec::flat(spark_core::Vec2::new(32.0, 32.0), 33, 10.0, texture)).unwrap()
            };
            let terrain = terrain_first.then(|| create(&mut world));
            let frame = world.spawn_empty();
            world.scene[frame].transform.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
            world.scene[frame].transform.scale = Vec3::splat(2.0);
            // Local +X is world +Y, twice as far. Spawn a child before its dynamic parent.
            let rider = world.spawn_empty();
            let carrier = world.spawn_empty();
            let airborne = world.spawn_empty();
            let marker = world.spawn_empty();
            let terrain = terrain.unwrap_or_else(|| create(&mut world));
            for (id, parent, x) in [(carrier, frame, 0.25), (rider, carrier, 0.75), (airborne, carrier, 1.5)] {
                world.scene.set_parent(id, Some(parent)).unwrap();
                world.scene[id].transform.position = Vec3::X * x;
                world.scene[id].body = Some(Body { shape: Shape::Sphere { radius: 0.25 }, ..Body::dynamic() });
            }
            world.scene.set_parent(marker, Some(carrier)).unwrap();
            world.scene[marker].transform.position = Vec3::Z;
            let body = world.scene[rider].body.as_mut().unwrap();
            body.velocity = Vec3::X;
            body.angular_velocity = Vec3::Y;
            body.angular_damping = 0.0;
            world.physics_mut().gravity = Vec3::ZERO;
            world.physics_mut().set_backend(Box::new(RapierBackend::new()));
            spark_core::physics::sync(&mut world).unwrap();

            // In the same frame, teleport one body above the new surface and raise the others by 6 m.
            world.scene[airborne].transform.position = Vec3::X * 4.75;
            world.set_terrain_height(terrain, 0.0, 0.0, 8.0, 6.0).unwrap();
            spark_core::physics::sync(&mut world).unwrap();
            for (id, height) in [(carrier, 6.5), (rider, 8.0), (airborne, 10.0)] {
                let expected = Vec3::Y * height;
                let actual = world.scene.world_position(id);
                assert!(actual.distance(expected) < 1e-3, "expected {expected:?}, got {actual:?}");
                let hit = world.physics().raycast(expected - Vec3::X * 2.0, Vec3::X, 4.0, None).unwrap();
                assert_eq!(hit.object, id);
                assert!((hit.distance - 1.5).abs() < 1e-3);
            }
            assert_eq!(world.scene[marker].transform.position, Vec3::Z);
            assert!(world.scene.world_position(marker).distance(Vec3::new(0.0, 6.5, 2.0)) < 1e-3);
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
            let body = world.scene[rider].body.as_ref().unwrap();
            assert!(body.velocity.distance(Vec3::X) < 1e-3);
            assert!(body.angular_velocity.distance(Vec3::Y) < 1e-3);
        }
    }

    #[test]
    fn sculpting_the_terrain_rebuilds_the_heightfield() {
        let mut world = World::new();
        let texture = world.assets.add_texture(spark_core::ImageData::solid(spark_core::Color::WHITE));
        let terrain = world.create_terrain(spark_core::TerrainSpec::flat(spark_core::Vec2::new(32.0, 32.0), 33, 10.0, texture)).unwrap();

        let ball = world.spawn_empty();
        world.scene[ball].transform.position = Vec3::new(0.0, 10.0, 0.0);
        world.scene[ball].body = Some(Body { shape: Shape::Sphere { radius: 0.5 }, ..Body::dynamic() });
        world.physics_mut().set_backend(Box::new(RapierBackend::new()));
        for _ in 0..120 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let flat = world.scene[ball].transform.position.y;
        assert!((flat - 0.5).abs() < 0.35, "the ball rests on the flat heightfield (y = {flat})");

        // Raise a 6 m plateau under the ball: the collider must follow the new grid, not the old one.
        world.set_terrain_height(terrain, 0.0, 0.0, 8.0, 6.0).unwrap();
        world.scene[ball].transform.position = Vec3::new(0.0, 10.0, 0.0);
        for _ in 0..180 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let raised = world.scene[ball].transform.position.y;
        assert!((raised - 6.5).abs() < 0.4, "the ball rests on the sculpted plateau (y = {raised})");
    }

    #[test]
    fn a_sculpt_under_a_resting_body_lifts_it() {
        let mut world = World::new();
        let texture = world.assets.add_texture(spark_core::ImageData::solid(spark_core::Color::WHITE));
        let terrain = world.create_terrain(spark_core::TerrainSpec::flat(spark_core::Vec2::new(32.0, 32.0), 33, 10.0, texture)).unwrap();

        let ball = world.spawn_empty();
        world.scene[ball].transform.position = Vec3::new(0.0, 2.0, 0.0);
        world.scene[ball].body = Some(Body { shape: Shape::Sphere { radius: 0.5 }, ..Body::dynamic() });
        world.physics_mut().set_backend(Box::new(RapierBackend::new()));
        for _ in 0..180 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let rest = world.scene[ball].transform.position.y;
        assert!((rest - 0.5).abs() < 0.2, "the ball rests on the flat heightfield (y = {rest})");

        // Raise a plateau under the resting ball: it must ride the surface up instead of staying inside the
        // rebuilt heightfield or falling through it.
        world.set_terrain_height(terrain, 0.0, 0.0, 8.0, 4.0).unwrap();
        for _ in 0..180 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let raised = world.scene[ball].transform.position.y;

        // Move the resting ball off the plateau, then drop a new one on its flat top: it must land on the
        // rebuilt collider (4 m + the radius), not the old ground.
        world.scene[ball].transform.position = Vec3::new(-12.0, 10.0, 0.0);
        let dropped = world.spawn_empty();
        world.scene[dropped].transform.position = Vec3::new(0.0, 12.0, 0.0);
        world.scene[dropped].body = Some(Body { shape: Shape::Sphere { radius: 0.5 }, ..Body::dynamic() });
        for _ in 0..240 {
            spark_core::physics::step(&mut world, 1.0 / 60.0).unwrap();
        }
        let landed = world.scene[dropped].transform.position.y;
        assert!(
            (landed - 4.5).abs() < 0.4,
            "a ball dropped after the sculpt lands on it (y = {landed}); resting ball y = {raised}, was {rest}"
        );
        assert!(raised > rest + 3.0, "the resting ball rides the raised surface (y = {raised}, was {rest})");
    }

    #[test]
    fn repeated_dynamic_teleports_warn_once() {
        let mut world = World::new();
        let id = world.spawn_empty();
        world.scene[id].body = Some(spark_core::Body::dynamic());
        let mut physics = RapierBackend::new();
        physics.sync_bodies(&mut world, true).unwrap();
        world.time.frame = 1;
        world.scene[id].transform.position.x = 2.0;
        physics.sync_bodies(&mut world, true).unwrap();
        assert!(!physics.entries[&id].warned_teleport);
        world.time.frame = 2;
        world.scene[id].transform.position.x = 4.0;
        physics.sync_bodies(&mut world, true).unwrap();
        assert!(physics.entries[&id].warned_teleport);
    }

    /// The pose a body had is read back from its world matrix every step: it must not look like somebody moved it.
    #[test]
    fn a_resting_rotation_is_not_a_turn() {
        for i in 0..2000 {
            let f = i as f32;
            let q = Quat::from_euler(spark_core::EulerRot::YXZ, f * 0.37, f * 0.11, f * 0.53);
            let (_, r, _) = spark_core::Mat4::from_rotation_translation(q, Vec3::ONE).to_scale_rotation_translation();
            assert!(!turned(r, r) && !turned(r, -r), "{r}");
            assert!(turned(r, r * Quat::from_rotation_x(0.01)));
        }
    }
}
