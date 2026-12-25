//! A stateful character controller on top of [`Physics::move_character_configured`].
//!
//! The controller keeps velocity, ground state, jump timers and the platform it rides, so a game does not have to
//! reimplement gravity, coyote time and platform carry in every script. It is deterministic: every value is advanced
//! by the `dt` the caller passes, never by a clock or a random source.

use glam::{Quat, Vec3};

use crate::physics::{self, CharacterConfig, Physics};
use crate::scene::ObjectId;
use crate::world::World;
use crate::{BodyKind, Shape};

/// Shortest step the controller simulates; a zero or negative `dt` must not divide by zero.
const MIN_STEP: f32 = 1e-4;
/// Longest step the controller simulates in one call (a stalled frame must not tunnel through the level).
const MAX_STEP: f32 = 0.1;
/// How far below the feet the ground probe looks. The controller keeps ~1% of the height as a gap, so a short cast
/// finds the floor without reporting a ledge the character has already left.
const GROUND_PROBE: f32 = 0.08;
/// Extra width of the capsule the character uses to find bodies it touches when pushing.
const PUSH_REACH: f32 = 0.06;
/// Downhill acceleration on ground steeper than `slide_slope`, m/s².
const SLIDE_ACCELERATION: f32 = 18.0;
/// Crouching halves the top speed, so a crouched character cannot outrun a standing one.
const CROUCH_SPEED_SCALE: f32 = 0.5;
/// Mass assumed for a body the backend cannot weigh (a custom backend), kg.
const DEFAULT_BODY_MASS: f32 = 1.0;
/// An angular or linear velocity below this is treated as zero (float noise).
const MOVING_EPSILON: f32 = 1e-4;
/// A jump that cannot clear this much of the `up` axis is ignored.
const MIN_JUMP: f32 = 1e-3;

/// Everything a game may tune about [`Character`]. Distances are world units (meters), angles radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterOptions {
    /// Capsule radius; `None` takes the radius of the object's capsule collider.
    pub radius: Option<f32>,
    /// Standing capsule height; `None` takes the height of the object's capsule collider.
    pub height: Option<f32>,
    /// Capsule height while crouching; `None` is [`CROUCH_HEIGHT_RATIO`] of the standing height.
    pub crouch_height: Option<f32>,
    /// Tallest step the character climbs.
    pub max_step: f32,
    /// Width of the ledge a step may land on.
    pub step_width: f32,
    /// How far down the controller snaps to the ground.
    pub snap: f32,
    /// Steepest walkable slope.
    pub max_slope: f32,
    /// Slope at which the character starts sliding down on its own.
    pub slide_slope: f32,
    /// Top horizontal speed, m/s.
    pub speed: f32,
    /// How quickly the horizontal velocity reaches the input direction on the ground, 1/s.
    pub acceleration: f32,
    /// The same in the air, 1/s; `air_control` scales it further.
    pub air_acceleration: f32,
    /// Fraction of `air_acceleration` that air input may use (0..1).
    pub air_control: f32,
    /// Upward speed of a jump, m/s.
    pub jump_speed: f32,
    /// Multiplier of world gravity.
    pub gravity_scale: f32,
    /// Largest downward speed, m/s.
    pub terminal_velocity: f32,
    /// How long after leaving the ground a jump still works, seconds.
    pub coyote_time: f32,
    /// How long before landing a jump press is remembered, seconds.
    pub jump_buffer: f32,
    /// Bodies at or below this mass are pushed by the character, kg.
    pub max_push_mass: f32,
    /// Force the character applies to a pushed body, N.
    pub push_force: f32,
    /// Up axis of the character (usually world up).
    pub up: Vec3,
    /// Speed on ladders, m/s.
    pub climb_speed: f32,
    /// Speed in water, m/s.
    pub swim_speed: f32,
    /// Share of the capsule under water at which it swims instead of walking.
    pub swim_depth: f32,
}

/// How a [`Character`] moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Moving {
    /// On the ground or through the air.
    #[default]
    Walking,
    /// On something with `climbable` on its body.
    Climbing,
    Swimming,
}

impl Moving {
    pub fn name(self) -> &'static str {
        match self {
            Self::Walking => "walking",
            Self::Climbing => "climbing",
            Self::Swimming => "swimming",
        }
    }
}

/// How quickly water brings a swimmer to the wished speed, 1/s.
const SWIM_RESPONSE: f32 = 4.0;
/// How quickly water lifts a swimmer who does nothing, m/s.
const FLOAT_SPEED: f32 = 0.6;
/// Seconds after letting go of a ladder before it can be caught again.
const LADDER_PAUSE: f32 = 0.35;
/// Below this share of the wish the character does not climb: it walks past the ladder.
const CLIMB_WISH: f32 = 0.35;

