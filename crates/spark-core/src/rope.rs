//! Physical ropes and chains (`physics.rope`): a line of capsule bodies joined by ball joints and drawn as one tube.
//!
//! A rope is an engine helper made of transient objects: `segments` capsule bodies on one collision layer, a static
//! anchor for every end given as a world point, and one ball joint between each pair of neighbours. At full stiffness
//! the joints are rigid. A compliant cable instead has one axial spring per segment, retaining the ball joints' freedom
//! to bend.
//!
//! Ball joints alone would stretch: the solver passes a pull on from link to link, and a heavy load hangs from links
//! that weigh grams. So points further along the rope are tied too, over 2, 4, 8... links up to the whole rope, each
//! no further apart than the rope between them ([`tie`]). That holds in any shape the rope takes, also around a beam.
//!
//! The requested `length` decides the rest shape: shorter than the distance between the anchors the rope is taut and
//! pulls the load (a winch), longer it sags into the lowest deterministic V that fits the length. Every fixed step the
//! chain is drawn as a smooth tube through the segment centres and [`Rope::tension`] is measured from how hard the
//! solver had to push the bodies. Nothing reads a clock or a random source.
//!
//! `cut(index)` severs the chain at one joint and destroys everything past it, leaving the stub hanging from the first
//! anchor. `remove()` takes the whole rope away. Ropes are made by code only: they are not saved in scene files.

use glam::{Quat, Vec3};

use crate::color::Color;
use crate::mesh::{MeshData, ShapeHint, Vertex};
use crate::physics::{Body, BodyKind, Joint, JointKind, Shape};
use crate::scene::ObjectId;
use crate::world::World;

/// A rope shaped like this reads as a rope at gameplay distance.
pub const DEFAULT_SEGMENTS: u32 = 16;
/// One segment has no interior joint: a rope needs at least two.
pub const MIN_SEGMENTS: u32 = 2;
/// Longest chain a script may ask for without stalling the solver.
pub const MAX_SEGMENTS: u32 = 128;
/// Thin climbing rope / cable.
pub const DEFAULT_RADIUS: f32 = 0.03;
/// Kg per metre of rope; light enough to hang from a small object.
pub const DEFAULT_DENSITY: f32 = 0.25;
/// Surface friction of the capsule segments.
pub const DEFAULT_FRICTION: f32 = 0.5;
/// A rigid chain by default; lower it for a springy cable.
pub const DEFAULT_STIFFNESS: f32 = 1.0;
/// Ropes get their own collision layer so they never wedge into each other.
pub const DEFAULT_LAYER: &str = "rope";
/// Rope-brown, so an untextured rope still reads as rope.
pub const ROPE_COLOR: Color = Color::rgb(0.72, 0.58, 0.4);
/// Below a millimetre of rope there is nothing to simulate.
const MIN_LENGTH: f32 = 1e-3;
/// A point anchor is a sensor, so its collider only has to exist; a centimetre is plenty.
const ANCHOR_RADIUS: f32 = 0.01;
/// A lighter segment is numerically indistinguishable from a massless one; keep the solver well conditioned.
const MIN_SEGMENT_MASS: f32 = 1e-4;
/// Segment bodies lose a little speed so a bumped rope settles instead of swinging forever.
const SEGMENT_LINEAR_DAMPING: f32 = 0.05;
/// Rotation is damped harder: capsule ends knock into each other at a joint.
const SEGMENT_ANGULAR_DAMPING: f32 = 0.4;
/// A tube with 8 sides is round enough at arm's length and cheap to rebuild every step.
const TUBE_SIDES: usize = 8;
/// Three samples per segment make the tube bend smoothly instead of showing the capsules.
const TUBE_SAMPLES: usize = 3;
/// Tension beyond this is a solver blow-up, not a load; clamp it so the handle stays usable.
const MAX_TENSION: f32 = 1.0e9;
/// How much of its length a rope of stiffness 0 can stretch.
pub const MAX_STRAIN: f32 = 0.5;
/// Pull in newtons that would stretch a rope of stiffness 0 to twice its length: 5 kg hanging make it about 10 % longer.
pub const AXIAL_RIGIDITY: f32 = 500.0;
/// A load in kg that stretches a springy rope as far as it goes while it swings (then it pulls with twice its weight).
const FULL_STRETCH_LOAD: f32 = AXIAL_RIGIDITY * MAX_STRAIN / (2.0 * 9.81);
/// A segment direction this close to zero cannot orient a capsule.
const MIN_DIRECTION: f32 = 1e-6;
/// A rope whose ends are this much closer than its length hangs slack; a few millimetres less is solver strain.
const SLACK_FRACTION: f32 = 0.05;

/// One end of a rope: an object with a body, or a fixed world point (the engine makes a static anchor there).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RopeEnd {
    /// The body of this object.
    Object(ObjectId),
    /// A world-space point.
    Point(Vec3),
}

/// How [`spawn`] builds a rope.
#[derive(Clone, Debug, PartialEq)]
pub struct RopeOptions {
    /// Number of capsule segments, 2..=128.
    pub segments: u32,
    /// Capsule radius in metres.
    pub radius: f32,
    /// Total rest length in metres between the two tie points. `None` = their distance (taut).
    pub length: Option<f32>,
    /// Collision layer of the segments; that layer does not collide with itself.
    pub layer: String,
    /// Surface friction of the capsules.
    pub friction: f32,
    /// 0 = no bounce, 1 = perfectly elastic.
    pub bounciness: f32,
    /// Mass per metre in kg.
    pub density: f32,
    /// 0 = a springy cable, 1 = a rigid chain. See [`Joint::softness`].
    pub stiffness: f32,
    /// Local point on the first object where the rope is tied; `None` = the surface facing the other end.
    pub anchor_a: Option<Vec3>,
    /// Local point on the second object where the rope is tied; `None` = the surface facing the other end.
    pub anchor_b: Option<Vec3>,
}

