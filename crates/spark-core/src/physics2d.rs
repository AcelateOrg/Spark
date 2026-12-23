//! Planar bodies and queries. They use the scene's XY coordinates, independent of the 3D solver.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use glam::{Quat, Vec2, Vec3};
use spark_reflect::{FieldType, Reflect, ReflectEnum, ReflectError, ReflectField, Value};

use crate::physics::{BodyKind, Collision, JointKind, JointMotor, MAX_LAYERS, QueryOptions, RECENT_COLLISIONS, layer_name};
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// Smallest accepted shape dimension, in world units.
pub const MIN_DIMENSION: f32 = 1e-4;

/// Most corners of a polygon shape.
pub const MAX_CORNERS: usize = 8;

/// Corners of a convex polygon: 3 to [`MAX_CORNERS`] points in any order. Points inside the outline of the others are
/// dropped, so what is kept goes round the shape once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline2d {
    points: [Vec2; MAX_CORNERS],
    count: u8,
}

impl Outline2d {
    /// A triangle one unit wide and high, the default shape.
    pub const TRIANGLE: Self = {
        let mut points = [Vec2::ZERO; MAX_CORNERS];
        points[0] = Vec2::new(-0.5, -0.5);
        points[1] = Vec2::new(0.5, -0.5);
        points[2] = Vec2::new(0.0, 0.5);
        Self { points, count: 3 }
    };

    pub fn new(points: &[Vec2]) -> Result<Self, String> {
        if points.iter().any(|p| !p.is_finite()) {
            return Err("the points must be finite numbers".into());
        }
        // Andrew's monotone chain.
        let mut sorted = points.to_vec();
        sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        sorted.dedup();
        let mut hull: Vec<Vec2> = Vec::with_capacity(sorted.len() + 1);
        let half = |hull: &mut Vec<Vec2>, points: &mut dyn Iterator<Item = &Vec2>| {
            let start = hull.len();
            for &p in points {
                while hull.len() >= start + 2 {
                    let (a, b) = (hull[hull.len() - 2], hull[hull.len() - 1]);
                    let (u, v) = (b - a, p - b);
                    // Nearly straight corners add nothing but trouble for the solver.
                    if u.perp_dot(v) > 1e-5 * u.length() * v.length() {
                        break;
                    }
                    hull.pop();
                }
                hull.push(p);
            }
            hull.pop();
        };
        half(&mut hull, &mut sorted.iter());
        half(&mut hull, &mut sorted.iter().rev());
        let area: f32 = (0..hull.len()).map(|i| hull[i].perp_dot(hull[(i + 1) % hull.len()])).sum::<f32>() * 0.5;
        if hull.len() < 3 || area < MIN_DIMENSION * MIN_DIMENSION {
            return Err("a polygon needs at least 3 points that are not on one line".into());
        }
        if hull.len() > MAX_CORNERS {
            return Err(format!("a polygon has at most {MAX_CORNERS} corners, got {}; split it into collider parts", hull.len()));
        }
        let mut points = [Vec2::ZERO; MAX_CORNERS];
        points[..hull.len()].copy_from_slice(&hull);
        Ok(Self { points, count: hull.len() as u8 })
    }

    pub fn points(&self) -> &[Vec2] {
        &self.points[..usize::from(self.count).min(MAX_CORNERS)]
    }
}

impl Default for Outline2d {
    fn default() -> Self {
        Self::TRIANGLE
    }
}

impl ReflectField for Outline2d {
    const FIELD_TYPE: FieldType = <Vec<Vec2> as ReflectField>::FIELD_TYPE;
    fn to_val(&self) -> Value {
        self.points().to_vec().to_val()
    }
    fn from_val(v: &Value) -> Result<Self, ReflectError> {
        Self::new(&Vec::<Vec2>::from_val(v)?).map_err(|reason| ReflectError::Invalid { path: String::new(), reason })
    }
}