/// Crouching height as a fraction of the standing height.
pub const CROUCH_HEIGHT_RATIO: f32 = 0.55;

impl Default for CharacterOptions {
    fn default() -> Self {
        Self {
            radius: None,
            height: None,
            crouch_height: None,
            max_step: 0.45,
            step_width: 0.2,
            snap: 0.3,
            max_slope: 50f32.to_radians(),
            slide_slope: 45f32.to_radians(),
            speed: 6.0,
            acceleration: 60.0,
            air_acceleration: 12.0,
            air_control: 0.35,
            jump_speed: 6.0,
            gravity_scale: 1.0,
            terminal_velocity: 40.0,
            coyote_time: 0.12,
            jump_buffer: 0.12,
            max_push_mass: 80.0,
            push_force: 120.0,
            up: Vec3::Y,
            climb_speed: 3.0,
            swim_speed: 3.5,
            swim_depth: 0.7,
        }
    }
}

impl CharacterOptions {
    fn validate(&self) -> Result<(), String> {
        let dims = [
            ("max_step", self.max_step),
            ("step_width", self.step_width),
            ("snap", self.snap),
            ("max_slope", self.max_slope),
            ("slide_slope", self.slide_slope),
            ("speed", self.speed),
            ("acceleration", self.acceleration),
            ("air_acceleration", self.air_acceleration),
            ("air_control", self.air_control),
            ("jump_speed", self.jump_speed),
            ("gravity_scale", self.gravity_scale),
            ("terminal_velocity", self.terminal_velocity),
            ("coyote_time", self.coyote_time),
            ("jump_buffer", self.jump_buffer),
            ("max_push_mass", self.max_push_mass),
            ("push_force", self.push_force),
            ("climb_speed", self.climb_speed),
            ("swim_speed", self.swim_speed),
            ("swim_depth", self.swim_depth),
        ];
        for (name, value) in dims {
            if !value.is_finite() || value < 0.0 {
                return Err(format!("character: {name} must be a finite number of 0 or more"));
            }
        }
        for (name, value) in [("radius", self.radius), ("height", self.height), ("crouch_height", self.crouch_height)] {
            if let Some(value) = value
                && (!value.is_finite() || value <= 0.0)
            {
                return Err(format!("character: {name} must be a finite number greater than 0"));
            }
        }
        if !self.up.is_finite() || self.up.length_squared() < 1e-8 {
            return Err("character: up must be a nonzero finite vector".into());
        }
        if self.step_width <= 0.0 {
            return Err("character: step_width must be greater than 0".into());
        }
        if self.max_slope > std::f32::consts::FRAC_PI_2 || self.slide_slope > std::f32::consts::FRAC_PI_2 {
            return Err("character: max_slope and slide_slope must be between 0 and pi/2 radians".into());
        }
        if self.air_control > 1.0 {
            return Err("character: air_control must be between 0 and 1".into());
        }
        if let (Some(radius), Some(height)) = (self.radius, self.height)
            && height < radius * 2.0
        {
            return Err("character: height must be at least twice the radius".into());
        }
        Ok(())
    }
}

/// What one [`Character::step`] did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterStep {
    /// The movement the controller really applied (after collisions, steps and snapping).
    pub translation: Vec3,
    /// Standing on something at the end of the step.
    pub grounded: bool,
}

/// A character: a kinematic capsule moved by [`Character::step`].
///
/// The state (velocity, timers, the platform it stands on) lives here, not in the scene, so a handle is the one place a
/// game reads the controller from. Create it once and call [`Character::step`] every fixed step.
#[derive(Clone, Debug)]
pub struct Character {
    object: ObjectId,
    config: CharacterConfig,
    options: CharacterOptions,
    radius: f32,
    height: f32,
    /// The uncrouched height: `height` shrinks while crouching, the ceiling check still needs the standing one.
    standing_height: f32,
    crouch_height: f32,
    velocity: Vec3,
    grounded: bool,
    ground_normal: Vec3,
    on_platform: Option<ObjectId>,
    crouching: bool,
    coyote: f32,
    jump_buffer: f32,
    /// The platform pose the character rode at the end of the last step (kinematic rotation carry).
    platform_pose: Option<(ObjectId, Vec3, Quat)>,
    moving: Moving,
    /// The ladder it is on and the way from it to the character.
    ladder: Option<(ObjectId, Vec3)>,
    ladder_pause: f32,
    /// What it stands on, whatever that is.
    ground: Option<ObjectId>,
    /// Share of the capsule under water.
    in_water: f32,
    /// Seconds left of falling through platforms that are open from below.
    dropping: f32,
    /// Way walked since the last step was heard.
    stride: f32,
}