impl Default for RopeOptions {
    fn default() -> Self {
        Self {
            segments: DEFAULT_SEGMENTS,
            radius: DEFAULT_RADIUS,
            length: None,
            layer: DEFAULT_LAYER.to_string(),
            friction: DEFAULT_FRICTION,
            bounciness: 0.0,
            density: DEFAULT_DENSITY,
            stiffness: DEFAULT_STIFFNESS,
            anchor_a: None,
            anchor_b: None,
        }
    }
}

/// A live rope. The bodies and joints are engine-owned transient objects.
#[derive(Clone, Debug)]
pub struct Rope {
    /// Requested rest length in metres (write it through [`set_length`] to winch).
    pub length: f32,
    /// Force the chain transmitted in the last fixed step, in newtons.
    pub tension: f32,
    /// The body at the first end (an object or a transient point anchor).
    a: ObjectId,
    /// The body at the load end; `None` after [`cut`] detached it.
    b: Option<ObjectId>,
    /// The capsule bodies, from the first end to the load.
    segments: Vec<ObjectId>,
    /// Ball joints in chain order: `joints[k]` connects the body before segment `k` to segment `k`; the last one
    /// connects the last segment to the load.
    joints: Vec<u64>,
    /// Distance limits between points further along the rope (see [`tie`]).
    ties: Vec<u64>,
    /// Longest the rope can get, as a multiple of its length.
    stretch: f32,
    /// Its joints are one articulation (see [`ball_joint`]).
    articulated: bool,
    /// The object that draws the tube (no body).
    root: ObjectId,
    mesh: crate::assets::MeshId,
    /// Rest length of one segment.
    spacing: f32,
    /// Mass per metre, preserved when a winch changes the segment length.
    density: f32,
    /// Point anchors this rope created; destroyed with it.
    anchors: Vec<ObjectId>,
    /// Velocity per simulated body after the previous step, for [`Rope::tension`].
    previous: Vec<(ObjectId, Vec3)>,
}

impl Rope {
    /// The tube mesh that draws the rope now (replaced when the segment count changes).
    pub fn mesh(&self) -> crate::assets::MeshId {
        self.mesh
    }

    /// The capsule bodies, first end to load.
    pub fn segments(&self) -> &[ObjectId] {
        &self.segments
    }

    /// Far-end joint and unstretched length of each connected capsule. The first joint belongs to
    /// the anchor, not a capsule. A cut tip has no joint and therefore carries no axial load.
    pub fn segment_joints(&self) -> impl Iterator<Item = (u64, f32)> + '_ {
        self.joints.iter().skip(1).map(|&id| (id, self.spacing))
    }

    /// Every joint the rope made.
    pub fn joints(&self) -> impl Iterator<Item = u64> + '_ {
        self.joints.iter().chain(&self.ties).copied()
    }

    /// Whether the solver has to take several small steps for this rope. The springs of a springy rope at its limit gain
    /// speed from them.
    pub fn needs_substeps(&self) -> bool {
        self.articulated || self.stretch <= 1.0
    }

    /// The body at the first end.
    pub fn a(&self) -> ObjectId {
        self.a
    }

    /// The body at the load end, or `None` after a cut.
    pub fn b(&self) -> Option<ObjectId> {
        self.b
    }

    /// The load is still attached (the rope was not cut).
    pub fn attached(&self) -> bool {
        self.b.is_some()
    }
}

/// The straight or sagging rest shape of one rope.
struct Path {
    /// World points of the joints, `segments + 1` of them.
    anchors: Vec<Vec3>,
    /// World centres of the capsule segments.
    centers: Vec<Vec3>,
    /// Direction of each segment along the rope.
    directions: Vec<Vec3>,
}

/// The world pose a joint frame is measured from: the rigid pose for compound colliders, the full transform otherwise.
fn body_pose(world: &World, id: ObjectId) -> (Vec3, Quat) {
    let Some(o) = world.scene.get(id) else { return (Vec3::ZERO, Quat::IDENTITY) };
    match o.body.as_ref() {
        Some(body) if !body.colliders.is_empty() => (world.scene.world_position(id), world.scene.rigid_rotation(id)),
        _ => {
            let (_, rot, pos) = world.scene.world_parts(id);
            (pos, rot)
        }
    }
}

/// The local frame of a world point on a body.
fn local_frame(world: &World, id: ObjectId, at: Vec3) -> (Vec3, Quat) {
    let (pos, rot) = body_pose(world, id);
    let inverse = rot.inverse();
    (inverse * (at - pos), inverse)
}

/// A ball joint at a world point. A rigid rope is not an articulation: rapier integrates the turning of one explicitly,
/// and a heavy load swinging on a rope of many links gained speed until it flew off. A springy one with a light load is
/// (`articulated`): only there rapier solves the springs exactly, and impulse joints stretch several times too far.
/// Rapier requires every link of an articulation except the root to be dynamic, so a static far end is an ordinary joint
/// also then.
fn ball_joint(world: &World, a: ObjectId, b: ObjectId, at: Vec3, articulated: bool, stiffness: f32) -> Joint {
    Joint {
        a,
        b,
        kind: JointKind::Ball,
        frame_a: local_frame(world, a, at),
        frame_b: local_frame(world, b, at),
        motor: None,
        collide: false,
        multibody: articulated,
        // Rapier calls a soft constraint "softness 1"; the script-facing name is stiffness, and a rigid rope is the
        // common case, so keep the joint on rapier's exact rigid default rather than a very stiff spring.
        softness: (stiffness < 1.0).then(|| (1.0 - stiffness).clamp(0.0, 1.0)),
        strength: [f32::INFINITY; 2],
    }
}