/// Native 2D collision shapes. Dimensions do not inherit the object's visual scale.
#[derive(Clone, Copy, Debug, PartialEq, ReflectEnum)]
pub enum Shape2d {
    #[reflect(name = "box")]
    Box {
        /// Full width and height.
        #[reflect(range = MIN_DIMENSION..=f32::MAX, default = Vec2::ONE)]
        size: Vec2,
    },
    #[reflect(name = "circle")]
    Circle {
        #[reflect(range = MIN_DIMENSION..=f32::MAX, default = 0.5)]
        radius: f32,
    },
    /// Capsule along Y.
    #[reflect(name = "capsule")]
    Capsule {
        #[reflect(range = MIN_DIMENSION..=f32::MAX, default = 0.5)]
        radius: f32,
        /// Total height including the caps (at least the diameter).
        #[reflect(range = MIN_DIMENSION..=f32::MAX, default = 2.0)]
        height: f32,
    },
    /// Convex polygon.
    #[reflect(name = "polygon")]
    Polygon {
        /// Three to eight corners in any order, relative to the center of the body.
        #[reflect(default = Outline2d::TRIANGLE)]
        points: Outline2d,
    },
}

impl Default for Shape2d {
    fn default() -> Self {
        Self::Box { size: Vec2::ONE }
    }
}

impl Shape2d {
    pub fn is_valid(self) -> bool {
        self.validate().is_ok()
    }

    pub fn validate(self) -> Result<(), ReflectError> {
        match self {
            Self::Box { size } => {
                dimension(size.x, MIN_DIMENSION, "size.x")?;
                dimension(size.y, MIN_DIMENSION, "size.y")
            }
            Self::Circle { radius } => dimension(radius, MIN_DIMENSION, "radius"),
            Self::Capsule { radius, height } => {
                dimension(radius, MIN_DIMENSION, "radius")?;
                dimension(height, 2.0 * radius, "height")
            }
            // An outline can only be made with corners that work.
            Self::Polygon { .. } => Ok(()),
        }
    }
}

fn dimension(n: f32, min: f32, path: &str) -> Result<(), ReflectError> {
    if !n.is_finite() {
        Err(ReflectError::NotFinite { path: path.into() })
    } else if n < min {
        Err(ReflectError::OutOfRange { path: path.into(), value: n.into(), min: min.into(), max: f32::MAX.into() })
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Reflect)]
pub struct ColliderPart2d {
    pub shape: Shape2d,
    /// Offset in the body's rigid frame.
    pub position: Vec2,
    /// Turn from the body axes, in radians.
    #[reflect(unit = "rad")]
    pub rotation: f32,
}

/// An XY rigid body on a scene object. The body's Z position is not simulated.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Body2d {
    /// Static, kinematic or dynamic body.
    pub kind: BodyKind,
    /// Shape used when no compound collider parts are present.
    pub shape: Shape2d,
    /// If nonempty, replaces `shape`. Parts share the body's sensor, mass, layer and material.
    pub colliders: Vec<ColliderPart2d>,
    /// Total mass in kg, or density 1 across the collider if absent.
    #[reflect(range = crate::reflect::GREATER_THAN_ZERO..=f32::MAX, unit = "kg")]
    pub mass: Option<f32>,
    /// Friction coefficient shared by the collider parts.
    #[reflect(range = 0.0..=f32::MAX, step = 0.05)]
    pub friction: f32,
    /// Restitution coefficient between zero and one.
    #[reflect(range = 0.0..=1.0, step = 0.01)]
    pub bounciness: f32,
    /// Collision layer name.
    pub layer: String,
    /// Reports overlaps without applying contact forces.
    pub sensor: bool,
    /// Prevents rotation around the Z axis.
    pub lock_rotation: bool,
    /// Multiplier applied to the 2D world's gravity.
    pub gravity_scale: f32,
    /// Rate at which linear movement slows down.
    #[reflect(range = 0.0..=f32::MAX)]
    pub linear_damping: f32,
    /// Rate at which angular movement slows down.
    #[reflect(range = 0.0..=f32::MAX)]
    pub angular_damping: f32,
    /// Enables continuous collision detection for fast bodies.
    pub ccd: bool,
    /// Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the
    /// bottom of a tall stack stays firm without making the whole world more expensive.
    #[reflect(range = 0..=64)]
    pub solver_iterations: u32,
    /// Current linear velocity in world XY coordinates.
    #[reflect(transient)]
    pub velocity: Vec2,
    /// Current angular velocity around Z.
    #[reflect(transient, unit = "rad/s")]
    pub angular_velocity: f32,
    /// Pending linear impulse applied at the next physics step.
    #[reflect(transient, hidden)]
    pub impulse: Vec2,
    /// Pending angular impulse applied at the next physics step.
    #[reflect(transient, hidden)]
    pub torque_impulse: f32,
    /// Pending force applied at the next physics step.
    #[reflect(transient, hidden)]
    pub force: Vec2,
}