impl Character {
    /// Puts a character on `object`, which needs a kinematic capsule body.
    pub fn new(world: &mut World, object: ObjectId, options: CharacterOptions) -> Result<Self, String> {
        options.validate()?;
        let body = world.scene.get(object).ok_or_else(|| "character: the object is gone".to_string())?.body.clone();
        let Some(body) = body else {
            return Err(
                "character: the object needs a kinematic capsule body, e.g. obj:add_body({ type = \"kinematic\", shape = \"capsule\", radius = 0.35, height = 1.8 })"
                    .into(),
            );
        };
        if body.kind != BodyKind::Kinematic {
            return Err("character: the controller requires a kinematic body".into());
        }
        if !body.colliders.is_empty() {
            return Err("character: a compound body cannot be a character; use one capsule".into());
        }
        let Shape::Capsule { radius: body_radius, height: body_height } = body.shape else {
            return Err("character: the object's body must be a capsule".into());
        };
        let radius = options.radius.unwrap_or(body_radius);
        let height = options.height.unwrap_or(body_height);
        if height < radius * 2.0 {
            return Err("character: height must be at least twice the radius".into());
        }
        let crouch_height = options.crouch_height.unwrap_or(height * CROUCH_HEIGHT_RATIO);
        if crouch_height < radius * 2.0 || crouch_height > height {
            return Err("character: crouch_height must be between twice the radius and height".into());
        }
        let up = options.up.normalize();
        let config = CharacterConfig {
            up,
            step_height: options.max_step,
            step_width: options.step_width,
            snap: options.snap,
            max_slope: options.max_slope,
            slide_slope: options.slide_slope,
            include_dynamic: true,
            slide: true,
            radius: Some(radius),
            height: Some(height),
            platform_carry: false,
            drop: false,
        };
        let mut character = Self {
            object,
            config,
            options,
            radius,
            height,
            standing_height: height,
            crouch_height,
            // The first step starts resting: `grounded` is false until the ground probe finds the floor.
            velocity: Vec3::ZERO,
            grounded: false,
            ground_normal: up,
            on_platform: None,
            crouching: false,
            coyote: 0.0,
            jump_buffer: 0.0,
            platform_pose: None,
            moving: Moving::Walking,
            ladder: None,
            ladder_pause: 0.0,
            ground: None,
            in_water: 0.0,
            dropping: 0.0,
            stride: 0.0,
        };
        // Keep the physics collider the size the controller uses.
        character.write_shape(world)?;
        Ok(character)
    }

    /// The object the character moves.
    pub fn object(&self) -> ObjectId {
        self.object
    }

    /// Standing on something after the last step.
    pub fn grounded(&self) -> bool {
        self.grounded
    }

    /// The normal of what the character stands on (world up while airborne).
    pub fn ground_normal(&self) -> Vec3 {
        self.ground_normal
    }

    /// The body the character rides (kinematic or dynamic ground), if any.
    pub fn on_platform(&self) -> Option<ObjectId> {
        self.on_platform
    }

    pub fn up(&self) -> Vec3 {
        self.config.up
    }

    pub fn moving(&self) -> Moving {
        self.moving
    }

    /// Share of the capsule under water.
    pub fn in_water(&self) -> f32 {
        self.in_water
    }

    /// What it stands on, if anything.
    pub fn ground(&self) -> Option<ObjectId> {
        self.ground
    }

    /// The ladder it is on.
    pub fn ladder(&self) -> Option<ObjectId> {
        self.ladder.map(|l| l.0)
    }

    /// Way walked on the ground since [`Character::take_stride`], in metres.
    pub fn stride(&self) -> f32 {
        self.stride
    }

    /// True once for every `length` metres walked on the ground: the moment of a footstep.
    pub fn take_stride(&mut self, length: f32) -> bool {
        let done = length > 0.0 && self.stride >= length;
        if done {
            self.stride = (self.stride - length).min(length);
        }
        done
    }

    /// Falls through the platform it stands on, if that one is open from below.
    pub fn drop_down(&mut self) {
        self.dropping = 0.25;
        self.grounded = false;
    }

    /// Lets go of a ladder.
    pub fn let_go(&mut self) {
        if self.moving == Moving::Climbing {
            self.moving = Moving::Walking;
            self.ladder = None;
            self.ladder_pause = LADDER_PAUSE;
        }
    }