/// The body of an object still moves on its own (the first end of a rope may become an articulation root).
fn is_dynamic(world: &World, id: ObjectId) -> bool {
    world.scene.get(id).and_then(|o| o.body.as_ref()).is_some_and(|b| b.kind == BodyKind::Dynamic)
}

/// Distance from a body's origin to its collider surface along the world direction `direction`.
///
/// A rope tied to a crate has to stop at the crate, not at its centre: a capsule inside a solid body is pushed out
/// every step and the chain buckles. This mirrors the collider `spark-physics` builds from a `Shape`, so no query or
/// simulation step is needed.
fn surface_distance(world: &World, id: ObjectId, direction: Vec3) -> f32 {
    let Some(object) = world.scene.get(id) else { return 0.0 };
    let Some(body) = object.body.as_ref() else { return 0.0 };
    let (scale, rot, _) = world.scene.world_parts(id);
    let scale = scale.abs();
    let local = (rot.inverse() * direction).normalize_or(Vec3::Y);
    let reach = if body.colliders.is_empty() {
        shape_reach(world, object, body.shape, local, scale)
    } else {
        // A compound body: the tie point is the furthest part surface along the direction.
        body.colliders
            .iter()
            .map(|part| {
                let part_local = (part.rotation.inverse() * local).normalize_or(Vec3::Y);
                (part.position * scale).dot(local) + shape_reach(world, object, part.shape, part_local, scale)
            })
            .fold(f32::NEG_INFINITY, f32::max)
    };
    reach.max(0.0)
}

/// Reach of one primitive collider from its own origin along `dir`, including the object's scale.
fn shape_reach(world: &World, object: &crate::scene::Object, shape: Shape, dir: Vec3, scale: Vec3) -> f32 {
    let box_reach = |size: Vec3| (size * scale * 0.5).dot(dir.abs());
    let cylinder_reach = |radius: f32, height: f32| {
        let radial = (dir.x * dir.x + dir.z * dir.z).sqrt();
        (height * scale.y * 0.5).abs() * dir.y.abs() + (radius * scale.x.max(scale.z)).max(0.0) * radial
    };
    match shape {
        Shape::Box { size } => box_reach(size),
        Shape::Sphere { radius } => (radius * scale.max_element()).max(0.0),
        Shape::Capsule { radius, height } => {
            let r = (radius * scale.x.max(scale.z)).max(0.0);
            let half = (height * scale.y * 0.5 - r).max(0.0);
            half * dir.y.abs() + r
        }
        Shape::Cylinder { radius, height } => cylinder_reach(radius, height),
        Shape::Auto | Shape::Convex { .. } => {
            let bounds = object.local_bounds();
            if bounds.is_empty() {
                return 0.5 * scale.max_element();
            }
            let size = bounds.size() * scale;
            let offset = (bounds.center() * scale).dot(dir);
            let hint = object.mesh.and_then(|mesh| world.assets.mesh(mesh)).map(|mesh| mesh.shape).unwrap_or(crate::mesh::ShapeHint::Box);
            let reach = match hint {
                crate::mesh::ShapeHint::Sphere => (size.max_element() * 0.5).max(0.0),
                crate::mesh::ShapeHint::Cylinder => cylinder_reach(size.x.max(size.z) * 0.5, size.y),
                _ => (size * 0.5).dot(dir.abs()),
            };
            offset + reach
        }
    }
}

/// The world point where a rope is tied to an object: an explicit local anchor, or the surface facing `toward`.
fn tie_point(world: &World, id: ObjectId, toward: Vec3, anchor: Option<Vec3>) -> Vec3 {
    let (pos, rot) = body_pose(world, id);
    match anchor {
        Some(local) => pos + rot * local,
        None => {
            let direction = toward - pos;
            pos + direction.normalize_or(Vec3::Y) * surface_distance(world, id, direction)
        }
    }
}

/// A transient static body at a world point (a rope end that is not an object).
///
/// It is a sensor: the joint holds the chain, and a solid collider at the joint would push the first capsule out of
/// itself every step (the default `auto` collider is a 0.5 m ball). A sensor also stays out of raycasts.
fn spawn_anchor(world: &mut World, at: Vec3) -> ObjectId {
    let mut object = crate::scene::Object::empty();
    object.name = "rope anchor".into();
    object.transform.position = at;
    object.visible = false;
    let mut body = Body::fixed();
    body.shape = Shape::Sphere { radius: ANCHOR_RADIUS };
    body.sensor = true;
    object.body = Some(body);
    object.transient = true;
    world.scene.add(object)
}

