//! Authorable, deterministic camera rigs.
//!
//! A [`CameraRig`] owns the scene camera for as long as it is active. The rig is updated once per frame in the
//! `camera_rig` phase: after animation and `late_update` (so the target has its final pose), before particles read the
//! camera. It supports two base modes - [`CameraRigMode::Follow`] and [`CameraRigMode::Orbit`] - and three optional
//! behaviours shared by both: collision (a ray from the target), a smoothstep transition from the camera that was
//! showing, and trauma-based deterministic shake.
//!
//! Damping is frame-rate independent: a position or look point moves by `1 - exp(-dt / tau)` of the remaining
//! distance each frame, so 60 steps of 1/60 s and 30 steps of 1/30 s land on the same point.
//!
//! Same seed, same inputs, same camera: the shake noise is an integer hash of `(seed, channel, time)`, never a random
//! source, and the update order is fixed.

use glam::{EulerRot, Quat, Vec3};

use crate::camera::Camera;
use crate::math::look_rotation;
use crate::physics::{Physics, QueryOptions};
use crate::scene::{ObjectId, Scene};

/// A time constant at or below this many seconds snaps instead of smoothing (it cannot be seen).
const SNAP_DAMPING: f32 = 1e-4;
/// Look-ahead is capped so a teleporting target cannot put the look point kilometres away.
const MAX_LOOK_AHEAD_SPEED: f32 = 1000.0;
/// Shake frequencies above this are jitter faster than a frame can show.
const MAX_SHAKE_FREQUENCY: f32 = 120.0;

/// Default decay of a shake, in trauma per second (a full shake calms down in under a second).
pub const DEFAULT_SHAKE_DECAY: f32 = 1.5;
/// Default shake amplitude in metres at full trauma.
pub const DEFAULT_SHAKE_AMPLITUDE_M: f32 = 0.12;
/// Default shake rotation in degrees at full trauma.
pub const DEFAULT_SHAKE_AMPLITUDE_DEG: f32 = 2.0;
/// Default shake frequency in noise samples per second.
pub const DEFAULT_SHAKE_FREQUENCY: f32 = 10.0;
/// Space (metres) kept between the camera and geometry when collision is on.
pub const DEFAULT_COLLISION_RADIUS: f32 = 0.2;
/// Default follow position time constant in seconds.
pub const DEFAULT_FOLLOW_DAMPING: f32 = 0.15;
/// Default orbit distance in metres.
pub const DEFAULT_ORBIT_DISTANCE: f32 = 6.0;
/// Default orbit pitch above the target, in degrees.
pub const DEFAULT_ORBIT_PITCH_DEG: f32 = 20.0;
/// Default lowest orbit pitch, in degrees.
pub const DEFAULT_ORBIT_MIN_PITCH_DEG: f32 = -85.0;
/// Default highest orbit pitch, in degrees.
pub const DEFAULT_ORBIT_MAX_PITCH_DEG: f32 = 85.0;
/// Default closest orbit distance in metres.
pub const DEFAULT_ORBIT_MIN_DISTANCE: f32 = 0.5;
/// Default farthest orbit distance in metres.
pub const DEFAULT_ORBIT_MAX_DISTANCE: f32 = 100.0;

/// One frame of smoothing: `1 - exp(-dt / tau)`, clamped to `0..=1`.
///
/// `tau <= 0` snaps (`1`); `dt <= 0` changes nothing (`0`). This is the frame-rate-independent form of damping.
pub fn damping_alpha(dt: f32, tau: f32) -> f32 {
    if !dt.is_finite() || dt <= 0.0 {
        return 0.0;
    }
    if !tau.is_finite() || tau <= SNAP_DAMPING {
        return 1.0;
    }
    (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0)
}

/// Moves `current` toward `target` with a time constant of `tau` seconds (frame-rate independent).
pub fn damp(current: Vec3, target: Vec3, tau: f32, dt: f32) -> Vec3 {
    current.lerp(target, damping_alpha(dt, tau))
}