    /// Turns the up of the character, and the character with it: the ground of a planet, a wall.
    pub fn set_up(&mut self, world: &mut World, up: Vec3) -> Result<(), String> {
        let up = up.try_normalize().ok_or("character: up must be a nonzero finite vector")?;
        let turn = Quat::from_rotation_arc(self.config.up, up);
        self.config.up = up;
        self.options.up = up;
        let parent = world.scene.get(self.object).ok_or("character: the object is gone")?.parent();
        let parent = parent.map_or(Quat::IDENTITY, |p| world.scene.rigid_rotation(p));
        if let Some(o) = world.scene.get_mut(self.object) {
            o.transform.rotation = (parent.inverse() * turn * parent * o.transform.rotation).normalize();
        }
        Ok(())
    }

    /// World velocity of the character, m/s.
    pub fn velocity(&self) -> Vec3 {
        self.velocity
    }

    /// Capsule height the controller currently uses.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Crouched after the last [`Character::crouch`].
    pub fn crouching(&self) -> bool {
        self.crouching
    }

    /// Sets the velocity (a game teleport or an external impulse). Vertical velocity is capped by `terminal_velocity`.
    pub fn set_velocity(&mut self, velocity: Vec3) {
        self.velocity = if velocity.is_finite() { velocity } else { Vec3::ZERO };
        self.cap_fall();
    }

    /// Remembers a jump until the character is on the ground or within `coyote_time` after leaving it.
    pub fn jump(&mut self) {
        self.jump_buffer = self.options.jump_buffer;
    }

    /// Crouches or stands up. Returns whether the requested state was reached: standing up fails under a ceiling.
    pub fn crouch(&mut self, world: &mut World, on: bool) -> Result<bool, String> {
        physics::sync(world)?;
        if on {
            if !self.crouching {
                self.set_crouched(world, true)?;
            }
            return Ok(true);
        }
        if !self.crouching {
            return Ok(true);
        }
        if self.ceiling_blocks(world) {
            return Ok(false);
        }
        self.set_crouched(world, false)?;
        Ok(true)
    }

    /// Advances the character by `dt` seconds with `direction` as the wish (length 0..1, world space).
    pub fn step(&mut self, world: &mut World, direction: Vec3, dt: f32) -> Result<CharacterStep, String> {
        if !world.scene.contains(self.object) {
            return Err("character: the object is gone".into());
        }
        if !direction.is_finite() {
            return Err("character: direction must be finite".into());
        }
        physics::sync(world)?;
        let dt = if dt.is_finite() { dt.clamp(MIN_STEP, MAX_STEP) } else { MIN_STEP };
        let up = self.config.up;
        let position = world.scene.world_position(self.object);
        let (carry, platform_shift, turn) = self.platform_motion(world, position, dt);
        self.dropping = (self.dropping - dt).max(0.0);
        self.ladder_pause = (self.ladder_pause - dt).max(0.0);
        self.config.drop = self.dropping > 0.0;
        let flow = self.look_for_water(world, position);
        self.look_for_ladder(world, position, direction);
        if self.moving != Moving::Walking {
            return self.climb_or_swim(world, direction, flow, dt);
        }

        let wish = direction - up * direction.dot(up);
        let wish = wish.normalize_or_zero() * wish.length().min(1.0);
        let crouch_scale = if self.crouching { CROUCH_SPEED_SCALE } else { 1.0 };
        let target = wish * (self.options.speed * crouch_scale);
        let horizontal = self.velocity - up * self.velocity.dot(up);
        let acceleration = if self.grounded { self.options.acceleration } else { self.options.air_acceleration * self.options.air_control };
        // Frame-rate independent approach: the share of the remaining gap closed in `dt` only depends on `dt`.
        let blend = 1.0 - (-acceleration * dt).exp();
        let horizontal = horizontal + (target - horizontal) * blend;
        let vertical = self.velocity.dot(up);
        self.velocity = horizontal + up * vertical;

        // Gravity, terminal velocity and the slope the character slid down last step. A grounded character does not
        // fall: its downward wish would be inside the controller's skin gap, where the shape cast no longer stops it,
        // so gravity here would only sink it into the floor a little every step. Snapping and the ground probe keep it
        // on the floor instead; a steep slope still slides through the downhill term below.
        let pull = physics::pull_at(world, position);
        let gravity = pull.gravity.map_or(world.physics().gravity, |g| g.1);
        if !self.grounded {
            self.velocity += gravity * (self.options.gravity_scale * dt);
        }
        self.velocity += pull.push(self.velocity, dt) * dt;
        if self.grounded && self.slope_angle() > self.options.slide_slope {
            let gravity = gravity * self.options.gravity_scale;
            let downhill = gravity - self.ground_normal * gravity.dot(self.ground_normal);
            self.velocity += downhill.normalize_or_zero() * (SLIDE_ACCELERATION * dt);
        }
        self.cap_fall();

        // Coyote time, jump buffer and the jump itself.
        if self.grounded {
            self.coyote = self.options.coyote_time;
        } else {
            self.coyote = (self.coyote - dt).max(0.0);
        }
        let buffered = self.jump_buffer > 0.0;
        let mut jumped = false;
        if buffered && (self.grounded || self.coyote > 0.0) {
            let along_up = self.velocity.dot(up);
            if self.options.jump_speed > along_up + MIN_JUMP {
                self.velocity += up * (self.options.jump_speed - along_up);
                jumped = true;
            }
            self.jump_buffer = 0.0;
        } else {
            self.jump_buffer = (self.jump_buffer - dt).max(0.0);
        }

        // The platform shift is added here even for a kinematic platform: the controller turns rapier's own carry off
        // (`platform_carry`), because that carry is one physics step stale when the character steps before the world.
        let desired = self.velocity * dt + carry;
        physics::sync(world)?;
        let (_, rotation, at) = world.scene.world_parts(self.object);
        let moved = Physics::move_character_configured(world.physics(), self.object, at, rotation, desired, dt, &self.config)
            .ok_or_else(|| "character: the physics backend could not move the character".to_string())?;
        world.scene.translate_world(self.object, moved.translation);

        let after = world.scene.world_position(self.object);
        self.update_ground(world, after);
        self.update_velocity(moved.translation, platform_shift, dt, up, jumped);
        if self.grounded {
            let walked = moved.translation - platform_shift;
            self.stride += (walked - up * walked.dot(up)).length();
        }
        if !turn.is_near_identity() {
            self.turn(world, turn);
        }
        self.push_bodies(world, direction);
        self.platform_pose = self.on_platform.map(|id| (id, world.scene.world_position(id), world.scene.rigid_rotation(id)));
        Ok(CharacterStep { translation: moved.translation, grounded: self.grounded })
    }