/// The straight or sagging rest shape from `a` to `b` with total length `length`.
fn rest_path(a: Vec3, b: Vec3, length: f32, segments: usize, gravity: Vec3) -> Path {
    let n = segments.max(1);
    let spacing = length / n as f32;
    let delta = b - a;
    let distance = delta.length();
    let direction = if distance > MIN_DIRECTION { delta / distance } else { Vec3::Y };
    // Even ropes meet at the bottom of a V. With an odd link count the middle link
    // spans the bottom horizontally: sampling a V would shorten that link and misalign
    // its capsule with both joints.
    let anchors: Vec<_> = if length > distance + MIN_DIRECTION && n >= 2 {
        let half_links = n / 2;
        let half = spacing * half_links as f32;
        let bottom = if n % 2 == 1 { spacing } else { 0.0 };
        let run = 0.5 * (distance - bottom);
        let sag = ((half - run) * (half + run)).max(0.0).sqrt();
        let down = gravity.normalize_or(Vec3::NEG_Y);
        let perpendicular = down - direction * down.dot(direction);
        let side = if perpendicular.length_squared() > MIN_DIRECTION * MIN_DIRECTION {
            perpendicular.normalize()
        } else {
            // Vertical gap: use a repeatable sideways direction.
            direction.cross(Vec3::Z).normalize_or(Vec3::X)
        };
        let left = a + direction * run + side * sag;
        let right = left + direction * bottom;
        (0..=n)
            .map(|k| {
                if k <= half_links { a.lerp(left, k as f32 / half_links as f32) } else { b.lerp(right, (n - k) as f32 / half_links as f32) }
            })
            .collect()
    } else {
        (0..=n).map(|k| a + direction * (k as f32 * spacing)).collect()
    };
    let centers = anchors.windows(2).map(|edge| edge[0].lerp(edge[1], 0.5)).collect();
    let directions = anchors.windows(2).map(|edge| (edge[1] - edge[0]).normalize_or(direction)).collect();
    Path { anchors, centers, directions }
}

/// Builds the capsule body of one segment.
fn segment_object(world: &mut World, options: &RopeOptions, layer: &str, spacing: f32, center: Vec3, direction: Vec3) -> ObjectId {
    let mut object = crate::scene::Object::empty();
    object.name = "rope segment".into();
    object.transform.position = center;
    object.transform.rotation = Quat::from_rotation_arc(Vec3::Y, direction.normalize_or(Vec3::Y));
    object.visible = false;
    object.transient = true;
    let mut body = Body::dynamic();
    // Total height exactly the spacing, so the rounded tips meet at the joint points: a capsule that pokes past its
    // joint into the body the rope is tied to is pushed out on every step.
    body.shape = Shape::Capsule { radius: options.radius, height: spacing.max(2.0 * options.radius) };
    body.mass = Some((options.density * spacing).max(MIN_SEGMENT_MASS));
    body.friction = options.friction;
    body.bounciness = options.bounciness;
    body.layer = layer.to_string();
    body.linear_damping = SEGMENT_LINEAR_DAMPING;
    body.angular_damping = SEGMENT_ANGULAR_DAMPING;
    object.body = Some(body);
    world.scene.add(object)
}

