//! Places with a gravity, a wind or a thickness of their own.

use glam::Vec3;
use spark_reflect::{Reflect, ReflectEnum};

use crate::physics::Shape;
use crate::scene::{ObjectId, Scene};
use crate::world::World;

/// Which way things fall in a [`ForceZone`].
#[derive(Clone, Copy, Debug, Default, PartialEq, ReflectEnum)]
pub enum ZoneGravity {
    /// As everywhere else.
    #[default]
    #[reflect(name = "world")]
    World,
    /// One way, in the space of the object: it turns with a ship or a ring.
    #[reflect(name = "direction")]
    Direction {
        #[reflect(unit = "m/s2", default = Vec3::new(0.0, -9.81, 0.0))]
        gravity: Vec3,
    },
    /// Towards the middle of the object: a planet. Below 0 it pushes away.
    #[reflect(name = "point")]
    Point {
        #[reflect(unit = "m/s2", default = 9.81)]
        strength: f32,
        /// Where the strength is reached; it falls with the square of the distance beyond. 0 = the same everywhere.
        #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m")]
        radius: f32,
    },
}

/// Changes how bodies move while they are inside the collider, which is usually a sensor.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct ForceZone {
    /// Of zones that overlap, the one with the highest priority decides the gravity.
    pub gravity: ZoneGravity,
    /// Speed of the air, in the space of the object. The winds of zones add up.
    #[reflect(unit = "m/s")]
    pub wind: Vec3,
    /// How firmly the air takes bodies along: 1 = they reach most of its speed in a second.
    #[reflect(range = 0.0..=100.0, clamp, step = 0.05)]
    pub grip: f32,
    /// Slows bodies down, per second.
    #[reflect(range = 0.0..=100.0, clamp, step = 0.05)]
    pub damping: f32,
    pub priority: i32,
}

impl Default for ForceZone {
    fn default() -> Self {
        Self { gravity: ZoneGravity::World, wind: Vec3::ZERO, grip: 1.0, damping: 0.0, priority: 0 }
    }
}

/// What the zones make of a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pull {
    /// Instead of the gravity of the world.
    pub gravity: Option<(i32, Vec3)>,
    /// Speed of the air times its grip, and the sum of the grips.
    pub wind: (Vec3, f32),
    pub damping: f32,
}

impl ForceZone {
    /// Adds what this zone does at a point of the world to the others.
    pub fn add(&self, scene: &Scene, id: ObjectId, point: Vec3, pull: &mut Pull) {
        let rotation = scene.rigid_rotation(id);
        let gravity = match self.gravity {
            ZoneGravity::World => None,
            ZoneGravity::Direction { gravity } => Some(rotation * gravity),
            ZoneGravity::Point { strength, radius } => {
                let way = scene.world_position(id) - point;
                let far = if radius > 0.0 { (radius / way.length().max(radius)).powi(2) } else { 1.0 };
                Some(way.normalize_or_zero() * strength * far)
            }
        };
        if let Some(gravity) = gravity
            && pull.gravity.is_none_or(|(priority, _)| self.priority > priority)
        {
            pull.gravity = Some((self.priority, gravity));
        }
        if self.wind != Vec3::ZERO && self.grip > 0.0 {
            pull.wind.0 += rotation * self.wind * self.grip;
            pull.wind.1 += self.grip;
        }
        pull.damping += self.damping.max(0.0);
    }
}

impl Pull {
    /// Acceleration of a body that moves with `velocity`, on top of the gravity.
    pub fn push(&self, velocity: Vec3, dt: f32) -> Vec3 {
        // Never past the speed of the air in one step.
        let rate = |grip: f32| (1.0 - (-grip * dt).exp()) / dt.max(1e-6);
        let mut push = Vec3::ZERO;
        if self.wind.1 > 0.0 {
            push += (self.wind.0 / self.wind.1 - velocity) * rate(self.wind.1);
        }
        push - velocity * rate(self.damping)
    }
}

/// What the zones make of a point, as of the last [`crate::physics::sync`].
pub fn pull_at(world: &World, point: Vec3) -> Pull {
    let mut pull = Pull::default();
    let physics = world.physics();
    if physics.zones.is_empty() {
        return pull;
    }
    let everything = crate::QueryOptions { sensors: true, ..Default::default() };
    let around = physics.overlap(Shape::Sphere { radius: 0.01 }, point, glam::Quat::IDENTITY, &everything);
    for id in around {
        if let Some(zone) = world.scene.get(id).and_then(|o| o.body.as_ref()).and_then(|b| b.zone.as_ref()) {
            zone.add(&world.scene, id, point, &mut pull);
        }
    }
    pull
}

/// Gravity at a point (m/s²).
pub fn gravity_at(world: &World, point: Vec3) -> Vec3 {
    pull_at(world, point).gravity.map_or(world.physics().gravity, |g| g.1)
}