    /// How deep it is, and the speed of the water there.
    fn look_for_water(&mut self, world: &World, position: Vec3) -> Vec3 {
        let physics = world.physics();
        let time = physics.water_time();
        let bottom = position.y - self.height * 0.5;
        let mut best = (0.0f32, Vec3::ZERO);
        for (_, w) in physics.waters() {
            if w.contains_xz(position.x, position.z) && position.y + self.height * 0.5 >= w.min.y {
                let depth = ((w.height(position.x, position.z, time) - bottom) / self.height).clamp(0.0, 1.0);
                if depth > best.0 {
                    best = (depth, w.flow);
                }
            }
        }
        self.in_water = best.0;
        let swims = self.options.swim_depth;
        match self.moving {
            Moving::Walking if best.0 > swims && swims <= 1.0 => self.moving = Moving::Swimming,
            // It wades before it walks, or it would do both by turns at one depth.
            Moving::Swimming if best.0 < swims - 0.1 || (self.grounded && best.0 < swims) => self.moving = Moving::Walking,
            _ => {}
        }
        best.1
    }

    /// Catches a ladder the character walks into, and keeps to it.
    fn look_for_ladder(&mut self, world: &World, position: Vec3, direction: Vec3) {
        if self.options.climb_speed <= 0.0 {
            return;
        }
        let physics = world.physics();
        let climbable = |id: ObjectId| world.scene.get(id).and_then(|o| o.body.as_ref()).is_some_and(|b| b.climbable);
        let rotation = world.scene.rigid_rotation(self.object);
        let options = crate::QueryOptions { ignore: Some(self.object), sensors: true, ..Default::default() };
        let touched = physics.overlap(self.reach_shape(), position, rotation, &options).into_iter().find(|&id| climbable(id));
        let Some(id) = touched.filter(|_| self.ladder_pause == 0.0) else {
            if self.moving == Moving::Climbing {
                // Over the top: on, onto the ledge.
                if let Some((_, away)) = self.ladder.take()
                    && self.velocity.dot(self.config.up) > 0.0
                {
                    self.velocity = -away * self.options.climb_speed + self.config.up * self.options.climb_speed;
                }
                self.moving = Moving::Walking;
            }
            return;
        };
        let up = self.config.up;
        // The wide side of the ladder the character is at: along the thinnest axis of its box.
        let away = {
            let (scale, turn, middle) = world.scene.world_parts(id);
            let size = world.scene[id].body.as_ref().map_or(Vec3::ONE, |b| match b.shape {
                Shape::Box { size } => size * scale.abs(),
                Shape::Auto => world.scene[id].local_bounds().size() * scale.abs(),
                _ => Vec3::ONE,
            });
            let to = position - middle;
            let to = to - up * to.dot(up);
            let flat = |axis: Vec3| (axis - up * axis.dot(up)).normalize_or_zero();
            let (x, z) = (flat(turn * Vec3::X), flat(turn * Vec3::Z));
            let axis = if size.x < size.z * 0.8 {
                x
            } else if size.z < size.x * 0.8 {
                z
            } else {
                to.normalize_or_zero()
            };
            if axis.dot(to) < 0.0 { -axis } else { axis }
        };
        if away == Vec3::ZERO {
            return;
        }
        if self.moving != Moving::Climbing {
            let into = -direction.dot(away);
            // From above it is caught only on the way down.
            if into < CLIMB_WISH && direction.dot(up).abs() < CLIMB_WISH {
                return;
            }
            self.moving = Moving::Climbing;
            self.velocity = Vec3::ZERO;
            self.jump_buffer = 0.0;
        }
        self.ladder = Some((id, away));
    }

