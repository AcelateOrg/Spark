//! Physics data. The simulation itself lives in a backend (`spark-physics`, rapier) so the core stays
//! dependency-free. Without a backend bodies simply don't move.

use std::collections::{BTreeMap, BTreeSet};

use glam::{Quat, Vec3};
use spark_reflect::{Reflect, ReflectEnum};

use crate::animation;
use crate::reflect::GREATER_THAN_ZERO;
use crate::scene::ObjectId;
use crate::world::World;

mod field;
pub use field::{ForceZone, Pull, ZoneGravity, gravity_at, pull_at};

/// How a body moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum BodyKind {
    /// Moved by the simulation (gravity, collisions, impulses).
    #[default]
    #[reflect(name = "dynamic")]
    Dynamic,
    /// Never moves on its own (ground, walls). You can still teleport it.
    #[reflect(name = "static")]
    Static,
    /// Moved only by your code (position / rotation); pushes dynamic bodies.
    #[reflect(name = "kinematic")]
    Kinematic,
}

impl BodyKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dynamic" => Some(Self::Dynamic),
            "static" | "fixed" => Some(Self::Static),
            "kinematic" => Some(Self::Kinematic),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dynamic => "dynamic",
            Self::Static => "static",
            Self::Kinematic => "kinematic",
        }
    }
}

/// Collision shape in the object's local space (multiplied by the object's scale).
#[derive(Clone, Copy, Debug, Default, PartialEq, ReflectEnum)]
pub enum Shape {
    /// Derived from the mesh: box / sphere / cylinder for primitives, triangle mesh (static,
    /// kinematic) or convex hull (dynamic) for custom meshes.
    #[default]
    #[reflect(name = "auto")]
    Auto,
    /// Box.
    #[reflect(name = "box")]
    Box {
        /// Full size (width, height, depth).
        #[reflect(default = Vec3::ONE)]
        size: Vec3,
    },
    /// Ball.
    #[reflect(name = "sphere")]
    Sphere {
        /// Radius.
        #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", default = 0.5)]
        radius: f32,
    },
    /// Capsule along Y.
    #[reflect(name = "capsule")]
    Capsule {
        /// Radius of the caps and the body.
        #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", default = 0.5)]
        radius: f32,
        /// Total height including the caps.
        #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", default = 2.0)]
        height: f32,
    },
    /// Cylinder along Y.
    #[reflect(name = "cylinder")]
    Cylinder {
        /// Radius.
        #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", default = 0.5)]
        radius: f32,
        /// Height.
        #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "m", default = 1.0)]
        height: f32,
    },
    /// The mesh cut into convex pieces, so that a moving bowl holds things and a table has room below it. The pieces are
    /// found once for every mesh, which takes a moment for a large one.
    #[reflect(name = "convex")]
    Convex {
        /// Most pieces; 1 = one hull around everything.
        #[reflect(range = 1..=64, clamp, default = 16)]
        pieces: u32,
    },
}

/// A collision shape positioned relative to its rigid body.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct ColliderPart {
    /// Primitive shape of this part. `auto` and `convex` are a ball of radius 0.5, independent of the object's mesh.
    pub shape: Shape,
    /// Offset from the body origin before the object's scale is applied.
    #[reflect(unit = "m")]
    pub position: Vec3,
    /// Local pitch, yaw and roll relative to the body. Scene files use degrees; Luau uses radians.
    #[reflect(unit = "deg")]
    pub rotation: Quat,
}

impl Default for ColliderPart {
    fn default() -> Self {
        Self { shape: Shape::Box { size: Vec3::ONE }, position: Vec3::ZERO, rotation: Quat::IDENTITY }
    }
}

/// A rigid body attached to an object (`Object::body`).
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Body {
    /// How the body moves.
    pub kind: BodyKind,
    /// Collision shape in the object's local space.
    pub shape: Shape,
    /// A nonempty list replaces `shape` with one compound collider. Parts share the body's material, layer and sensor flag.
    pub colliders: Vec<ColliderPart>,
    /// Total mass in kg. `None` = computed from volume (density 1).
    #[reflect(range = GREATER_THAN_ZERO..=f32::MAX, unit = "kg", lua = "mass")]
    pub mass: Option<f32>,
    /// Surface friction (0 = ice).
    #[reflect(range = 0.0..=f32::MAX, step = 0.05)]
    pub friction: f32,
    /// 0 = no bounce, 1 = perfectly elastic.
    #[reflect(step = 0.01)]
    pub bounciness: f32,
    /// Collision layer: any name (`"player"`, `"debris"`), empty = `"default"`. Layers collide unless
    /// [`Physics::set_layers_collide`] says otherwise; queries can look at some layers only. At most 32 names.
    #[reflect(lua = "layer")]
    pub layer: String,
    /// Sensors detect overlaps (collision events) but don't push anything.
    #[reflect(lua = "sensor")]
    pub sensor: bool,
    /// Keeps the body upright (characters).
    pub lock_rotation: bool,
    /// Multiplier of the world gravity for this body (0 = floats, negative = rises).
    #[reflect(lua = "gravity_scale")]
    pub gravity_scale: f32,
    /// Slows the linear velocity down over time.
    pub linear_damping: f32,
    /// Slows the rotation down over time.
    pub angular_damping: f32,
    /// Continuous collision detection for fast objects (bullets).
    pub ccd: bool,
    /// Extra solver passes for this body and everything it touches, on top of the engine's own: a crane's hook or the
    /// bottom of a tall stack stays firm without making the whole world more expensive.
    #[reflect(range = 0..=64, lua = "solver_iterations")]
    pub solver_iterations: u32,
    /// What it is made of: a name from `surfaces.toml`. Its friction, bounce and density replace the ones here.
    #[reflect(lua = "surface")]
    pub surface: String,
    /// Speed of the surface, in the space of the object: a conveyor belt or an escalator. The body itself stays.
    #[reflect(unit = "m/s", lua = "conveyor")]
    pub conveyor: Vec3,
    /// Things pass through from below and land on top (along the object's up).
    #[reflect(lua = "one_way")]
    pub one_way: bool,
    /// Characters climb it: a ladder, a net, ivy. It may be a sensor.
    #[reflect(lua = "climbable")]
    pub climbable: bool,
    /// Gravity and wind inside the collider.
    pub zone: Option<ForceZone>,
    /// World-space velocity (m/s). Written back by the simulation; set it to change it.
    #[reflect(unit = "m/s", transient, lua = "velocity")]
    pub velocity: Vec3,
    /// World-space angular velocity (rad/s).
    #[reflect(unit = "rad/s", transient, lua = "angular_velocity")]
    pub angular_velocity: Vec3,
    /// Impulse applied at the next physics step, then reset.
    #[reflect(transient, hidden)]
    pub impulse: Vec3,
    /// Angular impulse applied at the next physics step, then reset.
    #[reflect(transient, hidden)]
    pub torque_impulse: Vec3,
    /// Force applied during the next physics step, then reset (call every fixed_update).
    #[reflect(transient, hidden)]
    pub force: Vec3,
    /// Share of the collider below a water surface (0 = dry, 1 = fully under). Written by the simulation.
    #[reflect(range = 0.0..=1.0, lua = "in_water", readonly, transient, hidden)]
    pub in_water: f32,
}

impl Default for Body {
    fn default() -> Self {
        Self::new(BodyKind::Dynamic)
    }
}

impl Body {
    pub fn new(kind: BodyKind) -> Self {
        Self {
            kind,
            shape: Shape::Auto,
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
            surface: String::new(),
            conveyor: Vec3::ZERO,
            one_way: false,
            climbable: false,
            zone: None,
            velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            impulse: Vec3::ZERO,
            torque_impulse: Vec3::ZERO,
            force: Vec3::ZERO,
            in_water: 0.0,
        }
    }

    pub fn dynamic() -> Self {
        Self::new(BodyKind::Dynamic)
    }

    pub fn fixed() -> Self {
        Self::new(BodyKind::Static)
    }