/// What the rig follows and where it sits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CameraRigMode {
    /// Keeps the camera at `target + offset`, looking at the target (plus `look_ahead` seconds of its velocity).
    Follow {
        /// Object whose world position the camera follows.
        target: ObjectId,
        /// World-space offset from the target (0, 2, 6 = above and behind).
        offset: Vec3,
        /// Position time constant in seconds (`0` = no smoothing).
        position_damping: f32,
        /// Look-point time constant in seconds (`0` = no smoothing).
        look_damping: f32,
        /// How many seconds of the target's velocity the look point leads by (`0` = look at the target itself).
        look_ahead: f32,
    },
    /// Circles a target on a sphere. `yaw` and `pitch` are radians; `pitch` is above the horizon.
    Orbit {
        /// Object whose world position the camera circles.
        target: ObjectId,
        /// Distance from the target in metres.
        distance: f32,
        /// Horizontal angle in radians (`0` = behind the target on +Z).
        yaw: f32,
        /// Vertical angle in radians (`0` = level with the target, positive = above).
        pitch: f32,
        /// Lowest pitch the rig may reach, in radians.
        min_pitch: f32,
        /// Highest pitch the rig may reach, in radians.
        max_pitch: f32,
        /// Closest distance in metres.
        min_distance: f32,
        /// Farthest distance in metres.
        max_distance: f32,
    },
}

impl CameraRigMode {
    /// The object the mode follows.
    pub fn target(self) -> ObjectId {
        match self {
            CameraRigMode::Follow { target, .. } | CameraRigMode::Orbit { target, .. } => target,
        }
    }
}

/// Trauma-based shake. `trauma` is 0..1; the visible offset grows with its square (a little hit nudges, a big one
/// shakes), decays linearly by `decay` per second, and comes from a deterministic hash seeded per rig.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shake {
    /// Current trauma, 0..1.
    pub trauma: f32,
    /// Trauma lost per second.
    pub decay: f32,
    /// Offset at full trauma, in metres.
    pub amplitude_m: f32,
    /// Rotation at full trauma, in degrees.
    pub amplitude_deg: f32,
    /// Noise samples per second (higher = faster jitter).
    pub frequency: f32,
    /// Seed of the noise: two rigs with the same seed shake identically.
    pub seed: u64,
    /// Time since the rig was created, in seconds (the noise input).
    time: f32,
}

impl Default for Shake {
    fn default() -> Self {
        Self {
            trauma: 0.0,
            decay: DEFAULT_SHAKE_DECAY,
            amplitude_m: DEFAULT_SHAKE_AMPLITUDE_M,
            amplitude_deg: DEFAULT_SHAKE_AMPLITUDE_DEG,
            frequency: DEFAULT_SHAKE_FREQUENCY,
            seed: 0,
            time: 0.0,
        }
    }
}

impl Shake {
    /// Sets the trauma (clamped to 0..1).
    pub fn set_trauma(&mut self, trauma: f32) {
        self.trauma = if trauma.is_finite() { trauma.clamp(0.0, 1.0) } else { 0.0 };
    }

    /// Adds trauma (clamped to 0..1): two hits shake more than one.
    pub fn add_trauma(&mut self, trauma: f32) {
        if trauma.is_finite() && trauma > 0.0 {
            self.set_trauma(self.trauma + trauma);
        }
    }

    /// Decays the trauma and advances the noise clock by `dt` seconds.
    pub fn update(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.time += dt;
        self.trauma = (self.trauma - self.decay.max(0.0) * dt).max(0.0);
    }