/// `physics.rope(a, b, options?)`: builds a physical rope between two objects or world points and returns its handle.
pub fn spawn(world: &mut World, a: RopeEnd, b: RopeEnd, options: &RopeOptions) -> Result<u64, String> {
    if !(MIN_SEGMENTS..=MAX_SEGMENTS).contains(&options.segments) {
        return Err(format!("rope: segments must be from {MIN_SEGMENTS} to {MAX_SEGMENTS}"));
    }
    if !options.radius.is_finite() || options.radius <= 0.0 {
        return Err("rope: radius must be finite and greater than zero".into());
    }
    if !options.density.is_finite() || options.density <= 0.0 {
        return Err("rope: density must be finite and greater than zero".into());
    }
    if !options.friction.is_finite() || options.friction < 0.0 {
        return Err("rope: friction must be finite and at least 0".into());
    }
    if !(0.0..=1.0).contains(&options.bounciness) {
        return Err("rope: bounciness must be from 0 (no bounce) to 1 (perfectly elastic)".into());
    }
    if !options.stiffness.is_finite() || !(0.0..=1.0).contains(&options.stiffness) {
        return Err("rope: stiffness must be from 0 (springy) to 1 (rigid)".into());
    }
    let (a_real, a_center) = match a {
        RopeEnd::Object(id) => {
            if !world.scene.contains(id) {
                return Err("rope: the first object was destroyed".into());
            }
            if world.scene[id].body.is_none() {
                return Err("rope: the first object needs a body".into());
            }
            (Some(id), body_pose(world, id).0)
        }
        RopeEnd::Point(point) => {
            if !point.is_finite() {
                return Err("rope: the first point is not finite".into());
            }
            (None, point)
        }
    };
    let (b_real, b_center) = match b {
        RopeEnd::Object(id) => {
            if !world.scene.contains(id) {
                return Err("rope: the second object was destroyed".into());
            }
            if world.scene[id].body.is_none() {
                return Err("rope: the second object needs a body".into());
            }
            (Some(id), body_pose(world, id).0)
        }
        RopeEnd::Point(point) => {
            if !point.is_finite() {
                return Err("rope: the second point is not finite".into());
            }
            (None, point)
        }
    };
    if a_real.is_some() && a_real == b_real {
        return Err("rope: an object cannot be roped to itself".into());
    }
    for anchor in [options.anchor_a, options.anchor_b].into_iter().flatten() {
        if !anchor.is_finite() {
            return Err("rope: an anchor point is not finite".into());
        }
    }
    let mut a_point = match a_real {
        Some(id) => tie_point(world, id, b_center, options.anchor_a),
        None => a_center,
    };
    let mut b_point = match b_real {
        Some(id) => tie_point(world, id, a_center, options.anchor_b),
        None => b_center,
    };
    let distance = a_point.distance(b_point);
    let mut length = options.length.unwrap_or(distance);
    if !length.is_finite() || length < MIN_LENGTH {
        return Err("rope: the ends are too close for a rope".into());
    }
    // Reject a full layer table before shortening a rope can move either object.
    let layer = if options.layer.trim().is_empty() { DEFAULT_LAYER } else { options.layer.as_str() };
    world.physics_mut().claim_layer(layer).map_err(|e| format!("rope: {e}"))?;
    // A rope shorter than the gap is taut: its load end has to move in now, or the last joint would start with a
    // gap of `distance - length` and close it with one huge impulse (the chain flies off). This is the same move a
    // winch makes, so a later `length` write starts from the true tie point.
    if length < distance - MIN_LENGTH {
        let dynamic_b = b_real.is_some_and(|id| is_dynamic(world, id));
        let dynamic_a = a_real.is_some_and(|id| is_dynamic(world, id));
        if let Some(b_id) = b_real.filter(|_| dynamic_b) {
            let target = a_point + (b_point - a_point).normalize_or(Vec3::NEG_Y) * length;
            world.scene.translate_world(b_id, target - b_point);
            b_point = target;
        } else if let Some(a_id) = a_real.filter(|_| dynamic_a) {
            let target = b_point + (a_point - b_point).normalize_or(Vec3::NEG_Y) * length;
            world.scene.translate_world(a_id, target - a_point);
            a_point = target;
        } else {
            // Two fixed ends cannot come closer: the only stable rope is one stretched across the whole gap.
            length = distance;
        }
    }
    // Overlapping capsule caps at every joint must not push the chain apart.
    if layer != "default" {
        world.physics_mut().set_layers_collide(layer, layer, false);
    }

    let mut anchors = Vec::new();
    let a_object = match a_real {
        Some(id) => id,
        None => {
            let id = spawn_anchor(world, a_point);
            anchors.push(id);
            id
        }
    };
    let b_object = match b_real {
        Some(id) => id,
        None => {
            let id = spawn_anchor(world, b_point);
            anchors.push(id);
            id
        }
    };
    let path = rest_path(a_point, b_point, length, options.segments as usize, world.physics().gravity);
    let spacing = length / options.segments as f32;
    let mut segments = Vec::with_capacity(options.segments as usize);
    for (center, direction) in path.centers.iter().zip(&path.directions) {
        segments.push(segment_object(world, options, layer, spacing, *center, *direction));
    }

    let root = world.spawn_empty();
    if let Some(object) = world.scene.get_mut(root) {
        object.name = "rope".into();
        object.transient = true;
        object.material.color = ROPE_COLOR;
    }
    let mut points = Vec::with_capacity(segments.len() + 2);
    points.push(a_point);
    points.extend(path.centers.iter().copied());
    points.push(b_point);
    let mesh = world.assets.add_mesh(tube_mesh(&points, options.radius));
    world.set_mesh(root, mesh);

    // A load that stretches the rope to its limit anyway hangs on the ties, not on the springs.
    let load = [a_object, b_object]
        .into_iter()
        .filter(|&id| is_dynamic(world, id))
        .map(|id| {
            let mass = world.scene.get(id).and_then(|o| o.body.as_ref()).and_then(|b| b.mass);
            mass.or_else(|| world.physics().body_mass(id)).unwrap_or(0.0)
        })
        .reduce(f32::min);
    let articulated = options.stiffness < 1.0 && load.unwrap_or(0.0) < FULL_STRETCH_LOAD;

    let mut joints = Vec::with_capacity(segments.len() + 1);
    for k in 0..=segments.len() {
        let (parent, child) = if k == 0 {
            (a_object, segments[0])
        } else if k == segments.len() {
            (segments[k - 1], b_object)
        } else {
            (segments[k - 1], segments[k])
        };
        // The near end stays tied to the hook. Each subsequent joint stretches along its
        // preceding capsule. A static far end must use the impulse solver.
        let stiffness = if k == 0 { 1.0 } else { options.stiffness };
        let linked = articulated && (k != segments.len() || is_dynamic(world, b_object));
        let joint = ball_joint(world, parent, child, path.anchors[k], linked, stiffness);
        joints.push(world.physics_mut().add_joint(joint));
    }

    let mut rope = Rope {
        length,
        tension: 0.0,
        a: a_object,
        b: Some(b_object),
        segments,
        joints,
        ties: Vec::new(),
        stretch: 1.0 + MAX_STRAIN * (1.0 - options.stiffness),
        articulated,
        root,
        mesh,
        spacing,
        density: options.density,
        anchors,
        previous: Vec::new(),
    };
    tie(world, &mut rope);
    Ok(world.physics_mut().add_rope(rope))
}

/// Limits the distance between points of the rope 2, 4, 8... links apart, each level at half its own step, and between
/// its ends. Replaces the ones made before a winch or a cut.
fn tie(world: &mut World, rope: &mut Rope) {
    for id in rope.ties.drain(..) {
        world.physics_mut().remove_joint(id);
    }
    if rope.articulated {
        return;
    }
    let count = rope.segments.len();
    let frame = |id: Option<&u64>, far: bool| {
        let joint = id.and_then(|&id| world.physics().joint(id));
        joint.map_or(Vec3::ZERO, |j| if far { j.frame_b.0 } else { j.frame_a.0 })
    };
    let (first, last) = (frame(rope.joints.first(), false), frame(rope.joints.get(count), true));
    let tip = Vec3::Y * (rope.spacing * 0.5);
    // Point 0 is the first end, point `k` the far end of segment `k - 1`; the load is tied where the last one ends.
    let point = |k: usize| match k {
        0 => (rope.a, first),
        _ if k == count
            && let Some(b) = rope.b =>
        {
            (b, last)
        }
        _ => (rope.segments[k - 1], tip),
    };
    let mut made = Vec::new();
    let mut step = 2;
    // The last round is longer than the rope: one tie over all of it.
    while step < count * 2 {
        for from in (0..count).step_by(step / 2) {
            let to = (from + step).min(count);
            // A shorter level has the pieces at the end already.
            if to - from <= step / 2 && from > 0 {
                break;
            }
            let ((a, at_a), (b, at_b)) = (point(from), point(to));
            made.push(Joint {
                a,
                b,
                kind: JointKind::Rope { length: (to - from) as f32 * rope.spacing * rope.stretch },
                frame_a: (at_a, Quat::IDENTITY),
                frame_b: (at_b, Quat::IDENTITY),
                motor: None,
                // The two objects at the ends still hit each other.
                collide: from == 0 && to == count && rope.b.is_some(),
                multibody: false,
                softness: None,
                strength: [f32::INFINITY; 2],
            });
        }
        step *= 2;
    }
    rope.ties = made.into_iter().map(|joint| world.physics_mut().add_joint(joint)).collect();
}

