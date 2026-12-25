//! Motion sensors of a gamepad: how it turns, shakes and tilts.
//!
//! Axes as the player holds the pad: x to the right, y up out of its face, z towards the player.

use glam::Vec3;

/// What the sensors of a pad say this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    /// Turning in radians per second around the three axes, counter-clockwise. The drift of a pad at rest is taken off.
    pub gyro: Vec3,
    /// Acceleration in g. A pad lying on a table reads (0, 1, 0).
    pub acceleration: Vec3,
    /// Where the ground is, a unit vector that hand movement does not disturb.
    pub down: Vec3,
}

impl Default for Motion {
    fn default() -> Self {
        Self { gyro: Vec3::ZERO, acceleration: Vec3::Y, down: Vec3::NEG_Y }
    }
}

/// Slower than this, in radians per second, is drift when the pad also does not move.
const DRIFT: f32 = 0.02;

/// Turns raw samples into [`Motion`].
#[derive(Clone, Debug, Default)]
pub struct Tracker {
    /// What the gyroscope reads at rest.
    drift: Vec3,
    /// Seconds the pad has been lying still.
    still: f32,
    now: Motion,
    started: bool,
    /// Turned since [`Tracker::take`], in radians, and how long that took.
    turned: Vec3,
    time: f32,
}

impl Tracker {
    /// One sample: radians per second, g, and the seconds since the last one.
    pub fn sample(&mut self, gyro: Vec3, acceleration: Vec3, dt: f32) {
        if !(gyro.is_finite() && acceleration.is_finite() && dt > 0.0) {
            return;
        }
        let dt = dt.min(0.1);
        let shake = (acceleration - self.now.acceleration).length();
        let rest = (gyro - self.drift).length() < DRIFT && shake < 0.03 && (acceleration.length() - 1.0).abs() < 0.1;
        self.still = if rest { self.still + dt } else { 0.0 };
        if self.still > 0.5 {
            self.drift += (gyro - self.drift) * dt.min(1.0);
        }
        let gyro = gyro - self.drift;
        // The ground stays where it is while the pad turns, so for the pad it turns the other way.
        let mut up = -self.now.down;
        up -= gyro.cross(up) * dt;
        let size = acceleration.length();
        if !self.started && size > 0.1 {
            up = acceleration / size;
            self.started = true;
        } else if (size - 1.0).abs() < 0.2 {
            up = up.lerp(acceleration / size, (dt * 2.0).min(1.0));
        }
        self.now = Motion { gyro, acceleration, down: -up.try_normalize().unwrap_or(Vec3::Y) };
        self.turned += gyro * dt;
        self.time += dt;
    }

    /// The motion since the last call, `None` when no sample came. Its `gyro` is the average, so that nothing between
    /// two frames is lost.
    pub fn take(&mut self) -> Option<Motion> {
        if self.time <= 0.0 {
            return None;
        }
        let gyro = std::mem::take(&mut self.turned) / std::mem::take(&mut self.time);
        Some(Motion { gyro, ..self.now })
    }
}