    pub fn kinematic() -> Self {
        Self::new(BodyKind::Kinematic)
    }

    pub fn with_shape(mut self, shape: Shape) -> Self {
        self.shape = shape;
        self
    }
}

/// A collision between two objects with bodies (delivered after the physics step).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collision {
    pub a: ObjectId,
    pub b: ObjectId,
    /// `true` when the contact begins, `false` when it ends.
    pub started: bool,
    /// At least one of the two is a sensor.
    pub sensor: bool,
    /// Relative speed of the two bodies when the contact started (m/s). Handy for impact sounds.
    pub speed: f32,
}

/// Result of [`Physics::raycast`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub object: ObjectId,
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
}

/// Deterministic Gerstner-like waves on top of a water volume's base [`Water::level`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waves {
    /// Height of the sum of the waves, in meters.
    pub amplitude: f32,
    /// Wavelength of the main wave, in meters.
    pub length: f32,
    /// Phase speed of the main wave, in meters per second.
    pub speed: f32,
    /// Horizontal direction the main wave travels in (X/Z; Y is ignored).
    pub direction: Vec3,
}

/// How many sine components a [`Waves`] sum adds up.
const WAVE_COUNT: usize = 3;
/// Relative amplitude of the harmonics; they add up to 1 so `amplitude` is the peak height.
const WAVE_AMPLITUDES: [f32; WAVE_COUNT] = [0.6, 0.28, 0.12];
/// Wavelength multipliers: shorter harmonics make the surface look less like one rolling sheet.
const WAVE_LENGTHS: [f32; WAVE_COUNT] = [1.0, 0.63, 0.41];
/// Speed multipliers of the harmonics.
const WAVE_SPEEDS: [f32; WAVE_COUNT] = [1.0, 1.35, 1.8];
/// Direction turn of each harmonic in radians, so the crests cross instead of forming straight lines.
const WAVE_TURNS: [f32; WAVE_COUNT] = [0.0, 0.6, -0.85];
/// A wave length at or below this reads as a flat surface (m); avoids a division by zero from script input.
const MIN_WAVE_LENGTH: f32 = 1e-4;
/// Directions shorter than this have no usable XZ heading.
const MIN_DIRECTION: f32 = 1e-12;

/// A body of water: a box from `min` to `max` whose top surface is [`Water::level`], optionally raised and lowered by
/// [`Waves`]. Made in code with `physics.water`; volumes are not saved in scenes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Water {
    /// Lower corner of the volume in world space.
    pub min: Vec3,
    /// Upper corner of the volume in world space. The top surface is `level`, not `max.y`.
    pub max: Vec3,
    /// Base height of the top surface in world space (m).
    pub level: f32,
    /// Mass per cubic meter of displaced water (kg/m³). Fresh water is 1000.
    pub density: f32,
    /// Linear drag in water (1/s): how quickly a body is pulled towards the flow velocity.
    pub drag: f32,
    /// Angular drag in water (1/s): how quickly a body's spin dies down.
    pub angular_drag: f32,
    /// Velocity of the water itself (m/s); a floating body is carried along by it.
    pub flow: Vec3,
    /// Wave sum on top of `level`, or `None` for a flat surface.
    pub waves: Option<Waves>,
    /// How the surface is drawn; `None` leaves the volume invisible, for a game that draws its own.
    pub look: Option<crate::water::WaterLook>,
    /// Added to a point before the waves are read there: keeps the pattern in place when the origin of the world
    /// moves ([`crate::origin`]).
    pub pattern: Vec3,
}

impl Water {
    /// Amplitude, length, speed and unit heading of the main wave, with unusable numbers replaced.
    pub(crate) fn wave_shape(&self) -> (f32, f32, f32, Vec3) {
        let Some(waves) = self.waves else { return (0.0, 1.0, 0.0, Vec3::X) };
        let length = if waves.length.is_finite() && waves.length > MIN_WAVE_LENGTH { waves.length } else { MIN_WAVE_LENGTH };
        let heading = Vec3::new(waves.direction.x, 0.0, waves.direction.z);
        let heading = if heading.length_squared() > MIN_DIRECTION { heading.normalize() } else { Vec3::X };
        let speed = if waves.speed.is_finite() { waves.speed } else { 0.0 };
        (waves.amplitude, length, speed, heading)
    }

    /// Top surface height at `(x, z)` and simulation time `time` (s). A flat volume returns `level`.
    pub fn height(&self, x: f32, z: f32, time: f32) -> f32 {
        if self.waves.is_none() {
            return self.level;
        }
        if !x.is_finite() || !z.is_finite() || !time.is_finite() {
            return self.level;
        }
        let (amplitude, length, speed, heading) = self.wave_shape();
        let (x, z) = (x + self.pattern.x, z + self.pattern.z);
        let mut height = self.level;
        for i in 0..WAVE_COUNT {
            let (sin, cos) = WAVE_TURNS[i].sin_cos();
            let dir = Vec3::new(heading.x * cos - heading.z * sin, 0.0, heading.x * sin + heading.z * cos);
            let harmonic = length * WAVE_LENGTHS[i];
            let k = std::f32::consts::TAU / harmonic;
            let phase = k * (dir.x * x + dir.z * z - speed * WAVE_SPEEDS[i] * time);
            height += amplitude * WAVE_AMPLITUDES[i] * phase.sin();
        }
        height
    }

    /// Whether `(x, z)` is inside the volume's horizontal footprint.
    pub fn contains_xz(&self, x: f32, z: f32) -> bool {
        x >= self.min.x && x <= self.max.x && z >= self.min.z && z <= self.max.z
    }
}

/// A body entered or left a water volume during the last physics step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterEvent {
    pub object: ObjectId,
    /// Handle of the water volume (the value `physics.water` returned).
    pub water: u64,
    /// `true` on entry, `false` when the body is dry again.
    pub entered: bool,
}

/// What a query (ray, overlap, sweep) looks at.
pub use spark_types::QueryOptions;

/// How a joint lets its two bodies move. Axes and limits are those of the frames of the [`Joint`] (the free axis is X).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointKind {
    /// Glued together.
    Fixed,
    /// Turns around one axis (doors, wheels). Limits in radians.
    Hinge { limits: Option<[f32; 2]> },
    /// Slides along one axis (pistons, drawers). Limits in meters.
    Slider { limits: Option<[f32; 2]> },
    /// Turns freely around the anchor (chains, ragdolls).
    Ball,
    /// A ball with a cone-and-twist limit, and optionally a position motor that drives the bone back to rest
    /// (ragdoll limbs).
    Cone { limits: BallLimits, motor: Option<BallMotor> },
    /// The anchors are never further apart than this.
    Rope { length: f32 },
    /// Pulls the anchors to a distance.
    Spring { length: f32, stiffness: f32, damping: f32 },
    /// Every axis by itself: x, y, z, then the turns around them.
    Axes([AxisRule; 6]),
}

/// How a [`JointKind::Axes`] moves along or around one axis. Distances are metres, turns radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AxisRule {
    pub limit: AxisLimit,
    pub drive: Option<AxisDrive>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AxisLimit {
    #[default]
    Locked,
    Free,
    Range([f32; 2]),
}

/// Brings an axis to a place, to a speed, or both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisDrive {
    pub position: f32,
    pub speed: f32,
    pub stiffness: f32,
    pub damping: f32,
    /// Strongest force (N) or torque (N m).
    pub force: f32,
}

/// A joint that was pulled apart during the last physics step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointBreak {
    pub joint: u64,
    pub a: ObjectId,
    pub b: ObjectId,
    /// What tore it (N, or N m when it was twisted off).
    pub force: f32,
}

/// How far a [`JointKind::Cone`] lets its bone move, in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BallLimits {
    /// Maximum swing away from the parent's direction (the cone half-angle).
    pub swing: f32,
    /// Maximum twist around the bone's own axis (the free X axis of the joint frame).
    pub twist: f32,
}