    /// A step without gravity: along a ladder or through water.
    fn climb_or_swim(&mut self, world: &mut World, direction: Vec3, flow: Vec3, dt: f32) -> Result<CharacterStep, String> {
        let up = self.config.up;
        let wish = direction.clamp_length_max(1.0);
        let jump = self.jump_buffer > 0.0;
        self.jump_buffer = (self.jump_buffer - dt).max(0.0);
        let mut carry = Vec3::ZERO;
        match (self.moving, self.ladder) {
            (Moving::Climbing, Some((id, away))) => {
                if jump {
                    self.let_go();
                    self.jump_buffer = 0.0;
                    self.velocity = away * self.options.speed * 0.6 + up * self.options.jump_speed * 0.6;
                } else {
                    // Towards the ladder is up, away from it is down; a wish along `up` counts as it is.
                    let rise = (wish.dot(up) - wish.dot(away)).clamp(-1.0, 1.0);
                    let side = wish - up * wish.dot(up) - away * wish.dot(away);
                    if rise < -CLIMB_WISH && self.grounded {
                        self.let_go();
                        self.velocity = away * self.options.speed * 0.5;
                    } else {
                        let pace = self.options.climb_speed;
                        self.velocity = up * (rise * pace) + side * (pace * 0.5);
                        // A ladder on a lift takes its climber along, and the climber keeps to the ladder.
                        carry = self.ladder_shift(world, id) - away * (0.5 * dt);
                    }
                }
            }
            _ => {
                let mut target = wish * self.options.swim_speed + flow;
                if wish.dot(up).abs() < 0.1 {
                    // It floats with the head above the water.
                    let level = (self.in_water - (self.options.swim_depth + 0.08)) * self.height;
                    target += up * (level * 2.0).clamp(-FLOAT_SPEED, FLOAT_SPEED);
                }
                self.velocity += (target - self.velocity) * (1.0 - (-SWIM_RESPONSE * dt).exp());
                if jump && self.in_water < 0.95 {
                    // Out of the water, onto a shore.
                    self.velocity += up * (self.options.jump_speed - self.velocity.dot(up)).max(0.0);
                    self.jump_buffer = 0.0;
                    self.moving = Moving::Walking;
                } else if self.in_water < 0.98 {
                    // No swimming into the air.
                    let rise = self.velocity.dot(up);
                    let room = ((self.in_water - self.options.swim_depth) * self.height / dt).max(0.0);
                    self.velocity -= up * (rise - room).max(0.0);
                }
            }
        }
        let desired = self.velocity * dt + carry;
        let (_, rotation, at) = world.scene.world_parts(self.object);
        let snapping = std::mem::replace(&mut self.config.snap, 0.0);
        let moved = world.physics().move_character_configured(self.object, at, rotation, desired, dt, &self.config);
        self.config.snap = snapping;
        let moved = moved.ok_or("character: the physics backend could not move the character")?;
        world.scene.translate_world(self.object, moved.translation);
        let after = world.scene.world_position(self.object);
        self.update_ground(world, after);
        self.velocity = (moved.translation - carry) / dt;
        self.coyote = 0.0;
        let ridden = self.ladder.map(|l| l.0).or(self.on_platform);
        self.platform_pose = ridden.map(|id| (id, world.scene.world_position(id), world.scene.rigid_rotation(id)));
        Ok(CharacterStep { translation: moved.translation, grounded: self.grounded })
    }