    /// The camera offset in metres and an XYZ Euler rotation in radians.
    fn offsets(&self) -> (Vec3, Vec3) {
        let strength = self.trauma * self.trauma;
        if strength <= 0.0 {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let t = self.time * self.frequency.clamp(0.0, MAX_SHAKE_FREQUENCY);
        let noise = |channel: u64| noise(self.seed, channel, t);
        let meters = Vec3::new(noise(0), noise(1), noise(2)) * (self.amplitude_m.max(0.0) * strength);
        let radians = Vec3::new(noise(3), noise(4), noise(5)) * (self.amplitude_deg.max(0.0).to_radians() * strength);
        (meters, radians)
    }
}

/// One hash step of the shake noise (SplitMix64's finalizer).
fn hash(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

/// Deterministic value noise in `-1..=1`, smooth between integer samples, seeded per rig and per channel.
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

/// The camera captured when a transition began.
#[derive(Clone, Copy, Debug)]
struct Transition {
    from: Camera,
    elapsed: f32,
    duration: f32,
}

/// A camera rig: a mode plus optional collision, transition and shake.
#[derive(Clone, Debug)]
pub struct CameraRig {
    /// Follow or orbit.
    pub mode: CameraRigMode,
    /// Trauma-based shake (off while `trauma` is 0).
    pub shake: Shake,
    /// Pull the camera in when geometry sits between it and the target.
    pub collision: bool,
    /// Space kept from the geometry when `collision` is on, in metres.
    pub collision_radius: f32,
    transition: Option<Transition>,
    smoothed_position: Vec3,
    smoothed_look: Vec3,
    initialized: bool,
    last_target: Option<Vec3>,
}

impl CameraRig {
    /// A rig in `mode` with no collision, no transition and no shake.
    pub fn new(mode: CameraRigMode) -> Self {
        Self {
            mode,
            shake: Shake::default(),
            collision: false,
            collision_radius: DEFAULT_COLLISION_RADIUS,
            transition: None,
            smoothed_position: Vec3::ZERO,
            smoothed_look: Vec3::ZERO,
            initialized: false,
            last_target: None,
        }
    }

    fn shift(&mut self, by: Vec3) {
        self.smoothed_position += by;
        self.smoothed_look += by;
        if let Some(target) = &mut self.last_target {
            *target += by;
        }
        if let Some(transition) = &mut self.transition {
            transition.from.position += by;
        }
    }

    /// A follow rig with explicit damping (`0` = instant).
    pub fn follow(target: ObjectId, offset: Vec3, position_damping: f32, look_damping: f32, look_ahead: f32) -> Self {
        Self::new(CameraRigMode::Follow { target, offset, position_damping, look_damping, look_ahead })
    }

    /// An orbit rig; `yaw` and `pitch` are radians.
    pub fn orbit(target: ObjectId, distance: f32, yaw: f32, pitch: f32) -> Self {
        Self::new(CameraRigMode::Orbit {
            target,
            distance,
            yaw,
            pitch,
            min_pitch: -DEFAULT_ORBIT_MAX_PITCH_DEG.to_radians(),
            max_pitch: DEFAULT_ORBIT_MAX_PITCH_DEG.to_radians(),
            min_distance: DEFAULT_ORBIT_MIN_DISTANCE,
            max_distance: DEFAULT_ORBIT_MAX_DISTANCE,
        })
    }

    /// The object this rig follows.
    pub fn target(&self) -> ObjectId {
        self.mode.target()
    }

    /// Starts a smoothstep blend from `from` (usually the current scene camera) over `seconds`. `0` cancels it.
    pub fn begin_transition(&mut self, from: &Camera, seconds: f32) {
        if !seconds.is_finite() || seconds <= 0.0 {
            self.transition = None;
            return;
        }
        self.transition = Some(Transition { from: *from, elapsed: 0.0, duration: seconds });
    }

    /// Whether a transition is running.
    pub fn is_transitioning(&self) -> bool {
        self.transition.is_some()
    }

    /// Updates the rig and returns the camera pose it wants (the lens comes from the scene camera). `None` when the
    /// target no longer exists; the camera is then left where it is.
    pub fn update(&mut self, scene: &Scene, physics: &Physics, dt: f32) -> Option<Camera> {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let target = self.mode.target();
        let object = scene.get(target)?;
        let target_position = scene.world_position(target);
        let velocity = match &object.body {
            Some(body) => body.velocity,
            None => match (self.last_target, dt > 0.0) {
                (Some(previous), true) => (target_position - previous) / dt,
                _ => Vec3::ZERO,
            },
        };

        let (mut position, look) = match self.mode {
            CameraRigMode::Follow { offset, position_damping, look_damping, look_ahead, .. } => {
                let desired = target_position + offset;
                let ahead = (velocity * look_ahead.max(0.0)).clamp_length_max(MAX_LOOK_AHEAD_SPEED);
                let desired_look = target_position + ahead;
                if self.initialized {
                    self.smoothed_position = damp(self.smoothed_position, desired, position_damping, dt);
                    self.smoothed_look = damp(self.smoothed_look, desired_look, look_damping, dt);
                } else {
                    self.smoothed_position = desired;
                    self.smoothed_look = desired_look;
                }
                (self.smoothed_position, self.smoothed_look)
            }
            CameraRigMode::Orbit { target, distance, yaw, pitch, min_pitch, max_pitch, min_distance, max_distance } => {
                let (pitch_lo, pitch_hi) = if min_pitch <= max_pitch { (min_pitch, max_pitch) } else { (max_pitch, min_pitch) };
                let pitch = pitch.clamp(pitch_lo, pitch_hi);
                let (distance_lo, distance_hi) = if min_distance <= max_distance {
                    (min_distance.max(SNAP_DAMPING), max_distance.max(min_distance.max(SNAP_DAMPING)))
                } else {
                    (max_distance.max(SNAP_DAMPING), min_distance.max(max_distance.max(SNAP_DAMPING)))
                };
                let distance = distance.clamp(distance_lo, distance_hi);
                self.mode = CameraRigMode::Orbit {
                    target,
                    distance,
                    yaw,
                    pitch,
                    min_pitch: pitch_lo,
                    max_pitch: pitch_hi,
                    min_distance: distance_lo,
                    max_distance: distance_hi,
                };
                let horizontal = pitch.cos();
                let direction = Vec3::new(horizontal * yaw.sin(), pitch.sin(), horizontal * yaw.cos());
                (target_position + direction * distance, target_position)
            }
        };
        self.initialized = true;
        self.last_target = Some(target_position);

        let mut rotation = if position.distance_squared(look) > 1e-12 { look_rotation(look - position) } else { scene.camera.rotation };

        if self.collision {
            position = self.collide(physics, target, target_position, position);
        }

        if let Some(transition) = self.transition.as_mut() {
            transition.elapsed = (transition.elapsed + dt).min(transition.duration);
            let progress = (transition.elapsed / transition.duration).clamp(0.0, 1.0);
            let eased = progress * progress * (3.0 - 2.0 * progress);
            position = transition.from.position.lerp(position, eased);
            rotation = transition.from.rotation.slerp(rotation, eased);
        }
        if self.transition.as_ref().is_some_and(|t| t.elapsed >= t.duration) {
            self.transition = None;
        }

        self.shake.update(dt);
        let (offset, euler) = self.shake.offsets();
        position += offset;
        rotation = (rotation * Quat::from_euler(EulerRot::YXZ, euler.y, euler.x, euler.z)).normalize();

        let mut camera = scene.camera;
        camera.position = position;
        camera.rotation = rotation;
        Some(camera)
    }

    /// Pulls `position` toward `target_position` when the segment between them hits a body.
    fn collide(&self, physics: &Physics, target: ObjectId, target_position: Vec3, position: Vec3) -> Vec3 {
        let delta = position - target_position;
        let distance = delta.length();
        let radius = self.collision_radius.max(0.0);
        if distance <= radius || distance <= SNAP_DAMPING {
            return position;
        }
        let direction = delta / distance;
        let options = QueryOptions { ignore: Some(target), ..QueryOptions::default() };
        let Some(hit) = physics.raycast_with(target_position, direction, distance, &options) else { return position };
        let keep = (hit.distance - radius).max(0.0);
        if keep < distance { target_position + direction * keep } else { position }
    }
}

/// The world's camera rig slots. One rig drives the camera at a time; creating another replaces it and invalidates the
/// old handle.
#[derive(Clone, Debug, Default)]
pub struct CameraRigs {
    next_id: u64,
    active: Option<(u64, CameraRig)>,
}

impl CameraRigs {
    pub(crate) fn shift(&mut self, by: Vec3) {
        if let Some((_, rig)) = &mut self.active {
            rig.shift(by);
        }
    }

    /// Makes `rig` the active rig and returns the handle id.
    pub fn create(&mut self, rig: CameraRig) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.active = Some((id, rig));
        id
    }

    /// The active rig, if any.
    pub fn active(&self) -> Option<&CameraRig> {
        self.active.as_ref().map(|(_, rig)| rig)
    }

    /// The active rig, to change it.
    pub fn active_mut(&mut self) -> Option<&mut CameraRig> {
        self.active.as_mut().map(|(_, rig)| rig)
    }

    /// The handle id of the active rig.
    pub fn active_id(&self) -> Option<u64> {
        self.active.as_ref().map(|(id, _)| *id)
    }

    /// The rig with handle `id` (`None` after it was replaced or stopped).
    pub fn get(&self, id: u64) -> Option<&CameraRig> {
        self.active.as_ref().filter(|(active, _)| *active == id).map(|(_, rig)| rig)
    }

    /// The rig with handle `id`, to change it.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut CameraRig> {
        self.active.as_mut().filter(|(active, _)| *active == id).map(|(_, rig)| rig)
    }