/// Drives a [`JointKind::Cone`] back to its rest orientation (powered ragdoll / getting up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BallMotor {
    /// Spring stiffness in N m per radian.
    pub stiffness: f32,
    /// Damping in N m per radian per second.
    pub damping: f32,
    /// Strongest torque the motor may use, in N m.
    pub max_force: f32,
}

/// Cone limits of a bone whose name does not match a body part: a generic limb.
const LIMB_LIMITS: BallLimits = BallLimits { swing: 0.8, twist: 0.5 };
/// Hips and root: the body's mass hangs from here, so it barely swings.
const HIPS_LIMITS: BallLimits = BallLimits { swing: 0.35, twist: 0.3 };
/// Spine, chest and torso: a slight bend, almost no twisting.
const SPINE_LIMITS: BallLimits = BallLimits { swing: 0.35, twist: 0.25 };
/// Neck: enough to look around but not enough to fold the head into the chest.
const NECK_LIMITS: BallLimits = BallLimits { swing: 0.5, twist: 0.4 };
/// Head: turns freely on the neck.
const HEAD_LIMITS: BallLimits = BallLimits { swing: 0.7, twist: 0.6 };
/// Shoulder and clavicle: the socket turns less than the arm below it.
const SHOULDER_LIMITS: BallLimits = BallLimits { swing: 0.6, twist: 0.4 };
/// Upper arm: a real shoulder reaches almost straight up and rotates freely.
const ARM_LIMITS: BallLimits = BallLimits { swing: 1.6, twist: 0.9 };
/// Forearm: mostly one hinge, limited twist at the elbow.
const FOREARM_LIMITS: BallLimits = BallLimits { swing: 1.4, twist: 0.5 };
/// Hand and wrist: nearly a ball, so it does not jam into the forearm.
const HAND_LIMITS: BallLimits = BallLimits { swing: 0.9, twist: 0.7 };
/// Thigh: a wide hip cone for walking and sitting.
const THIGH_LIMITS: BallLimits = BallLimits { swing: 1.4, twist: 0.8 };
/// Shin and knee: bends far, but barely rotates around its own axis.
const SHIN_LIMITS: BallLimits = BallLimits { swing: 1.2, twist: 0.3 };
/// Foot and ankle: enough to land flat, no full rotation.
const FOOT_LIMITS: BallLimits = BallLimits { swing: 0.7, twist: 0.4 };

/// Limits a ragdoll bone gets when the options do not name it. Names follow the usual rig conventions (`spine`,
/// `upper_arm.L`, `mixamorig:LeftUpLeg`, `Bip01 Head`): lower case, punctuation removed, body part matched.
pub fn default_limits(bone: &str) -> BallLimits {
    let name: String = bone.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(|c| c.to_lowercase()).collect();
    if name.contains("head") {
        HEAD_LIMITS
    } else if name.contains("neck") {
        NECK_LIMITS
    } else if name.contains("clavicle") || name.contains("shoulder") {
        SHOULDER_LIMITS
    } else if name.contains("forearm") || name.contains("lowerarm") || name.contains("elbow") {
        FOREARM_LIMITS
    } else if name.contains("hand") || name.contains("wrist") {
        HAND_LIMITS
    } else if name.contains("upperarm") || name.contains("arm") {
        ARM_LIMITS
    } else if name.contains("thigh") || name.contains("upperleg") || name.contains("upleg") {
        THIGH_LIMITS
    } else if name.contains("shin") || name.contains("lowerleg") || name.contains("calf") || name.contains("knee") {
        SHIN_LIMITS
    } else if name.contains("leg") {
        // Mixamo names the shin "LeftLeg"; a bare "leg" is closer to a knee than to a hip.
        SHIN_LIMITS
    } else if name.contains("foot") || name.contains("ankle") {
        FOOT_LIMITS
    } else if name.contains("spine") || name.contains("chest") || name.contains("torso") {
        SPINE_LIMITS
    } else if name.contains("hip") || name.contains("pelvis") || name.contains("root") {
        HIPS_LIMITS
    } else {
        LIMB_LIMITS
    }
}

/// Drives the free axis of a hinge (rad/s) or slider (m/s).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JointMotor {
    pub speed: f32,
    /// Strongest torque (N m) or force (N) it may use.
    pub force: f32,
}

/// Connects the bodies of two objects. Frames are relative to the object (position in meters, not scaled).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joint {
    pub a: ObjectId,
    pub b: ObjectId,
    pub kind: JointKind,
    pub frame_a: (Vec3, Quat),
    pub frame_b: (Vec3, Quat),
    pub motor: Option<JointMotor>,
    /// The two bodies still collide with each other.
    pub collide: bool,
    /// Solves the joint as one articulation with its neighbours: a long chain stays together under load.
    /// `a` is the parent link; the backend falls back to an impulse joint when rapier cannot articulate them.
    pub multibody: bool,
    /// Constraint softness, 0 = rigid and 1 = soft. `None` keeps rapier's rigid default (1e6 Hz).
    pub softness: Option<f32>,
    /// Force (N) and torque (N m) that tear it; infinite = nothing does. Such a joint is not a `multibody`.
    pub strength: [f32; 2],
}

impl Joint {
    /// A joint at a point of the world, with the bodies where they are now. `axis` is the free axis (world space).
    pub fn at(world: &World, a: ObjectId, b: ObjectId, kind: JointKind, anchor: Vec3, axis: Vec3) -> Result<Self, String> {
        let turn = Quat::from_rotation_arc(Vec3::X, axis.normalize_or(Vec3::X));
        let frame = |id: ObjectId| -> Result<(Vec3, Quat), String> {
            let o = world.scene.get(id).ok_or("joint: object does not exist")?;
            let body = o.body.as_ref().ok_or("joint: both objects need a body")?;
            let (rot, pos) = if body.colliders.is_empty() {
                let (_, rot, pos) = world.scene.world_parts(id);
                (rot, pos)
            } else {
                (world.scene.rigid_rotation(id), world.scene.world_position(id))
            };
            let inv = rot.inverse();
            Ok((inv * (anchor - pos), (inv * turn).normalize()))
        };
        if a == b {
            return Err("joint: an object cannot be joined to itself".into());
        }
        Ok(Self {
            a,
            b,
            kind,
            frame_a: frame(a)?,
            frame_b: frame(b)?,
            motor: None,
            collide: false,
            multibody: false,
            softness: None,
            strength: [f32::INFINITY; 2],
        })
    }
}