    /// How far a ladder went since the last step.
    fn ladder_shift(&self, world: &World, id: ObjectId) -> Vec3 {
        self.platform_pose.filter(|p| p.0 == id).map_or(Vec3::ZERO, |p| world.scene.world_position(id) - p.1)
    }

    /// The capsule shape the controller sweeps.
    fn shape(&self) -> Shape {
        Shape::Capsule { radius: self.radius, height: self.height }
    }

    fn slope_angle(&self) -> f32 {
        self.ground_normal.dot(self.config.up).clamp(-1.0, 1.0).acos()
    }

    fn cap_fall(&mut self) {
        let up = self.config.up;
        let along = self.velocity.dot(up);
        if along < -self.options.terminal_velocity {
            self.velocity += up * (-self.options.terminal_velocity - along);
        }
    }

    /// Writes the current capsule height into the object's body (the physics collider follows on the next sync).
    fn write_shape(&mut self, world: &mut World) -> Result<(), String> {
        let object = world.scene.get_mut(self.object).ok_or_else(|| "character: the object is gone".to_string())?;
        let body = object.body.as_mut().ok_or_else(|| "character: the object lost its body".to_string())?;
        body.shape = Shape::Capsule { radius: self.radius, height: self.height };
        Ok(())
    }

    fn set_crouched(&mut self, world: &mut World, crouching: bool) -> Result<(), String> {
        let up = self.config.up;
        let target = if crouching { self.crouch_height } else { self.standing_height };
        let shift = (target - self.height) * 0.5;
        world.scene.translate_world(self.object, up * shift);
        self.height = target;
        self.config.height = Some(target);
        self.crouching = crouching;
        self.write_shape(world)?;
        physics::sync(world)?;
        Ok(())
    }

    /// A standing capsule above the crouched one would overlap something new.
    fn ceiling_blocks(&self, world: &mut World) -> bool {
        let up = self.config.up;
        let position = world.scene.world_position(self.object);
        let rotation = world.scene.rigid_rotation(self.object);
        let opts = crate::QueryOptions { ignore: Some(self.object), ..Default::default() };
        // Probe only the volume that standing up adds. The crouched capsule already occupies everything up to its
        // top, so a full standing probe would also report the floor under the feet (within the controller's skin,
        // where an overlap query is numerically unreliable while walking). The added volume is the crouched top
        // sphere swept up to the standing one: a capsule with the same radius, centred `radius` below the standing
        // capsule's centre.
        let extra = self.standing_height - self.height;
        let headroom = Shape::Capsule { radius: self.radius, height: extra + self.radius * 2.0 };
        let at = position + up * (self.standing_height * 0.5 - self.radius);
        !world.physics().overlap(headroom, at, rotation, &opts).is_empty()
    }

    /// The platform motion this step: the shift added to `desired` (the controller turns rapier's own carry off) and
    /// the turn the character inherits.
    fn platform_motion(&self, world: &World, position: Vec3, dt: f32) -> (Vec3, Vec3, Quat) {
        let Some(id) = self.on_platform else { return (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY) };
        let Some(object) = world.scene.get(id) else { return (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY) };
        let Some(body) = object.body.as_ref() else { return (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY) };
        let belt = world.scene.rigid_rotation(id) * body.conveyor * dt;
        let (shift, carried, turn) = self.ridden_motion(world, id, body, position, dt);
        (shift + belt, carried + belt, turn)
    }

    fn ridden_motion(&self, world: &World, id: ObjectId, body: &physics::Body, position: Vec3, dt: f32) -> (Vec3, Vec3, Quat) {
        match body.kind {
            // A kinematic body is moved by the scene: carry the character by the pose it gained since the last step.
            BodyKind::Kinematic => {
                let Some((_, previous_at, previous_rotation)) = self.platform_pose.filter(|(tracked, _, _)| *tracked == id) else {
                    return (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY);
                };
                let shift = world.scene.world_position(id) - previous_at;
                let turn = world.scene.rigid_rotation(id) * previous_rotation.inverse();
                (shift, shift, turn)
            }
            // A dynamic platform pushes through its velocity; the controller does not follow one by itself.
            BodyKind::Dynamic => {
                let center = world.scene.world_position(id);
                let surface = body.velocity + body.angular_velocity.cross(position - center);
                let shift = surface * dt;
                (shift, shift, Quat::from_scaled_axis(body.angular_velocity * dt))
            }
            BodyKind::Static => (Vec3::ZERO, Vec3::ZERO, Quat::IDENTITY),
        }
    }