/// Points of the tube: the fixed end, the segment centres and the load end (or the cut tip).
fn tube_points(world: &World, rope: &Rope) -> Vec<Vec3> {
    let mut points = Vec::with_capacity(rope.segments.len() + 2);
    let a_local = rope.joints.first().and_then(|&id| world.physics().joint(id)).map(|j| j.frame_a.0).unwrap_or(Vec3::ZERO);
    let (a_pos, a_rot) = body_pose(world, rope.a);
    points.push(a_pos + a_rot * a_local);
    for &id in &rope.segments {
        points.push(world.scene.world_position(id));
    }
    match rope.b {
        Some(b) => {
            let local = rope.joints.last().and_then(|&id| world.physics().joint(id)).map(|j| j.frame_b.0).unwrap_or(Vec3::ZERO);
            let (pos, rot) = body_pose(world, b);
            points.push(pos + rot * local);
        }
        None => {
            // The stub ends at the far cap of the last segment.
            if let Some(&last) = rope.segments.last() {
                let center = world.scene.world_position(last);
                let (_, rot, _) = world.scene.world_parts(last);
                points.push(center + rot * Vec3::Y * (rope.spacing * 0.5));
            }
        }
    }
    points
}

/// Rebuilds the tube mesh of a rope from the current body positions.
fn refresh_mesh(world: &mut World, rope: &mut Rope) {
    if !world.scene.contains(rope.root) {
        return;
    }
    let points = tube_points(world, rope);
    if points.len() < 2 {
        return;
    }
    let mesh = tube_mesh(&points, radius_of(world, rope));
    let same_count = world.assets.mesh(rope.mesh).is_some_and(|m| m.vertices.len() == mesh.vertices.len());
    if same_count {
        world.assets.update_mesh_vertices(rope.mesh, mesh.vertices);
    } else {
        // Winching or cutting changed the segment count: a new tube replaces the old one, which nothing else uses.
        let id = world.assets.add_mesh(mesh);
        let old = std::mem::replace(&mut rope.mesh, id);
        world.set_mesh(rope.root, id);
        world.assets.free_mesh(old);
    }
    let bounds = world.assets.mesh_bounds(rope.mesh);
    if let Some(object) = world.scene.get_mut(rope.root) {
        object.local_bounds = bounds;
    }
}

/// Radius of a rope from the first segment's capsule (the rope keeps the radius it was built with).
fn radius_of(world: &World, rope: &Rope) -> f32 {
    rope.segments
        .first()
        .and_then(|&id| world.scene.get(id))
        .and_then(|o| o.body.as_ref())
        .and_then(|b| match b.shape {
            Shape::Capsule { radius, .. } => Some(radius),
            _ => None,
        })
        .unwrap_or(DEFAULT_RADIUS)
}

/// Distance the chain currently spans between its two tie points, or `None` when the load is gone.
fn tie_distance(world: &World, rope: &Rope) -> Option<f32> {
    let b = rope.b?;
    let first = rope.joints.first().and_then(|&id| world.physics().joint(id))?;
    let last = rope.joints.last().and_then(|&id| world.physics().joint(id))?;
    let (a_pos, a_rot) = body_pose(world, rope.a);
    let (b_pos, b_rot) = body_pose(world, b);
    Some((a_pos + a_rot * first.frame_a.0).distance(b_pos + b_rot * last.frame_b.0))
}

/// Measures [`Rope::tension`] from the velocity the solver gave the chain in this step.
fn update_tension(world: &World, rope: &mut Rope, dt: f32, gravity: Vec3) {
    if dt <= 0.0 {
        return;
    }
    // A slack rope no longer carries the load; the floor may be supporting that weight.
    let slack = tie_distance(world, rope).is_some_and(|span| span < rope.length * (1.0 - SLACK_FRACTION));
    let mut force = Vec3::ZERO;
    // The previous samples have the same topology until a cut, detachment or winch clears them.
    // Index instead of searching the whole chain for each segment. Slack cancels only the load:
    // the rope still carries its own links.
    for (index, id) in rope.segments.iter().copied().chain(rope.b).enumerate() {
        let Some(body) = world.scene.get(id).and_then(|o| o.body.as_ref()) else { continue };
        if body.kind != BodyKind::Dynamic {
            continue;
        }
        let speed = body.velocity;
        if let Some(sample) = rope.previous.get_mut(index) {
            if sample.0 == id && !(slack && rope.b == Some(id)) {
                let mass = body.mass.or_else(|| world.physics().body_mass(id)).unwrap_or(0.0);
                let acceleration = (speed - sample.1) / dt;
                force += (acceleration - gravity * body.gravity_scale) * mass;
            }
            *sample = (id, speed);
        } else {
            rope.previous.push((id, speed));
        }
    }
    let tension = force.length();
    rope.tension = if tension.is_finite() { tension.min(MAX_TENSION) } else { 0.0 };
}