/// A physics engine plugged into the world (see `spark-physics`).
/// `Send`: a world (and its backends) may be built on one thread and used on another (the editor builds its preview off
/// the UI thread).
pub trait PhysicsBackend: Send + Sync {
    /// Syncs bodies from the scene, simulates `dt` seconds, writes transforms/velocities back and
    /// queues collision events with [`Physics::push_event`].
    fn step(&mut self, world: &mut World, dt: f32);
    /// Brings bodies and colliders in line with the scene for queries, without simulating (nothing moves, no events, forces
    /// and impulses stay for the next step).
    fn sync(&mut self, _world: &mut World) {}
    /// The failure of the last [`PhysicsBackend::step`] / [`PhysicsBackend::sync`], once (a collision layer beyond
    /// [`MAX_LAYERS`]). The core returns it to the caller instead of letting the backend alias the layer.
    fn take_error(&mut self) -> Option<String> {
        None
    }
    /// Casts a ray against the state of the last step. `dir` doesn't need to be normalized.
    fn raycast(&self, origin: Vec3, dir: Vec3, max_distance: f32, ignore: Option<ObjectId>) -> Option<RayHit>;
    /// [`PhysicsBackend::raycast`] with options.
    fn raycast_with(&self, origin: Vec3, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Option<RayHit> {
        self.raycast(origin, dir, max_distance, opts.ignore)
    }
    /// Every body a ray goes through, nearest first.
    fn raycast_all(&self, _origin: Vec3, _dir: Vec3, _max_distance: f32, _opts: &QueryOptions) -> Vec<RayHit> {
        Vec::new()
    }
    /// The objects whose colliders touch a shape.
    fn overlap(&self, _shape: Shape, _position: Vec3, _rotation: Quat, _opts: &QueryOptions) -> Vec<ObjectId> {
        Vec::new()
    }
    /// Moves a shape along a line until it touches something.
    fn sweep(&self, _shape: Shape, _from: Vec3, _rotation: Quat, _dir: Vec3, _max_distance: f32, _opts: &QueryOptions) -> Option<RayHit> {
        None
    }
    /// Drops every body (scene reset / hot reload).
    fn clear(&mut self);
    /// Adds `by` to the place of every body, because the whole world moved: nothing wakes up, starts or stops
    /// touching. A backend without it gets the new places at the next [`PhysicsBackend::sync`].
    fn shift(&mut self, _by: Vec3) {}
    /// Queries see these bodies where the scene has them now; the bodies themselves stay (see [`crate::rewind`]).
    fn show(&mut self, _scene: &crate::Scene, _ids: &[ObjectId]) {}
    /// The end of [`PhysicsBackend::show`]: queries see them where they are.
    fn hide(&mut self, _ids: &[ObjectId]) {}
    /// Collide-and-slide for the body of `id` placed at `position` / `rotation` (world space).
    /// `None` if the object has no simulated body yet.
    fn move_character(&self, _id: ObjectId, _position: Vec3, _rotation: Quat, _desired: Vec3, _dt: f32) -> Option<CharacterMove> {
        None
    }
    /// Configurable variant; custom backends may implement their own controller.
    fn move_character_configured(
        &self,
        id: ObjectId,
        position: Vec3,
        rotation: Quat,
        desired: Vec3,
        dt: f32,
        _options: &CharacterConfig,
    ) -> Option<CharacterMove> {
        self.move_character(id, position, rotation, desired, dt)
    }
    /// Mass of a simulated body in kg (`None` when it is unknown or has no body).
    fn body_mass(&self, _id: ObjectId) -> Option<f32> {
        None
    }
}

/// Character-controller dimensions are in world units; slopes are radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterConfig {
    pub up: Vec3,
    pub step_height: f32,
    pub step_width: f32,
    pub snap: f32,
    pub max_slope: f32,
    pub slide_slope: f32,
    pub include_dynamic: bool,
    pub slide: bool,
    /// Sweep a capsule of this radius instead of the body's collider (a crouching character).
    pub radius: Option<f32>,
    /// Sweep a capsule of this height instead of the body's collider.
    pub height: Option<f32>,
    /// Let the controller carry the sweep along a moving kinematic platform (rapier reads the body's
    /// previous-step velocity). A caller that adds the platform shift to `desired` itself sets this to
    /// `false` to avoid carrying twice.
    pub platform_carry: bool,
    /// Falls through platforms that let things pass from below.
    pub drop: bool,
}

impl Default for CharacterConfig {
    fn default() -> Self {
        Self {
            up: Vec3::Y,
            step_height: 0.35,
            step_width: 0.15,
            snap: 0.25,
            max_slope: 50f32.to_radians(),
            slide_slope: 40f32.to_radians(),
            include_dynamic: false,
            slide: true,
            radius: None,
            height: None,
            platform_carry: true,
            drop: false,
        }
    }
}

/// Result of [`Physics::move_character`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMove {
    /// The movement that is actually possible (slides along walls, climbs small steps).
    pub translation: Vec3,
    /// Standing on something after the move.
    pub grounded: bool,
}

/// How [`spawn_ragdoll`] builds the bodies of a skinned model.
#[derive(Clone, Debug, PartialEq)]
pub struct RagdollOptions {
    /// Collision layer of every bone body (empty = `"default"`, at most 32 names in the world).
    pub layer: String,
    /// Surface friction of the bones.
    pub friction: f32,
    /// 0 = no bounce, 1 = perfectly elastic.
    pub bounciness: f32,
    /// Radius of the capsule-shaped bones in world units.
    pub radius: f32,
    /// Joined bones still collide with each other.
    pub collide: bool,
    /// Per-bone overrides of the cone limits, keyed by bone name. A bone that is not named uses
    /// [`default_limits`] for its name.
    pub limits: BTreeMap<String, BallLimits>,
}

impl Default for RagdollOptions {
    fn default() -> Self {
        Self { layer: String::new(), friction: 0.6, bounciness: 0.0, radius: 0.08, collide: false, limits: BTreeMap::new() }
    }
}

/// What [`spawn_ragdoll`] made: a dynamic body per skin joint and a cone joint between each bone and its
/// parent bone.
#[derive(Clone, Debug, PartialEq)]
pub struct Ragdoll {
    /// The model root the bodies belong to (not a body itself).
    pub root: ObjectId,
    /// One body per skin joint, in skin order (the first skin that lists it).
    pub bodies: Vec<ObjectId>,
    /// The joints that hold the bones together, in the same order as the bone links.
    pub joints: Vec<u64>,
}

impl Ragdoll {
    /// Powers the joints with `strength` (0 = limp, 1 = full torque), toward the animation pose (stiffens a fall; it does not stand the doll up).
    pub fn drive(&self, world: &mut World, strength: f32) -> Result<(), String> {
        drive_ragdoll(world, self.root, strength)
    }

    /// Removes the ragdoll bodies and blends the bones back to the animation pose over `seconds`; the model's clips
    /// resume afterwards. A second call before the first finishes is an error.
    pub fn recover(&self, world: &mut World, seconds: f32) -> Result<(), String> {
        recover_ragdoll(world, self.root, seconds)
    }

    /// Every live bone is nearly at rest (always true while recovering or after recovery).
    pub fn settled(&self, world: &World) -> bool {
        ragdoll_settled(world, self.root)
    }
}

/// A ragdoll the world is simulating or is blending back to its animation.
#[derive(Clone, Debug)]
pub(crate) struct RagdollState {
    bodies: Vec<ObjectId>,
    joints: Vec<u64>,
    /// Local transforms the animation had when physics took over; recovery blends back to these.
    targets: Vec<(Vec3, Quat, Vec3)>,
    /// Instance speed to restore when recovery ends.
    speed: f32,
    /// How strongly the joints are driven (0 = limp).
    drive: f32,
    /// Seconds since recovery started, or `None` while physics still owns the bones.
    recovery: Option<f32>,
    /// Length of the recovery blend in seconds (0 = snap at once).
    recovery_time: f32,
    /// Local transforms when recovery started (the ragdoll's pose).
    from: Vec<(Vec3, Quat, Vec3)>,
    /// All live bones are below the resting thresholds (kept between the slow velocity checks).
    settled: bool,
    /// The bones already returned to the animation and it plays again.
    recovered: bool,
}

/// A bone slower than this reads as at rest for [`Ragdoll::settled`] (m/s).
const SETTLED_LINEAR_SPEED: f32 = 0.15;
/// A bone spinning slower than this reads as at rest for [`Ragdoll::settled`] (rad/s).
const SETTLED_ANGULAR_SPEED: f32 = 0.3;
/// Joint stiffness at `drive(1)`: strong enough to lift a humanoid limb against gravity.
const DRIVE_STIFFNESS: f32 = 1200.0;
/// Joint damping at `drive(1)`: stops a driven limb from swinging past its rest pose.
const DRIVE_DAMPING: f32 = 80.0;
/// Torque cap at `drive(1)`; limits how violently the bones snap back.
const DRIVE_MAX_FORCE: f32 = 3000.0;