    /// Applies the character's push force to dynamic bodies it touches and can move.
    fn push_bodies(&self, world: &mut World, direction: Vec3) {
        if self.options.max_push_mass <= 0.0 || self.options.push_force <= 0.0 {
            return;
        }
        let up = self.config.up;
        let wish = direction - up * direction.dot(up);
        let wish = wish.normalize_or_zero();
        if wish.length_squared() <= MOVING_EPSILON * MOVING_EPSILON {
            return;
        }
        let at = world.scene.world_position(self.object);
        let rotation = world.scene.rigid_rotation(self.object);
        let opts = crate::QueryOptions { ignore: Some(self.object), ..Default::default() };
        for other in world.physics().overlap(self.reach_shape(), at, rotation, &opts) {
            let Some(body) = world.scene.get(other).and_then(|o| o.body.as_ref()) else { continue };
            if body.kind != BodyKind::Dynamic {
                continue;
            }
            let away = world.scene.world_position(other) - at;
            let away = away - up * away.dot(up);
            // A body beside or behind the character is not being pushed.
            if away.dot(wish) <= 0.0 {
                continue;
            }
            let mass = world.physics().body_mass(other).or(body.mass).unwrap_or(DEFAULT_BODY_MASS);
            if mass > self.options.max_push_mass {
                continue;
            }
            let force = wish * self.options.push_force;
            if let Some(b) = world.scene.get_mut(other).and_then(|o| o.body.as_mut()) {
                b.force += force;
            }
        }
    }

    fn reach_shape(&self) -> Shape {
        Shape::Capsule { radius: self.radius + PUSH_REACH, height: self.height + PUSH_REACH * 2.0 }
    }

    /// Finds the floor under the character: its normal, and whether it belongs to a body that can carry it.
    fn update_ground(&mut self, world: &mut World, at: Vec3) {
        let up = self.config.up;
        let rotation = world.scene.rigid_rotation(self.object);
        let opts = crate::QueryOptions { ignore: Some(self.object), ..Default::default() };
        let probe = |opts: &crate::QueryOptions| world.physics().sweep(self.shape(), at, rotation, -up, GROUND_PROBE, opts);
        let mut hit = probe(&opts);
        let one_way = |id: ObjectId| world.scene.get(id).and_then(|o| o.body.as_ref()).is_some_and(|b| b.one_way);
        if let Some(h) = hit
            && one_way(h.object)
            && (self.config.drop || self.velocity.dot(up) > 0.1 || h.distance <= 0.0 || h.normal.dot(up) < 0.5)
        {
            hit = probe(&crate::QueryOptions { skip_one_way: true, ..opts });
        }
        self.ground = hit.map(|h| h.object);
        match hit {
            Some(hit) => {
                self.grounded = true;
                self.ground_normal = hit.normal;
                let body = world.scene.get(hit.object).and_then(|o| o.body.as_ref());
                let carries = body.is_some_and(|b| b.kind != BodyKind::Static || b.conveyor != Vec3::ZERO);
                self.on_platform = carries.then_some(hit.object);
            }
            None => {
                self.grounded = false;
                self.ground_normal = up;
                self.on_platform = None;
            }
        }
    }

    fn update_velocity(&mut self, translation: Vec3, platform_shift: Vec3, dt: f32, up: Vec3, jumped: bool) {
        let actual = (translation - platform_shift) / dt;
        let vertical = actual.dot(up);
        let horizontal = actual - up * vertical;
        if self.grounded && !jumped {
            self.velocity = horizontal;
        } else {
            let along = vertical.clamp(-self.options.terminal_velocity, self.options.terminal_velocity);
            self.velocity = horizontal + up * along;
        }
    }

    /// Rotates the character about `up` with the platform's turn.
    fn turn(&mut self, world: &mut World, turn: Quat) {
        let up = self.config.up;
        let axis = turn.to_scaled_axis();
        let yaw = Quat::from_scaled_axis(up * axis.dot(up));
        if yaw.is_near_identity() {
            return;
        }
        let parent = world.scene.get(self.object).and_then(|o| o.parent());
        let local = match parent {
            Some(parent) => {
                let parent = world.scene.rigid_rotation(parent);
                parent.inverse() * yaw * parent
            }
            None => yaw,
        };
        if let Some(object) = world.scene.get_mut(self.object) {
            object.transform.rotation = (local * object.transform.rotation).normalize();
        }
    }
}