    /// Stops the rig with handle `id`. Returns whether it was the active one.
    pub fn stop(&mut self, id: u64) -> bool {
        if self.active_id() == Some(id) {
            self.active = None;
            true
        } else {
            false
        }
    }

    /// Whether no rig is active.
    pub fn is_empty(&self) -> bool {
        self.active.is_none()
    }

    /// Drops the rig (scene reset / hot reload).
    pub fn clear(&mut self) {
        self.active = None;
    }
}

/// The `camera_rig` frame phase: updates the active rig and writes the render camera.
pub(crate) fn update(world: &mut crate::world::World, dt: f32) {
    let scene = &world.scene;
    let physics = &world.physics;
    let Some(rig) = world.camera_rigs.active_mut() else { return };
    if let Some(camera) = rig.update(scene, physics, dt) {
        world.scene.camera.position = camera.position;
        world.scene.camera.rotation = camera.rotation;
    }
}

/// Authored camera rig mode (`follow` or `orbit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, spark_reflect::ReflectEnum)]
pub enum CameraRigKind {
    #[default]
    Follow,
    Orbit,
}

/// Authored camera rig component attached to a scene object (persisted in `.scene`/`.prefab` and Inspector).
#[derive(Clone, Copy, Debug, PartialEq, spark_reflect::Reflect)]
pub struct CameraRigComponent {
    /// Follow or orbit rig mode.
    pub mode: CameraRigKind,
    /// Follow offset from target in metres.
    #[reflect(unit = "m")]
    pub offset: Vec3,
    /// Orbit distance in metres.
    #[reflect(unit = "m", range = 0.1..=200.0)]
    pub distance: f32,
    /// Orbit yaw angle in radians.
    #[reflect(unit = "rad")]
    pub yaw: f32,
    /// Orbit pitch angle in radians.
    #[reflect(unit = "rad")]
    pub pitch: f32,
    /// Position damping rate (`0` = instant).
    #[reflect(range = 0.0..=50.0)]
    pub position_damping: f32,
    /// Look-at damping rate (`0` = instant).
    #[reflect(range = 0.0..=50.0)]
    pub look_damping: f32,
    /// Velocity look-ahead in seconds.
    #[reflect(range = 0.0..=5.0)]
    pub look_ahead: f32,
    /// Pull camera in when geometry blocks the view.
    pub collision: bool,
    /// Sphere-cast clearance radius in metres.
    #[reflect(unit = "m", range = 0.05..=2.0)]
    pub collision_radius: f32,
}

impl Default for CameraRigComponent {
    fn default() -> Self {
        Self {
            mode: CameraRigKind::Follow,
            offset: Vec3::new(0.0, 3.0, 6.0),
            distance: 6.0,
            yaw: 0.0,
            pitch: -0.3,
            position_damping: 8.0,
            look_damping: 12.0,
            look_ahead: 0.0,
            collision: true,
            collision_radius: DEFAULT_COLLISION_RADIUS,
        }
    }
}