impl Default for Body2d {
    fn default() -> Self {
        Self::new(BodyKind::Dynamic)
    }
}

impl Body2d {
    pub fn new(kind: BodyKind) -> Self {
        Self {
            kind,
            shape: Shape2d::default(),
            colliders: Vec::new(),
            mass: None,
            friction: 0.5,
            bounciness: 0.0,
            layer: String::new(),
            sensor: false,
            lock_rotation: false,
            gravity_scale: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.05,
            ccd: false,
            solver_iterations: 0,
            velocity: Vec2::ZERO,
            angular_velocity: 0.0,
            impulse: Vec2::ZERO,
            torque_impulse: 0.0,
            force: Vec2::ZERO,
        }
    }

    pub fn validate_shapes(&self) -> Result<(), ReflectError> {
        self.shape.validate().map_err(|e| e.at("shape"))?;
        for (i, part) in self.colliders.iter().enumerate() {
            part.shape.validate().map_err(|e| e.at(&format!("colliders[{i}].shape")))?;
            if !part.position.is_finite() || !part.rotation.is_finite() {
                let field = if part.position.is_finite() { "rotation" } else { "position" };
                return Err(ReflectError::NotFinite { path: format!("colliders[{i}].{field}") });
            }
        }
        Ok(())
    }
}

/// The XY position and angle about Z; scale and shear do not enter the body's rigid frame.
pub fn world_pose(scene: &Scene, id: ObjectId) -> (Vec2, f32) {
    let pos = scene.world_position(id).truncate();
    let axis = (scene.rigid_rotation(id) * Vec3::X).truncate();
    (pos, if axis.length_squared() > 1e-8 { axis.y.atan2(axis.x) } else { 0.0 })
}

/// Writes an XY world pose while keeping Z and local scale. A degenerate parent is left unchanged.
pub fn set_world_pose(scene: &mut Scene, id: ObjectId, position: Vec2, rotation: f32) -> bool {
    let Some(obj) = scene.get(id) else { return false };
    let turn = Quat::from_rotation_z(rotation);
    let (p, q) = if let Some(parent) = obj.parent() {
        let at = position.extend(scene.world_position(id).z);
        let m = scene.world_matrix(parent);
        if m.determinant() == 0.0 {
            return false;
        }
        let local = m.inverse().transform_point3(at);
        (local, (scene.rigid_rotation(parent).conjugate() * turn).normalize())
    } else {
        (position.extend(obj.transform.position.z), turn)
    };
    if !p.is_finite() || !q.is_finite() {
        return false;
    }
    let t = &mut scene[id].transform;
    t.position = p;
    t.rotation = q;
    true
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit2d {
    pub object: ObjectId,
    pub point: Vec2,
    pub normal: Vec2,
    pub distance: f32,
}

/// Each anchor and angle are in the corresponding body's unscaled frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joint2d {
    pub a: ObjectId,
    pub b: ObjectId,
    pub kind: JointKind,
    pub frame_a: (Vec2, f32),
    pub frame_b: (Vec2, f32),
    pub motor: Option<JointMotor>,
    pub collide: bool,
}