/// Destroys every object and joint of a rope and leaves it empty.
fn destroy_parts(world: &mut World, rope: &mut Rope) {
    for id in rope.joints.drain(..).chain(rope.ties.drain(..)) {
        world.physics_mut().remove_joint(id);
    }
    // One retirement pass for the entire cable, even if an endpoint or link was
    // destroyed earlier. Never include a user-owned hook or load in this batch.
    let mut removed = std::mem::take(&mut rope.segments);
    removed.push(rope.root);
    removed.append(&mut rope.anchors);
    world.destroy_objects(&removed);
    // The tube was made for this rope alone.
    world.assets.free_mesh(rope.mesh);
    rope.b = None;
    rope.previous.clear();
}

/// One fixed step: measures the tension and rebuilds the tube of every live rope. Run after the physics step.
pub fn update(world: &mut World, dt: f32) {
    if world.physics().ropes.is_empty() {
        return;
    }
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let gravity = world.physics().gravity;
    for id in world.physics().ropes.keys().copied().collect::<Vec<_>>() {
        let Some(mut rope) = world.physics_mut().ropes.remove(&id) else { continue };
        // The first anchor owns the rope: without it the whole rope goes.
        if !world.scene.contains(rope.a) {
            destroy_parts(world, &mut rope);
            continue;
        }
        if rope.segments.iter().any(|&segment| !world.scene.contains(segment)) {
            destroy_parts(world, &mut rope);
            continue;
        }
        // A destroyed load detaches instead of leaving a joint to a dead body.
        if let Some(b) = rope.b
            && !world.scene.contains(b)
        {
            // The backend drops a joint with a missing end; the handle just leaves the chain.
            rope.joints.truncate(rope.segments.len());
            rope.b = None;
            if let Some(index) = rope.anchors.iter().position(|&anchor| anchor == b) {
                rope.anchors.remove(index);
            }
            rope.length = rope.spacing * rope.segments.len() as f32;
            rope.previous.clear();
            tie(world, &mut rope);
        }
        update_tension(world, &mut rope, dt, gravity);
        refresh_mesh(world, &mut rope);
        world.physics_mut().ropes.insert(id, rope);
    }
}

/// Winches a rope to `length` metres: moves the segment bodies and re-frames every joint. Not allowed after a cut.
pub fn set_length(world: &mut World, id: u64, length: f32) -> Result<(), String> {
    if !length.is_finite() || length < MIN_LENGTH {
        return Err("rope: length must be a finite number of at least 0.001 m".into());
    }
    let Some(mut rope) = world.physics_mut().ropes.remove(&id) else {
        return Err("rope: it is gone (it was cut at 0 or removed)".into());
    };
    let Some(b) = rope.b else {
        world.physics_mut().ropes.insert(id, rope);
        return Err("rope: a cut rope cannot be winched".into());
    };
    if !world.scene.contains(rope.a) || !world.scene.contains(b) {
        destroy_parts(world, &mut rope);
        return Err("rope: an end was destroyed".into());
    }
    let Some(first) = rope.joints.first().and_then(|&id| world.physics().joint(id)) else {
        world.physics_mut().ropes.insert(id, rope);
        return Err("rope: the chain is gone".into());
    };
    let Some(last) = rope.joints.last().and_then(|&id| world.physics().joint(id)) else {
        world.physics_mut().ropes.insert(id, rope);
        return Err("rope: the chain is gone".into());
    };
    let (a_pos, a_rot) = body_pose(world, rope.a);
    let (b_pos, b_rot) = body_pose(world, b);
    // The ends are the tie points, not the body origins: a crate hangs from where the rope is tied to it.
    let a_point = a_pos + a_rot * first.frame_a.0;
    let mut b_point = b_pos + b_rot * last.frame_b.0;
    // A winch cannot be longer than the gap without sagging, but it cannot be shorter either: the chain is rigid, so
    // the load has to come along. Only a moving end can be reeled in; a fixed point would just over-constrain it.
    if length < a_point.distance(b_point) - MIN_LENGTH {
        if !is_dynamic(world, b) {
            world.physics_mut().ropes.insert(id, rope);
            return Err("rope: cannot winch in a fixed end; the load must be a dynamic object".into());
        }
        let target = a_point + (b_point - a_point).normalize_or(Vec3::NEG_Y) * length;
        world.scene.translate_world(b, target - b_point);
        b_point = target;
    }
    let spacing = length / rope.segments.len() as f32;
    let path = rest_path(a_point, b_point, length, rope.segments.len(), world.physics().gravity);
    let mut chain = Vec::with_capacity(rope.segments.len() + 2);
    chain.push(rope.a);
    chain.extend(rope.segments.iter().copied());
    chain.push(b);
    for (i, &segment) in rope.segments.iter().enumerate() {
        if let Some(object) = world.scene.get_mut(segment) {
            object.transform.position = path.centers[i];
            object.transform.rotation = Quat::from_rotation_arc(Vec3::Y, path.directions[i].normalize_or(Vec3::Y));
            if let Some(body) = object.body.as_mut() {
                if let Shape::Capsule { radius, height } = &mut body.shape {
                    *height = spacing.max(2.0 * *radius);
                }
                body.mass = Some((rope.density * spacing).max(MIN_SEGMENT_MASS));
                body.velocity = Vec3::ZERO;
                body.angular_velocity = Vec3::ZERO;
            }
        }
    }
    for k in 0..rope.joints.len() {
        let (Some(&parent), Some(&child)) = (chain.get(k), chain.get(k + 1)) else { continue };
        let frame_a = local_frame(world, parent, path.anchors[k]);
        let frame_b = local_frame(world, child, path.anchors[k]);
        if let Some(joint) = world.physics_mut().joint_mut(rope.joints[k]) {
            joint.frame_a = frame_a;
            joint.frame_b = frame_b;
        }
    }
    rope.length = length;
    rope.spacing = spacing;
    rope.previous.clear();
    tie(world, &mut rope);
    world.physics_mut().ropes.insert(id, rope);
    Ok(())
}