/// Turns the bones of a skinned model into dynamic bodies held by cone joints. The model's clips freeze so physics
/// owns the bones; a bone that already has a body is an error.
pub fn spawn_ragdoll(world: &mut World, model: ObjectId, options: &RagdollOptions) -> Result<Ragdoll, String> {
    if !options.friction.is_finite() || options.friction < 0.0 {
        return Err("ragdoll: friction must be finite and at least 0".into());
    }
    if !options.bounciness.is_finite() || options.bounciness < 0.0 {
        return Err("ragdoll: bounciness must be finite and at least 0".into());
    }
    if !options.radius.is_finite() || options.radius <= 0.0 {
        return Err("ragdoll: radius must be finite and greater than zero".into());
    }
    // A tree that came from a file becomes an animated instance here too.
    if !animation::attach(world, model) {
        return Err("ragdoll: expected a model with a skeleton (spawn one from a model file)".into());
    }
    let Some((model_id, node_objects)) = world.animator.instance(model).map(|i| (i.model, i.nodes.clone())) else {
        return Err("ragdoll: expected a model with a skeleton (spawn one from a model file)".into());
    };
    let Some(data) = world.assets.model(model_id).cloned() else { return Err("ragdoll: the model was unloaded".into()) };
    let mut bones: Vec<usize> = Vec::new();
    for skin in &data.skins {
        for &node in &skin.joints {
            // The instance wrapper marks nodes outside the selected branch or glTF scene.
            // A destroyed bone must still fail validation below.
            if node_objects.get(node) != Some(&model) && !bones.contains(&node) {
                bones.push(node);
            }
        }
    }
    if bones.is_empty() {
        return Err("ragdoll: the model has no skeleton".into());
    }
    let bone_set: BTreeSet<usize> = bones.iter().copied().collect();
    // Everything is checked before the first body exists.
    let mut objects = Vec::with_capacity(bones.len());
    for &node in &bones {
        let id = node_objects.get(node).copied().ok_or("ragdoll: the skeleton does not match the model nodes")?;
        let o = world.scene.get(id).ok_or("ragdoll: a bone was destroyed")?;
        if o.body.is_some() {
            return Err(format!("ragdoll: bone '{}' already has a body", o.name));
        }
        if o.body2d.is_some() {
            return Err(format!("ragdoll: bone '{}' has a 2D body", o.name));
        }
        objects.push(id);
    }
    // Check and claim in one step: the bodies created below must stay inside the 32-name budget.
    world.physics.claim_layer(&options.layer).map_err(|e| format!("ragdoll: {e}"))?;

    let bone_names: Vec<String> = objects.iter().filter_map(|&id| world.scene.get(id).map(|o| o.name.clone())).collect();
    for bone in options.limits.keys() {
        if !bone_names.iter().any(|name| name == bone) {
            return Err(format!("ragdoll: no bone named '{bone}' (bones: {})", bone_names.join(", ")));
        }
    }
    // Velocity of the pose the animation is carrying right now, before physics takes the bones over.
    let velocities = animation::bone_velocities(world, model);
    let speed = world.animator.instance(model).map(|i| i.speed).unwrap_or(1.0);
    let mut targets = Vec::with_capacity(objects.len());
    for &id in &objects {
        let o = world.scene.get(id).ok_or("ragdoll: a bone was destroyed")?;
        targets.push((o.transform.position, o.transform.rotation, o.transform.scale));
    }
    let (mut world_pos, mut world_rot, mut world_scale) = (Vec::new(), Vec::new(), Vec::new());
    for &id in &objects {
        let (scale, rot, pos) = world.scene.world_parts(id);
        world_scale.push(scale.max(Vec3::splat(1e-3)).max_element().max(1e-3));
        world_rot.push(rot);
        world_pos.push(pos);
    }
    // Physics owns the bones from here on: freeze the instance so the next update cannot write a pose over the
    // simulated transforms. The tracks stay so recovery can resume them.
    animation::set_speed(world, model, 0.0);
    let index_of: BTreeMap<usize, usize> = bones.iter().enumerate().map(|(i, &node)| (node, i)).collect();
    let mut bodies = Vec::with_capacity(bones.len());
    for (i, &node) in bones.iter().enumerate() {
        let id = objects[i];
        let (pos, rot, scale) = (world_pos[i], world_rot[i], world_scale[i]);
        let radius = options.radius / scale;
        // A ball at the joint fills the gap between limbs; a capsule reaches every child bone.
        let mut parts = vec![ColliderPart { shape: Shape::Sphere { radius }, position: Vec3::ZERO, rotation: Quat::IDENTITY }];
        for &child in &data.nodes[node].children {
            let Some(&j) = index_of.get(&child).filter(|_| bone_set.contains(&child)) else { continue };
            let delta = world_pos[j] - pos;
            let length = delta.length();
            if length < 1e-4 {
                continue;
            }
            let local_dir = (rot.inverse() * (delta / length)).normalize_or(Vec3::Y);
            let local_length = length / scale;
            parts.push(ColliderPart {
                shape: Shape::Capsule { radius, height: local_length.max(2.0 * radius + 1e-4) },
                position: local_dir * (local_length * 0.5),
                rotation: Quat::from_rotation_arc(Vec3::Y, local_dir),
            });
        }
        let mut body = Body::dynamic();
        body.colliders = parts;
        body.layer = options.layer.clone();
        body.friction = options.friction;
        body.bounciness = options.bounciness;
        // Ragdolls should settle instead of twitching until the heat death of the level.
        body.linear_damping = 0.05;
        body.angular_damping = 0.5;
        if let Some((linear, angular)) = velocities.get(&node) {
            body.velocity = *linear;
            body.angular_velocity = *angular;
        }
        world.scene[id].body = Some(body);
        bodies.push(id);
    }
    let mut joints = Vec::new();
    for (i, &node) in bones.iter().enumerate() {
        for &child in &data.nodes[node].children {
            let Some(&j) = index_of.get(&child).filter(|_| bone_set.contains(&child)) else { continue };
            // The joint's free X axis follows the bone, so AngX is twist and AngY/AngZ are swing.
            let axis = (world_pos[j] - world_pos[i]).normalize_or(Vec3::Y);
            let bone = world.scene.get(objects[j]).map(|o| o.name.clone()).unwrap_or_default();
            let limits = options.limits.get(&bone).copied().unwrap_or_else(|| default_limits(&bone));
            let kind = JointKind::Cone { limits, motor: None };
            let mut joint = Joint::at(world, objects[i], objects[j], kind, world_pos[j], axis)?;
            joint.collide = options.collide;
            joints.push(world.physics.add_joint(joint));
        }
    }
    world.physics.ragdolls.insert(
        model,
        RagdollState {
            bodies: bodies.clone(),
            joints: joints.clone(),
            targets,
            speed,
            drive: 0.0,
            recovery: None,
            recovery_time: 0.0,
            from: Vec::new(),
            settled: false,
            recovered: false,
        },
    );
    Ok(Ragdoll { root: model, bodies, joints })
}

/// Sets the drive of an existing ragdoll: 0 lets it fall limp, 1 powers every joint back to its rest orientation.
pub fn drive_ragdoll(world: &mut World, root: ObjectId, strength: f32) -> Result<(), String> {
    if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
        return Err("ragdoll: drive strength must be a finite number from 0 to 1".into());
    }
    let Some(state) = world.physics.ragdolls.get(&root) else { return Err("ragdoll: no ragdoll on this model root".into()) };
    if state.recovery.is_some() || state.recovered {
        return Err("ragdoll: it is already recovering to its animation".into());
    }
    if (state.drive - strength).abs() <= f32::EPSILON {
        return Ok(());
    }
    let joints = state.joints.clone();
    let motor = (strength > 0.0).then_some(BallMotor {
        stiffness: strength * DRIVE_STIFFNESS,
        damping: strength * DRIVE_DAMPING,
        max_force: strength * DRIVE_MAX_FORCE,
    });
    for id in joints {
        if let Some(joint) = world.physics.joint_mut(id)
            && let JointKind::Cone { motor: slot, .. } = &mut joint.kind
        {
            *slot = motor;
        }
    }
    if let Some(state) = world.physics.ragdolls.get_mut(&root) {
        state.drive = strength;
    }
    Ok(())
}