impl Joint2d {
    /// Uses a world-space anchor and axis. The latter is the free translation axis of a slider.
    pub fn at(world: &World, a: ObjectId, b: ObjectId, kind: JointKind, anchor: Vec2, axis: Vec2) -> Result<Self, String> {
        if a == b {
            return Err("joint2d: an object cannot be joined to itself".into());
        }
        if !anchor.is_finite() || !axis.is_finite() || axis.length_squared() < 1e-8 {
            return Err("joint2d: expected a finite anchor and nonzero axis".into());
        }
        let angle = axis.y.atan2(axis.x);
        let frame = |id| {
            let o = world.scene.get(id).ok_or("joint2d: object does not exist")?;
            if o.body2d.is_none() || o.body.is_some() {
                return Err("joint2d: both objects need a 2D body");
            }
            let (p, r) = world_pose(&world.scene, id);
            Ok::<_, &str>((Vec2::from_angle(-r).rotate(anchor - p), angle - r))
        };
        Ok(Self { a, b, kind, frame_a: frame(a)?, frame_b: frame(b)?, motor: None, collide: false })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterConfig2d {
    pub up: Vec2,
    pub step_height: f32,
    pub step_width: f32,
    pub snap: f32,
    pub max_slope: f32,
    pub slide_slope: f32,
    pub include_dynamic: bool,
    pub slide: bool,
}

impl Default for CharacterConfig2d {
    fn default() -> Self {
        Self {
            up: Vec2::NEG_Y,
            step_height: 0.0,
            step_width: 0.15,
            snap: 0.0,
            max_slope: 50f32.to_radians(),
            slide_slope: 40f32.to_radians(),
            include_dynamic: false,
            slide: true,
        }
    }
}

impl CharacterConfig2d {
    pub fn is_valid(&self) -> bool {
        let slope = 0.0..=std::f32::consts::FRAC_PI_2;
        self.up.normalize_or_zero() != Vec2::ZERO
            && self.step_height.is_finite()
            && self.step_height >= 0.0
            && self.step_width.is_finite()
            && self.step_width > 0.0
            && self.snap.is_finite()
            && self.snap >= 0.0
            && slope.contains(&self.max_slope)
            && slope.contains(&self.slide_slope)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMove2d {
    pub translation: Vec2,
    pub grounded: bool,
}

/// The independent 2D solver. Synchronization updates queries without consuming forces or advancing time.
pub trait PhysicsBackend2d: Send {
    fn step(&mut self, world: &mut World, dt: f32);
    fn sync(&mut self, world: &World);
    /// The failure of the last [`PhysicsBackend2d::step`] / [`PhysicsBackend2d::sync`], once (a collision layer
    /// beyond [`MAX_LAYERS`]). The core returns it to the caller instead of letting the backend alias the layer.
    fn take_error(&mut self) -> Option<String> {
        None
    }
    /// Queries see these bodies where the scene has them now; the bodies themselves stay (see [`crate::rewind`]).
    fn show(&mut self, _scene: &Scene, _ids: &[ObjectId]) {}
    fn hide(&mut self, _ids: &[ObjectId]) {}
    fn clear(&mut self);
    fn raycast(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d>;
    fn raycast_all(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Vec<Hit2d>;
    fn overlap(&self, shape: Shape2d, position: Vec2, angle: f32, opts: &QueryOptions) -> Vec<ObjectId>;
    fn sweep(&self, shape: Shape2d, from: Vec2, angle: f32, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d>;
    fn move_character(&self, id: ObjectId, at: (Vec2, f32), delta: Vec2, dt: f32, opts: &CharacterConfig2d) -> Option<CharacterMove2d>;
}

pub struct Physics2d {
    pub gravity: Vec2,
    pub enabled: bool,
    pub events: Vec<Collision>,
    pub recent: VecDeque<(u64, Collision)>,
    ignored_layers: BTreeSet<(String, String)>,
    /// Every 2D collision layer name this world has handed out, in bit order (`"default"` first). It never shrinks
    /// while the world lives: destroying the last body of a layer keeps its bit taken until [`Physics2d::clear`].
    layers: Vec<String>,
    joints: BTreeMap<u64, Joint2d>,
    next_joint: u64,
    backend: Option<Box<dyn PhysicsBackend2d>>,
    /// Scene revision already reflected in the planar backend's query data.
    synced_at: Option<u64>,
    rewound: bool,
}

impl Default for Physics2d {
    fn default() -> Self {
        Self {
            gravity: Vec2::new(0.0, 9.81),
            enabled: true,
            events: Vec::new(),
            recent: VecDeque::new(),
            ignored_layers: BTreeSet::new(),
            layers: vec!["default".into()],
            joints: BTreeMap::new(),
            next_joint: 0,
            backend: None,
            synced_at: None,
            rewound: false,
        }
    }
}

impl std::fmt::Debug for Physics2d {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Physics2d")
            .field("gravity", &self.gravity)
            .field("enabled", &self.enabled)
            .field("backend", &self.backend.is_some())
            .finish_non_exhaustive()
    }
}

impl Physics2d {
    pub(crate) fn show(&mut self, scene: &Scene, ids: &[ObjectId]) {
        self.rewound = true;
        if let Some(backend) = &mut self.backend {
            backend.show(scene, ids);
        }
    }

    pub(crate) fn hide(&mut self, ids: &[ObjectId]) {
        self.rewound = false;
        self.synced_at = None;
        if let Some(backend) = &mut self.backend {
            backend.hide(ids);
        }
    }

    pub fn set_backend(&mut self, backend: Box<dyn PhysicsBackend2d>) {
        self.invalidate_sync();
        self.backend = Some(backend);
    }

    pub fn has_backend(&self) -> bool {
        self.backend.is_some()
    }

    pub fn clear(&mut self) {
        self.invalidate_sync();
        self.joints.clear();
        self.events.clear();
        self.recent.clear();
        self.ignored_layers.clear();
        self.layers = vec!["default".into()];
        if let Some(backend) = &mut self.backend {
            backend.clear();
        }
    }

    pub(crate) fn invalidate_sync(&mut self) {
        self.synced_at = None;
    }

    /// Drain the frame's collisions without discarding the recent history used by inspection.
    pub fn take_events(&mut self) -> Vec<Collision> {
        std::mem::take(&mut self.events)
    }

    pub fn record(&mut self, frame: u64, collision: Collision) {
        if self.recent.len() == RECENT_COLLISIONS {
            self.recent.pop_front();
        }
        self.recent.push_back((frame, collision));
        self.events.push(collision);
    }

    pub fn raycast(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d> {
        if query_ray_valid(origin, dir, max) { self.backend.as_ref()?.raycast(origin, dir, max, opts) } else { None }
    }

    pub fn raycast_all(&self, origin: Vec2, dir: Vec2, max: f32, opts: &QueryOptions) -> Vec<Hit2d> {
        self.backend.as_ref().filter(|_| query_ray_valid(origin, dir, max)).map_or_else(Vec::new, |b| b.raycast_all(origin, dir, max, opts))
    }

    pub fn overlap(&self, shape: Shape2d, at: Vec2, angle: f32, opts: &QueryOptions) -> Vec<ObjectId> {
        self.backend
            .as_ref()
            .filter(|_| shape.is_valid() && at.is_finite() && angle.is_finite())
            .map_or_else(Vec::new, |b| b.overlap(shape, at, angle, opts))
    }

    pub fn sweep(&self, shape: Shape2d, at: Vec2, angle: f32, dir: Vec2, max: f32, opts: &QueryOptions) -> Option<Hit2d> {
        if shape.is_valid() && angle.is_finite() && query_ray_valid(at, dir, max) {
            self.backend.as_ref()?.sweep(shape, at, angle, dir, max, opts)
        } else {
            None
        }
    }

    pub fn move_character(&self, id: ObjectId, at: (Vec2, f32), delta: Vec2, dt: f32, opts: &CharacterConfig2d) -> Option<CharacterMove2d> {
        if !at.0.is_finite() || !at.1.is_finite() || !delta.is_finite() || !dt.is_finite() || dt <= 0.0 || !opts.is_valid() {
            return None;
        }
        self.backend.as_ref()?.move_character(id, at, delta, dt, opts)
    }

    pub fn add_joint(&mut self, joint: Joint2d) -> u64 {
        self.next_joint += 1;
        self.joints.insert(self.next_joint, joint);
        self.next_joint
    }

    pub fn joint_mut(&mut self, id: u64) -> Option<&mut Joint2d> {
        self.joints.get_mut(&id)
    }

    pub fn joint(&self, id: u64) -> Option<&Joint2d> {
        self.joints.get(&id)
    }

    pub(crate) fn prune_joints(&mut self, scene: &Scene) {
        self.joints.retain(|_, j| scene.contains(j.a) && scene.contains(j.b));
    }

    pub fn remove_joint(&mut self, id: u64) -> bool {
        self.joints.remove(&id).is_some()
    }

    pub fn joints(&self) -> impl Iterator<Item = (u64, &Joint2d)> {
        self.joints.iter().map(|(&id, joint)| (id, joint))
    }

    pub fn layers(&self) -> &[String] {
        &self.layers
    }

    /// Checks that `added` fit in [`MAX_LAYERS`] together with the layers already handed out. Nothing is added.
    pub fn check_new_layers(&self, added: &[&str]) -> Result<(), String> {
        let mut names = self.layers.clone();
        for layer in added {
            let name = layer_name(layer);
            if names.iter().any(|l| l == name) {
                continue;
            }
            if names.len() >= MAX_LAYERS {
                return Err(format!("layer '{name}' would exceed the {MAX_LAYERS} 2D collision layers"));
            }
            names.push(name.to_string());
        }
        Ok(())
    }

    /// Hands `added` out to the world. Call [`Physics2d::check_new_layers`] first: a full table is not exceeded.
    pub fn claim_layers(&mut self, added: &[&str]) {
        self.invalidate_sync();
        for layer in added {
            let name = layer_name(layer);
            if !self.layers.iter().any(|l| l == name) && self.layers.len() < MAX_LAYERS {
                self.layers.push(name.to_string());
            }
        }
    }

    /// Checks and hands out one layer (a body or a `layers_collide` pair).
    pub fn claim_layer(&mut self, layer: &str) -> Result<(), String> {
        self.check_new_layers(&[layer])?;
        self.claim_layers(&[layer]);
        Ok(())
    }

    pub fn set_layers_collide(&mut self, a: &str, b: &str, on: bool) {
        self.invalidate_sync();
        let pair = layer_pair(a, b);
        if on {
            self.ignored_layers.remove(&pair);
        } else {
            self.ignored_layers.insert(pair);
        }
    }

    pub fn layers_collide(&self, a: &str, b: &str) -> bool {
        !self.ignored_layers.contains(&layer_pair(a, b))
    }
}

fn query_ray_valid(origin: Vec2, dir: Vec2, max: f32) -> bool {
    origin.is_finite() && dir.normalize_or_zero() != Vec2::ZERO && max.is_finite() && max >= 0.0
}

fn layer_pair(a: &str, b: &str) -> (String, String) {
    let (a, b) = (layer_name(a), layer_name(b));
    if a <= b { (a.into(), b.into()) } else { (b.into(), a.into()) }
}

pub fn layers(world: &World) -> BTreeSet<String> {
    let mut names: BTreeSet<_> = world.physics2d.layers().iter().cloned().collect();
    names.insert("default".into());
    names.extend(world.scene.body_objects().filter_map(|(_, o)| o.body2d.as_ref().map(|b| layer_name(&b.layer).to_string())));
    for (a, b) in &world.physics2d.ignored_layers {
        names.extend([a.clone(), b.clone()]);
    }
    names
}

pub fn check_new_layers(world: &World, added: &[&str]) -> Result<(), String> {
    world.physics2d.check_new_layers(added)
}

pub fn check_query_layers(world: &World, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let known = layers(world);
    for name in names {
        if !known.contains(layer_name(name)) {
            let hint = crate::names::closest(name, known.iter().map(String::as_str))
                .map_or_else(String::new, |c| format!(" (did you mean '{c}'?)"));
            return Err(format!("no 2D body is on layer '{name}'{hint}"));
        }
    }
    Ok(())
}

/// Multiple raycasts or overlap queries of an unchanged world only rebuild the backend once.
/// A failed sync cannot validate its partial state; the next query will retry it.
pub fn sync(world: &mut World) -> Result<(), String> {
    let revision = world.scene.revision();
    if world.physics2d.rewound || world.physics2d.synced_at == Some(revision) {
        return Ok(());
    }
    let Some(mut backend) = world.physics2d.backend.take() else { return Ok(()) };
    backend.sync(world);
    let error = backend.take_error();
    world.physics2d.synced_at = error.is_none().then_some(revision);
    world.physics2d.backend = Some(backend);
    error.map_or(Ok(()), Err)
}

pub fn step(world: &mut World, dt: f32) -> Result<(), String> {
    if !world.physics2d.enabled || !dt.is_finite() || dt <= 0.0 {
        return Ok(());
    }
    let Some(mut backend) = world.physics2d.backend.take() else { return Ok(()) };
    world.physics2d.invalidate_sync();
    backend.step(world, dt);
    let error = backend.take_error();
    world.physics2d.backend = Some(backend);
    error.map_or(Ok(()), Err)
}