/// Severs a rope at joint `index` (0..=segment count). `0` removes it, the last one only drops the load.
pub fn cut(world: &mut World, id: u64, index: u32) -> Result<(), String> {
    let Some(mut rope) = world.physics_mut().ropes.remove(&id) else {
        return Err("rope: it is gone (already removed)".into());
    };
    let count = rope.segments.len();
    let index = index as usize;
    if index > count {
        world.physics_mut().ropes.insert(id, rope);
        return Err(format!("rope: cut index {index} is outside 0..={count}"));
    }
    if index == 0 {
        destroy_parts(world, &mut rope);
        return Ok(());
    }
    for joint in rope.joints.drain(index..) {
        world.physics_mut().remove_joint(joint);
    }
    let mut removed = rope.segments.split_off(index);
    if let Some(b) = rope.b.take()
        && let Some(position) = rope.anchors.iter().position(|&anchor| anchor == b)
    {
        removed.push(rope.anchors.remove(position));
    }
    if !removed.is_empty() {
        world.destroy_objects(&removed);
    }
    rope.length = rope.spacing * rope.segments.len() as f32;
    rope.previous.clear();
    tie(world, &mut rope);
    world.physics_mut().ropes.insert(id, rope);
    Ok(())
}

/// Removes a whole rope: its segments, joints, tube and point anchors. `false` when the handle is already gone.
pub fn remove(world: &mut World, id: u64) -> bool {
    let Some(mut rope) = world.physics_mut().ropes.remove(&id) else { return false };
    destroy_parts(world, &mut rope);
    true
}

/// A tube around `points`: Catmull-Rom through them, `TUBE_SIDES` vertices per ring.
fn tube_mesh(points: &[Vec3], radius: f32) -> MeshData {
    let radius = if radius.is_finite() && radius > 0.0 { radius } else { DEFAULT_RADIUS };
    if points.len() < 2 {
        return MeshData { vertices: Vec::new(), indices: Vec::new(), shape: ShapeHint::Cylinder };
    }
    let rings = (points.len() - 1) * TUBE_SAMPLES + 1;
    let mut centers = Vec::with_capacity(rings);
    let mut tangents = Vec::with_capacity(rings);
    let mut last_tangent = (points[1] - points[0]).normalize_or(Vec3::Y);
    for ring in 0..rings {
        let i = (ring / TUBE_SAMPLES).min(points.len() - 2);
        let t = if ring == rings - 1 { 1.0 } else { (ring % TUBE_SAMPLES) as f32 / TUBE_SAMPLES as f32 };
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(points.len() - 1)];
        centers.push(catmull_rom(p0, p1, p2, p3, t));
        let tangent = catmull_tangent(p0, p1, p2, p3, t).normalize_or(last_tangent);
        if tangent.is_finite() && tangent.length_squared() > MIN_DIRECTION * MIN_DIRECTION {
            last_tangent = tangent;
        }
        tangents.push(last_tangent);
    }
    // Arc length drives the U coordinate, so the texture does not stretch when a rope sags.
    let mut lengths = Vec::with_capacity(rings);
    let mut total = 0.0;
    for i in 0..rings {
        if i > 0 {
            total += centers[i].distance(centers[i - 1]);
        }
        lengths.push(total);
    }
    let total = if total > MIN_LENGTH { total } else { 1.0 };
    let mut vertices = Vec::with_capacity(rings * TUBE_SIDES);
    for (ring, center) in centers.iter().enumerate() {
        let (side, up) = ring_basis(tangents[ring]);
        let u = lengths[ring] / total;
        for s in 0..TUBE_SIDES {
            let angle = std::f32::consts::TAU * s as f32 / TUBE_SIDES as f32;
            let normal = side * angle.cos() + up * angle.sin();
            vertices.push(Vertex::new(*center + normal * radius, normal, [u, s as f32 / TUBE_SIDES as f32]));
        }
    }
    let mut indices = Vec::with_capacity((rings - 1) * TUBE_SIDES * 6);
    for ring in 0..rings - 1 {
        for s in 0..TUBE_SIDES {
            let s1 = (s + 1) % TUBE_SIDES;
            let r0 = (ring * TUBE_SIDES + s) as u32;
            let r1 = ((ring + 1) * TUBE_SIDES + s) as u32;
            let r2 = ((ring + 1) * TUBE_SIDES + s1) as u32;
            let r3 = (ring * TUBE_SIDES + s1) as u32;
            indices.extend([r0, r1, r2, r0, r2, r3]);
        }
    }
    MeshData { vertices, indices, shape: ShapeHint::Cylinder }
}

/// A stable frame around a tangent: a fixed reference avoids the twist a moving "up" would add.
fn ring_basis(tangent: Vec3) -> (Vec3, Vec3) {
    let tangent = tangent.normalize_or(Vec3::Y);
    let reference = if tangent.dot(Vec3::Y).abs() < 0.99 { Vec3::Y } else { Vec3::Z };
    let side = tangent.cross(reference).normalize_or(Vec3::X);
    let up = side.cross(tangent).normalize_or(Vec3::Y);
    (side, up)
}

fn catmull_rom(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * (2.0 * p1 + (p2 - p0) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

fn catmull_tangent(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    0.5 * ((p2 - p0) + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * (2.0 * t) + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * (3.0 * t * t))
}