/// Removes the ragdoll bodies now and blends the bones back to the animation pose over `seconds`; the clips resume at
/// the end. `seconds` = 0 snaps at the next step.
pub fn recover_ragdoll(world: &mut World, root: ObjectId, seconds: f32) -> Result<(), String> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err("ragdoll: recovery time must be a finite number of seconds, 0 or more".into());
    }
    let Some(state) = world.physics.ragdolls.get(&root) else { return Err("ragdoll: no ragdoll on this model root".into()) };
    if state.recovery.is_some() || state.recovered {
        return Err("ragdoll: it is already recovering to its animation".into());
    }
    let (bodies, joints) = (state.bodies.clone(), state.joints.clone());
    let mut from = Vec::with_capacity(bodies.len());
    for &id in &bodies {
        let Some(o) = world.scene.get(id) else { return Err("ragdoll: a bone was destroyed".into()) };
        from.push((o.transform.position, o.transform.rotation, o.transform.scale));
        if let Some(o) = world.scene.get_mut(id) {
            o.body = None;
        }
    }
    for id in joints {
        world.physics.remove_joint(id);
    }
    if let Some(state) = world.physics.ragdolls.get_mut(&root) {
        state.from = from;
        state.recovery = Some(0.0);
        state.recovery_time = seconds;
        state.settled = true;
    }
    Ok(())
}

/// Simulation and the recovery blend both own the bone transforms, even between fixed steps.
pub(crate) fn ragdoll_owns_pose(world: &World, root: ObjectId) -> bool {
    world.physics.ragdolls.get(&root).is_some_and(|state| !state.recovered)
}

/// Every live bone of the ragdoll is nearly at rest (also true while it recovers and after it did).
pub fn ragdoll_settled(world: &World, root: ObjectId) -> bool {
    world.physics.ragdolls.get(&root).is_none_or(|state| state.settled || state.recovered || state.recovery.is_some())
}

/// Standard smoothstep: starts and ends with no velocity, so the blend into the animation does not jerk.
fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Blends recovering ragdolls towards their animation pose before the solver runs, and finishes a recovery.
fn advance_ragdoll_recovery(world: &mut World, dt: f32) {
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let roots: Vec<ObjectId> = world.physics.ragdolls.keys().copied().collect();
    for root in roots {
        let Some(state) = world.physics.ragdolls.get(&root) else { continue };
        let (Some(elapsed), false) = (state.recovery, state.recovered) else { continue };
        let (bodies, from, targets) = (state.bodies.clone(), state.from.clone(), state.targets.clone());
        let (duration, speed) = (state.recovery_time, state.speed);
        let time = elapsed + dt;
        let done = duration <= 0.0 || time >= duration || bodies.is_empty();
        let k = smoothstep(if duration > 0.0 { time / duration } else { 1.0 });
        for (i, &id) in bodies.iter().enumerate() {
            let Some(&(to_t, to_r, to_s)) = targets.get(i) else { continue };
            let (from_t, from_r, from_s) = from.get(i).copied().unwrap_or((to_t, to_r, to_s));
            let Some(o) = world.scene.get_mut(id) else { continue };
            o.transform.position = from_t.lerp(to_t, k);
            o.transform.rotation = from_r.slerp(to_r, k).normalize();
            o.transform.scale = from_s.lerp(to_s, k);
        }
        if done {
            if let Some(state) = world.physics.ragdolls.get_mut(&root) {
                state.recovery = Some(time);
                state.recovered = true;
                state.settled = true;
            }
            animation::set_speed(world, root, speed);
            animation::skin(world, root);
        } else if let Some(state) = world.physics.ragdolls.get_mut(&root) {
            state.recovery = Some(time);
            // Without a solver step there is no post-step skinning, but recovery still moves the bones.
            if !world.physics.enabled || world.physics.backend.is_none() {
                animation::skin(world, root);
            }
        }
    }
}

/// Recomputes [`Ragdoll::settled`] from the velocities the last step wrote.
fn update_ragdoll_settled(world: &mut World) {
    for state in world.physics.ragdolls.values_mut() {
        if state.recovered || state.recovery.is_some() {
            state.settled = true;
            continue;
        }
        state.settled = state.bodies.iter().all(|&id| {
            world.scene.get(id).and_then(|o| o.body.as_ref()).is_none_or(|body| {
                body.velocity.length_squared() <= SETTLED_LINEAR_SPEED * SETTLED_LINEAR_SPEED
                    && body.angular_velocity.length_squared() <= SETTLED_ANGULAR_SPEED * SETTLED_ANGULAR_SPEED
            })
        });
    }
}

/// How many past collisions [`Physics::recent`] keeps.
pub const RECENT_COLLISIONS: usize = 64;

/// Physics settings, events and the backend.
pub struct Physics {
    pub gravity: Vec3,
    /// Pause the simulation without removing bodies.
    pub enabled: bool,
    /// Collisions from the steps of the current frame. Cleared at the start of every frame.
    pub events: Vec<Collision>,
    /// The last [`RECENT_COLLISIONS`] collisions of earlier frames with the frame they happened in (for inspection:
    /// `events` is empty again at the start of every frame).
    pub recent: std::collections::VecDeque<(u64, Collision)>,
    /// Joints by number; destroying either endpoint retires the handle immediately.
    joints: BTreeMap<u64, Joint>,
    next_joint: u64,
    /// Pairs of layers (sorted names) that do not collide.
    ignored: BTreeSet<(String, String)>,
    /// Every collision layer name this world has handed out, in bit order (`"default"` first). It never shrinks
    /// while the world lives: destroying the last body of a layer keeps its bit taken until [`Physics::clear`].
    layers: Vec<String>,
    /// Ragdolls by model root. Their meshes are skinned again after every step unless they already recovered.
    ragdolls: BTreeMap<ObjectId, RagdollState>,
    /// Ropes by handle: chains of capsule bodies drawn as one tube (`crate::rope`).
    pub(crate) ropes: BTreeMap<u64, crate::rope::Rope>,
    pub(crate) next_rope: u64,
    /// Only cloths following live nodes need to publish again after the animation pose.
    pub(crate) posed_cloths: BTreeSet<ObjectId>,
    pub soft: crate::soft::SoftBodies,
    /// Water volumes by handle. Made by code, like joints.
    waters: BTreeMap<u64, Water>,
    next_water: u64,
    /// Simulation time waves use. Advances with the fixed physics steps only, never with the wall clock.
    water_time: f32,
    /// Bodies that entered or left water during the last step.
    water_events: Vec<WaterEvent>,
    breaks: Vec<JointBreak>,
    /// The bodies with a [`ForceZone`], as of the last sync. Kept by the backend.
    pub zones: Vec<ObjectId>,
    /// What bodies can be made of.
    pub surfaces: crate::surface::Surfaces,
    backend: Option<Box<dyn PhysicsBackend>>,
    /// The [`crate::scene::Scene::revision`] the backend was last synced at, while nothing in here changed since:
    /// [`sync`] skips the work when it still matches, so a script's hundred raycasts in one frame sync once.
    synced_at: Option<u64>,
    /// Between [`Physics::show`] and [`Physics::hide`].
    rewound: bool,
}

impl Default for Physics {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            enabled: true,
            events: Vec::new(),
            recent: std::collections::VecDeque::new(),
            joints: BTreeMap::new(),
            next_joint: 0,
            ignored: BTreeSet::new(),
            layers: vec!["default".into()],
            ragdolls: BTreeMap::new(),
            ropes: BTreeMap::new(),
            next_rope: 0,
            posed_cloths: BTreeSet::new(),
            soft: Default::default(),
            waters: BTreeMap::new(),
            next_water: 0,
            water_time: 0.0,
            water_events: Vec::new(),
            breaks: Vec::new(),
            zones: Vec::new(),
            surfaces: Default::default(),
            backend: None,
            synced_at: None,
            rewound: false,
        }
    }
}

impl std::fmt::Debug for Physics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Physics")
            .field("gravity", &self.gravity)
            .field("enabled", &self.enabled)
            .field("events", &self.events.len())
            .field("backend", &self.backend.is_some())
            .finish()
    }
}

impl Physics {
    pub(crate) fn is_rewound(&self) -> bool {
        self.rewound
    }

    pub(crate) fn show(&mut self, scene: &crate::Scene, ids: &[ObjectId]) {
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

    pub(crate) fn shift(&mut self, by: Vec3) {
        for water in self.waters.values_mut() {
            water.min += by;
            water.max += by;
            water.level += by.y;
            water.pattern -= by;
        }
        if let Some(backend) = &mut self.backend {
            backend.shift(by);
        }
        self.synced_at = None;
    }

    pub(crate) fn prune_joints(&mut self, scene: &crate::scene::Scene) {
        self.joints.retain(|_, j| scene.contains(j.a) && scene.contains(j.b));
    }

    pub(crate) fn remove_object(&mut self, id: ObjectId) {
        self.ragdolls.remove(&id);
        self.posed_cloths.remove(&id);
        self.soft.remove(id);
    }
    /// Moves the collisions of the frame that just ended into [`Physics::recent`] and clears `events` (frame runner).
    pub(crate) fn end_frame_events(&mut self, frame: u64) {
        for e in self.events.drain(..) {
            if self.recent.len() == RECENT_COLLISIONS {
                self.recent.pop_front();
            }
            self.recent.push_back((frame, e));
        }
        // Water events are only delivered to scripts; a step whose frame ended before a script ran drops them.
        self.water_events.clear();
        self.breaks.clear();
    }

    /// Queues one collision for this frame. The backend pushes; the script host drains with [`Physics::take_events`].
    pub fn push_event(&mut self, event: Collision) {
        self.events.push(event);
    }

    /// Takes this frame's collisions, leaving the list empty.
    pub fn take_events(&mut self) -> Vec<Collision> {
        std::mem::take(&mut self.events)
    }

    /// The next [`sync`] looks at everything again.
    pub fn touch(&mut self) {
        self.synced_at = None;
    }

    pub fn set_backend(&mut self, backend: Box<dyn PhysicsBackend>) {
        self.synced_at = None;
        self.backend = Some(backend);
    }

    pub fn has_backend(&self) -> bool {
        self.backend.is_some()
    }

    /// First body hit by the ray (state of the last physics step). `None` without a backend.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_distance: f32, ignore: Option<ObjectId>) -> Option<RayHit> {
        self.backend.as_ref()?.raycast(origin, dir, max_distance, ignore)
    }

    /// First body hit by the ray, with options.
    pub fn raycast_with(&self, origin: Vec3, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Option<RayHit> {
        self.backend.as_ref()?.raycast_with(origin, dir, max_distance, opts)
    }

    /// Every body the ray goes through, nearest first.
    pub fn raycast_all(&self, origin: Vec3, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Vec<RayHit> {
        self.backend.as_ref().map(|b| b.raycast_all(origin, dir, max_distance, opts)).unwrap_or_default()
    }

    /// The objects whose colliders touch the shape (state of the last physics step), in object order.
    pub fn overlap(&self, shape: Shape, position: Vec3, rotation: Quat, opts: &QueryOptions) -> Vec<ObjectId> {
        self.backend.as_ref().map(|b| b.overlap(shape, position, rotation, opts)).unwrap_or_default()
    }

    /// Moves the shape from `from` along `dir` until it touches a body: the hit point, its normal and how far it went.
    pub fn sweep(&self, shape: Shape, from: Vec3, rotation: Quat, dir: Vec3, max_distance: f32, opts: &QueryOptions) -> Option<RayHit> {
        self.backend.as_ref()?.sweep(shape, from, rotation, dir, max_distance, opts)
    }

    /// Adds a joint; the number stays valid until it is removed (or one of its objects is destroyed).
    pub fn add_joint(&mut self, joint: Joint) -> u64 {
        self.synced_at = None;
        self.next_joint += 1;
        self.joints.insert(self.next_joint, joint);
        self.next_joint
    }

    pub fn joint(&self, id: u64) -> Option<&Joint> {
        self.joints.get(&id)
    }

    pub fn joint_mut(&mut self, id: u64) -> Option<&mut Joint> {
        self.synced_at = None;
        self.joints.get_mut(&id)
    }

    pub fn remove_joint(&mut self, id: u64) -> bool {
        self.synced_at = None;
        self.joints.remove(&id).is_some()
    }

    /// Tears a joint and tells the scripts.
    pub fn break_joint(&mut self, id: u64, force: f32) {
        if let Some(j) = self.joints.remove(&id) {
            self.synced_at = None;
            self.breaks.push(JointBreak { joint: id, a: j.a, b: j.b, force });
        }
    }

    /// Joints that broke during the last steps.
    pub fn take_breaks(&mut self) -> Vec<JointBreak> {
        std::mem::take(&mut self.breaks)
    }

    pub fn joints(&self) -> impl Iterator<Item = (u64, &Joint)> {
        self.joints.iter().map(|(id, j)| (*id, j))
    }

    /// Stores a rope built by [`crate::rope::spawn`].
    pub(crate) fn add_rope(&mut self, rope: crate::rope::Rope) -> u64 {
        self.next_rope += 1;
        self.ropes.insert(self.next_rope, rope);
        self.next_rope
    }

    /// A live rope by handle (see `Rope::length`, `Rope::tension`).
    pub fn rope(&self, id: u64) -> Option<&crate::rope::Rope> {
        self.ropes.get(&id)
    }

    pub fn rope_mut(&mut self, id: u64) -> Option<&mut crate::rope::Rope> {
        self.ropes.get_mut(&id)
    }

    /// The live ropes by handle.
    pub fn ropes(&self) -> impl Iterator<Item = (u64, &crate::rope::Rope)> {
        self.ropes.iter().map(|(id, rope)| (*id, rope))
    }

    /// Adds a water volume; the handle stays valid until it is removed (or the world is cleared).
    pub fn add_water(&mut self, water: Water) -> u64 {
        self.next_water += 1;
        self.waters.insert(self.next_water, water);
        self.next_water
    }

    pub fn water(&self, id: u64) -> Option<&Water> {
        self.waters.get(&id)
    }

    pub fn water_mut(&mut self, id: u64) -> Option<&mut Water> {
        self.waters.get_mut(&id)
    }

    pub fn remove_water(&mut self, id: u64) -> bool {
        self.waters.remove(&id).is_some()
    }

    /// Every water volume by handle, in creation order.
    pub fn waters(&self) -> impl Iterator<Item = (u64, &Water)> {
        self.waters.iter().map(|(id, w)| (*id, w))
    }

    /// Simulation time the wave sums use (s).
    pub fn water_time(&self) -> f32 {
        self.water_time
    }

    /// Top surface height of a water volume at `(x, z)`, with its waves at the current simulation time.
    pub fn water_height(&self, id: u64, x: f32, z: f32) -> Option<f32> {
        self.water(id).map(|w| w.height(x, z, self.water_time))
    }

    /// Queues a water event for the next script stage (the backend calls this).
    pub fn push_water_event(&mut self, event: WaterEvent) {
        self.water_events.push(event);
    }

    /// Takes this step's water events, leaving the list empty.
    pub fn take_water_events(&mut self) -> Vec<WaterEvent> {
        std::mem::take(&mut self.water_events)
    }

    /// Every collision layer this world has handed out, in bit order (`"default"` first). Independent of live bodies:
    /// destroying the last body of a layer keeps its bit taken until [`Physics::clear`].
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
                return Err(format!("layer '{name}' would exceed the {MAX_LAYERS} collision layers"));
            }
            names.push(name.to_string());
        }
        Ok(())
    }

    /// Hands `added` out to the world. Call [`Physics::check_new_layers`] first: a full table is not exceeded.
    pub fn claim_layers(&mut self, added: &[&str]) {
        self.synced_at = None;
        for layer in added {
            let name = layer_name(layer);
            if !self.layers.iter().any(|l| l == name) && self.layers.len() < MAX_LAYERS {
                self.layers.push(name.to_string());
            }
        }
    }

    /// Checks and hands out one layer (a body or a `layers_collide` pair).
    pub fn claim_layer(&mut self, layer: &str) -> Result<(), String> {
        self.synced_at = None;
        self.check_new_layers(&[layer])?;
        self.claim_layers(&[layer]);
        Ok(())
    }

    /// Whether bodies of two layers collide (they do by default).
    pub fn set_layers_collide(&mut self, a: &str, b: &str, collide: bool) {
        self.synced_at = None;
        let pair = layer_pair(a, b);
        if collide {
            self.ignored.remove(&pair);
        } else {
            self.ignored.insert(pair);
        }
    }

    pub fn layers_collide(&self, a: &str, b: &str) -> bool {
        !self.ignored.contains(&layer_pair(a, b))
    }

    /// The pairs of layers that do not collide.
    pub fn ignored_layers(&self) -> &BTreeSet<(String, String)> {
        &self.ignored
    }

    /// Character-controller movement for a (kinematic) body: how far it can really move by `desired`.
    pub fn move_character(&self, id: ObjectId, position: Vec3, rotation: Quat, desired: Vec3, dt: f32) -> Option<CharacterMove> {
        self.backend.as_ref()?.move_character(id, position, rotation, desired, dt)
    }

    pub fn move_character_configured(
        &self,
        id: ObjectId,
        position: Vec3,
        rotation: Quat,
        desired: Vec3,
        dt: f32,
        options: &CharacterConfig,
    ) -> Option<CharacterMove> {
        if !position.is_finite()
            || !rotation.is_finite()
            || !desired.is_finite()
            || !dt.is_finite()
            || !options.up.is_finite()
            || options.up.length_squared() < 1e-8
            || !options.step_height.is_finite()
            || options.step_height < 0.0
            || !options.step_width.is_finite()
            || options.step_width <= 0.0
            || !options.snap.is_finite()
            || options.snap < 0.0
            || !options.max_slope.is_finite()
            || !options.slide_slope.is_finite()
            || !(0.0..=std::f32::consts::FRAC_PI_2).contains(&options.max_slope)
            || !(0.0..=std::f32::consts::FRAC_PI_2).contains(&options.slide_slope)
            || options.radius.is_some_and(|r| !r.is_finite() || r <= 0.0)
            || options.height.is_some_and(|h| !h.is_finite() || h <= 0.0)
        {
            return None;
        }
        self.backend.as_ref()?.move_character_configured(id, position, rotation, desired, dt, options)
    }

    /// Mass of a simulated body in kg; `None` without a backend or for an object with no body.
    pub fn body_mass(&self, id: ObjectId) -> Option<f32> {
        self.backend.as_ref()?.body_mass(id)
    }

    /// Drops every simulated body, joint and layer rule (keeps gravity and `enabled`).
    pub fn clear(&mut self) {
        self.synced_at = None;
        self.events.clear();
        self.joints.clear();
        self.ignored.clear();
        self.layers = vec!["default".into()];
        self.ragdolls.clear();
        self.ropes.clear();
        self.posed_cloths.clear();
        self.soft.clear();
        self.waters.clear();
        self.next_water = 0;
        self.water_time = 0.0;
        self.water_events.clear();
        if let Some(b) = self.backend.as_mut() {
            b.clear();
        }
    }
}

/// Most collision layers: one bit each in the backend's groups.
pub const MAX_LAYERS: usize = 32;

/// The collision layers of the world: `"default"`, those handed out by [`Physics::layers`], those of bodies, and
/// those named by `layers_collide`. Queries may only name one of these.
pub fn collision_layers(world: &crate::World) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = world.physics.layers().iter().cloned().collect();
    out.insert("default".to_string());
    for (_, o) in world.scene.body_objects() {
        if let Some(b) = &o.body {
            out.insert(layer_name(&b.layer).to_string());
        }
    }
    for (a, b) in world.physics.ignored_layers() {
        out.insert(a.clone());
        out.insert(b.clone());
    }
    out
}

/// A query may only name layers that exist: a misspelled one would find nothing, silently.
pub fn check_query_layers(world: &crate::World, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let known = collision_layers(world);
    for n in names {
        if !known.contains(layer_name(n)) {
            let list: Vec<&str> = known.iter().map(String::as_str).collect();
            let hint = crate::names::closest(n, list.iter().copied()).map(|c| format!(" (did you mean '{c}'?)")).unwrap_or_default();
            return Err(format!("no body is on layer '{n}'{hint}; layers: {}", list.join(", ")));
        }
    }
    Ok(())
}

/// A body may go on `layer` unless it would be layer 33 (the backend has 32 bits).
pub fn check_new_layer(world: &crate::World, layer: &str) -> Result<(), String> {
    world.physics.check_new_layers(&[layer])
}

/// [`check_new_layer`] for several names at once (a document instantiates its nodes together).
pub fn check_new_layers(world: &crate::World, added: &[&str]) -> Result<(), String> {
    world.physics.check_new_layers(added)
}

/// The name of a layer (empty = `"default"`).
pub fn layer_name(layer: &str) -> &str {
    if layer.is_empty() { "default" } else { layer }
}

fn layer_pair(a: &str, b: &str) -> (String, String) {
    let (a, b) = (layer_name(a).to_string(), layer_name(b).to_string());
    if a <= b { (a, b) } else { (b, a) }
}

/// Lets queries see what was spawned, moved or destroyed since the last step.
pub fn sync(world: &mut World) -> Result<(), String> {
    crate::blocks::build::sync(world);
    crate::solid::sync(world);
    // Nothing moved, spawned, died or was reconfigured since the last sync: the backend already matches the scene.
    // In the past the scene is not where the bodies are, and must not move them.
    if world.physics.rewound || world.physics.synced_at == Some(world.scene.revision()) {
        return Ok(());
    }
    let Some(mut backend) = world.physics.backend.take() else { return Ok(()) };
    backend.sync(world);
    let error = backend.take_error();
    world.physics.backend = Some(backend);
    // A failed sync is retried by the next call; a good one is remembered at the revision it left the scene in.
    world.physics.synced_at = error.is_none().then(|| world.scene.revision());
    error.map_or(Ok(()), Err)
}

/// Forgets the last sync, so the next [`sync`] rebuilds the backend's copy (a step moved bodies inside the backend).
pub(crate) fn invalidate_sync(world: &mut World) {
    world.physics.synced_at = None;
}

/// Runs one physics step of `dt` seconds (no-op without a backend or when disabled).
pub fn step(world: &mut World, dt: f32) -> Result<(), String> {
    // A recovering ragdoll leaves the solver: its bodies are gone and the bones head back to the animation pose. That
    // still runs while physics is paused, so `recover` always finishes.
    for root in world.physics.ragdolls.keys().copied().collect::<Vec<_>>() {
        if !world.scene.contains(root) {
            world.physics.ragdolls.remove(&root);
        }
    }
    advance_ragdoll_recovery(world, dt);
    if !world.physics.enabled {
        crate::destruction::step(world, dt);
        return Ok(());
    }
    // Waves and buoyancy read one clock; it advances with the fixed steps, so a replay gives the same surface.
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    world.physics.water_time += dt;
    crate::blocks::build::sync(world);
    crate::solid::sync(world);
    let Some(mut backend) = world.physics.backend.take() else {
        crate::destruction::step(world, dt);
        return Ok(());
    };
    backend.step(world, dt);
    let error = backend.take_error();
    world.physics.backend = Some(backend);
    // The step moved bodies inside the backend and wrote them back: the next query syncs once, from the new poses.
    world.physics.synced_at = None;
    // The step moved the bones of a ragdoll; deform its meshes from those transforms. A recovered one is posed by
    // the animation again, so it is skipped.
    let roots: Vec<ObjectId> = world.physics.ragdolls.iter().filter(|(_, state)| !state.recovered).map(|(root, _)| *root).collect();
    for root in roots {
        animation::skin(world, root);
    }
    update_ragdoll_settled(world);
    // Contact breaks and debris expiry read the collisions of this step, before scripts see them.
    crate::destruction::step(world, dt);
    error.map_or(Ok(()), Err)
}
