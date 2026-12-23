//! Vehicle data (`Object::vehicle`): raycast wheels, tracks, balance, thrusters and wings.
//!
//! The data lives on an object with a dynamic body. The simulation itself lives in `spark-physics`, which reads this
//! component every fixed step: one ray per wheel, a spring-damper suspension and a few forces applied at the contact
//! point. Keeping the component here means a script can drive it without a physics dependency.
//!
//! A vehicle is authored like an emitter: a scene file writes `[node.vehicle]`, the inspector and commands edit it
//! through the registry, and `vehicle.of(obj)` returns the one an object already has. Its reflected form is
//! [`VehicleMeta`]: the wheels and the tuning. The driver inputs and the per-wheel state are runtime state and never
//! reach a file.

use glam::{Quat, Vec3};
use spark_reflect::{Reflect, ReflectEnum, ReflectError, TypeInfo, Value};

/// A 0.7 m wheel matches a small car's wheel arch.
pub const DEFAULT_WHEEL_RADIUS: f32 = 0.35;
/// A 30 cm spring gives a car visible travel without bottoming out on every bump.
pub const DEFAULT_SUSPENSION_REST: f32 = 0.3;
/// Supports a 1.2 t car with about 12 cm of compression per wheel.
pub const DEFAULT_SUSPENSION_STIFFNESS: f32 = 25_000.0;
/// Damps the spring near critical so a car settles instead of pogoing after a drop.
pub const DEFAULT_SUSPENSION_DAMPING: f32 = 3_000.0;
/// Pushes a 1.2 t car to 100 km/h in a few seconds.
pub const DEFAULT_ENGINE_FORCE: f32 = 8_000.0;
/// Stops a 1.2 t car faster than the engine can accelerate it.
pub const DEFAULT_BRAKE_FORCE: f32 = 12_000.0;
/// A real car's front wheels turn about 30 degrees each way.
pub const DEFAULT_MAX_STEER: f32 = 30.0 * std::f32::consts::PI / 180.0;
/// Full tyre grip; lower values slide like ice.
pub const DEFAULT_GRIP: f32 = 1.0;

/// A warm engine idles around here (rpm).
pub const DEFAULT_IDLE_RPM: f32 = 850.0;
/// The rev limiter cuts fuel at the redline (rpm).
pub const DEFAULT_REDLINE_RPM: f32 = 7000.0;
/// An automatic upshifts above this engine speed (rpm).
pub const DEFAULT_UP_RPM: f32 = 6200.0;
/// An automatic downshifts below this engine speed (rpm).
pub const DEFAULT_DOWN_RPM: f32 = 2400.0;
/// About 3.4 turns of the engine per wheel turn keeps a car geared for the road.
pub const DEFAULT_FINAL_DRIVE: f32 = 3.4;
/// First gear multiplies engine torque the most.
pub const DEFAULT_REVERSE_RATIO: f32 = 3.5;
/// A wheel of this inertia (kg*m^2) spins up over a few steps instead of in one.
pub const DEFAULT_WHEEL_INERTIA: f32 = 2.5;
/// Torque grows with engine speed, peaks, then falls near the redline (Nm at rpm).
pub const DEFAULT_TORQUE_CURVE: &[TorquePoint] = &[
    TorquePoint { rpm: 1000.0, torque: 220.0 },
    TorquePoint { rpm: 2500.0, torque: 320.0 },
    TorquePoint { rpm: 4200.0, torque: 360.0 },
    TorquePoint { rpm: 5500.0, torque: 330.0 },
    TorquePoint { rpm: 6500.0, torque: 280.0 },
    TorquePoint { rpm: 7000.0, torque: 220.0 },
];
/// Forward gear ratios of a six-speed road car (first is the shortest).
pub const DEFAULT_GEAR_RATIOS: &[f32] = &[3.8, 2.4, 1.7, 1.3, 1.05, 0.85];
/// Pacejka lateral stiffness: how quickly lateral force builds with slip angle.
pub const DEFAULT_TIRE_B: f32 = 10.0;
/// Pacejka shape factor: the force peaks near 15 degrees of slip and keeps most of its grip past the peak.
pub const DEFAULT_TIRE_C: f32 = 1.3;
/// The peak friction coefficient of a tyre on dry tarmac.
pub const DEFAULT_TIRE_D: f32 = 1.0;
/// Pacejka curvature: how flat the tyre is past its peak.
pub const DEFAULT_TIRE_E: f32 = 0.97;
/// Longitudinal stiffness: drive/brake force builds faster with slip than sideways force does with slip angle.
pub const DEFAULT_TIRE_LONGITUDINAL_B: f32 = 12.0;
/// A tyre loses this share of its peak grip per unit of its nominal load above nominal.
pub const DEFAULT_LOAD_SENSITIVITY: f32 = 0.12;
/// A limited-slip differential may move at most this share of the axle torque to the slower wheel.
pub const DEFAULT_LIMITED_SLIP_BIAS: f32 = 0.4;

/// One point of the engine torque curve: `torque` (Nm) at `rpm`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct TorquePoint {
    /// Engine speed (rpm).
    pub rpm: f32,
    /// Crank torque at that speed (Nm).
    pub torque: f32,
}

impl Default for TorquePoint {
    fn default() -> Self {
        DEFAULT_TORQUE_CURVE[0]
    }
}

/// How the differential splits one axle's torque between its two driven wheels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum Differential {
    /// Both wheels always get the same torque: a spinning wheel takes the drive away from the one with grip.
    #[default]
    #[reflect(name = "open")]
    Open,
    /// The slower wheel gets a growing share of the torque, up to `limited_slip_bias`.
    #[reflect(name = "limited_slip")]
    LimitedSlip,
}

/// A simplified Pacejka tyre for one axle: peak grip `d`, shape `c`, stiffness `b` and curvature `e`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Tire {
    /// Lateral stiffness (how fast side force builds with slip angle).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub b: f32,
    /// Shape factor; the peak sits near this fraction of `d`.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub c: f32,
    /// Peak friction coefficient (times the wheel load gives peak force).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.01)]
    pub d: f32,
    /// Curvature: 1 keeps the curve flat past the peak, lower falls off faster.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub e: f32,
    /// Longitudinal stiffness (how fast drive/brake force builds with slip ratio).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub longitudinal_b: f32,
    /// Peak grip lost per unit of load above the tyre's nominal load (0 = no load sensitivity).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.01)]
    pub load_sensitivity: f32,
}

impl Default for Tire {
    fn default() -> Self {
        Self {
            b: DEFAULT_TIRE_B,
            c: DEFAULT_TIRE_C,
            d: DEFAULT_TIRE_D,
            e: DEFAULT_TIRE_E,
            longitudinal_b: DEFAULT_TIRE_LONGITUDINAL_B,
            load_sensitivity: DEFAULT_LOAD_SENSITIVITY,
        }
    }
}

/// Engine, gearbox, differential, tyres and aero of a car. Its presence switches the physics step from the simple
/// force model to the drivetrain model: without it a car keeps driving exactly as before.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct Drivetrain {
    /// Engine torque curve, sorted by rpm; an empty curve keeps a flat `engine_force`.
    pub torque: Vec<TorquePoint>,
    /// Idle speed (rpm). The engine never reports less than this while a gear is engaged.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 10.0)]
    pub idle_rpm: f32,
    /// Fuel cut above this engine speed (rpm).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 10.0)]
    pub redline_rpm: f32,
    /// Forward gear ratios, first (shortest) first. Empty means neutral only.
    pub gears: Vec<f32>,
    /// Reverse gear ratio.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub reverse: f32,
    /// Final-drive ratio between the gearbox and the wheels.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub final_drive: f32,
    /// An automatic upshifts above this engine speed (rpm).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 10.0)]
    pub up_rpm: f32,
    /// An automatic downshifts below this engine speed (rpm).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 10.0)]
    pub down_rpm: f32,
    /// When true `Vehicle:shift` is the only way to change gear.
    pub manual: bool,
    /// How much of the engine torque reaches the gearbox (0 = fully disengaged, 1 = fully engaged).
    #[reflect(range = 0.0..=1.0, clamp, step = 0.01)]
    pub clutch: f32,
    /// How the differential shares one axle's torque between its left and right wheel.
    pub differential: Differential,
    /// Share of the axle torque a limited slip may move to the slower wheel (0..0.5).
    #[reflect(range = 0.0..=0.5, clamp, step = 0.01)]
    pub limited_slip_bias: f32,
    /// Wheel moment of inertia (kg*m^2): a heavier wheel spins up and locks slower.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub wheel_inertia: f32,
    /// Tyre of the front axle.
    pub front_tire: Tire,
    /// Tyre of the rear axle.
    pub rear_tire: Tire,
    /// Anti-roll bar stiffness of the front axle (N per unit compression difference).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    pub anti_roll_front: f32,
    /// Anti-roll bar stiffness of the rear axle (N per unit compression difference).
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    pub anti_roll_rear: f32,
    /// Downforce in N per (m/s)^2 of forward speed, applied down the body's -Y.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub downforce: f32,
    /// ABS releases a brake that would lock a wheel.
    pub abs: bool,
    /// Traction control cuts engine torque when a driven wheel spins.
    pub traction_control: bool,
}

impl Default for Drivetrain {
    fn default() -> Self {
        Self {
            torque: DEFAULT_TORQUE_CURVE.to_vec(),
            idle_rpm: DEFAULT_IDLE_RPM,
            redline_rpm: DEFAULT_REDLINE_RPM,
            gears: DEFAULT_GEAR_RATIOS.to_vec(),
            reverse: DEFAULT_REVERSE_RATIO,
            final_drive: DEFAULT_FINAL_DRIVE,
            up_rpm: DEFAULT_UP_RPM,
            down_rpm: DEFAULT_DOWN_RPM,
            manual: false,
            clutch: 1.0,
            differential: Differential::Open,
            limited_slip_bias: DEFAULT_LIMITED_SLIP_BIAS,
            wheel_inertia: DEFAULT_WHEEL_INERTIA,
            front_tire: Tire::default(),
            rear_tire: Tire::default(),
            anti_roll_front: 0.0,
            anti_roll_rear: 0.0,
            downforce: 0.0,
            abs: false,
            traction_control: false,
        }
    }
}

impl Drivetrain {
    /// Engine torque (Nm) at `rpm`, read from the curve; a flat `fallback` when the curve is empty.
    pub fn torque_at(&self, rpm: f32, fallback: f32) -> f32 {
        if self.torque.is_empty() {
            return fallback.max(0.0);
        }
        // The curve is authored in any order: sort a tiny copy rather than mutating the live component.
        let mut points = self.torque.clone();
        points.sort_by(|a, b| a.rpm.total_cmp(&b.rpm));
        if rpm <= points[0].rpm {
            return points[0].torque;
        }
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if rpm <= b.rpm {
                let span = (b.rpm - a.rpm).max(f32::EPSILON);
                let t = ((rpm - a.rpm) / span).clamp(0.0, 1.0);
                return a.torque + (b.torque - a.torque) * t;
            }
        }
        points[points.len() - 1].torque
    }

    /// The ratio of `gear` (`-1` reverse, `0` neutral, `1..` forward), before `final_drive`.
    pub fn ratio(&self, gear: i32) -> f32 {
        if gear < 0 {
            self.reverse
        } else if gear == 0 {
            0.0
        } else {
            self.gears.get((gear - 1) as usize).copied().unwrap_or(0.0)
        }
    }

    /// The last valid forward gear (`0` when the gearbox has no forward ratios).
    pub fn top_gear(&self) -> i32 {
        self.gears.len().min(i32::MAX as usize) as i32
    }
}

/// Turns a vehicle on wheels into one on tracks: the wheels of a side run together and the difference between the sides
/// steers. A drivetrain is not used.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Tracks {
    /// Speed of the tracks at full throttle, in m/s.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m/s", step = 0.1)]
    pub speed: f32,
    /// Turn of the hull at full steer, in rad/s.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "rad/s", step = 0.05)]
    pub turn: f32,
}

impl Default for Tracks {
    fn default() -> Self {
        Self { speed: 14.0, turn: 1.0 }
    }
}

/// Keeps a two-wheeler upright and leans it into turns. A machine without wheels, such as a helicopter or a hovercraft,
/// is held level and tilts with `pitch` and `roll`.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Balance {
    /// Largest lean in radians. The steering narrows with speed so that a turn never needs more.
    #[reflect(range = 0.0..=1.4, clamp, unit = "rad", step = 0.01)]
    pub max_lean: f32,
    /// How hard the rider rights the machine, in rad/s² per radian.
    #[reflect(range = 0.0..=1000.0, clamp, step = 1.0)]
    pub strength: f32,
    /// How quickly swaying stops, in 1/s.
    #[reflect(range = 0.0..=100.0, clamp, step = 0.5)]
    pub damping: f32,
}

impl Default for Balance {
    fn default() -> Self {
        Self { max_lean: 0.8, strength: 80.0, damping: 16.0 }
    }
}

/// The driver input a thruster or a wing listens to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum Control {
    /// None: a thruster runs with `throttle`, a wing stands still.
    #[default]
    #[reflect(name = "none")]
    None,
    /// `pitch`: 1 lifts the nose.
    #[reflect(name = "pitch")]
    Pitch,
    /// `roll`: 1 leans to the right.
    #[reflect(name = "roll")]
    Roll,
    /// `steer`: 1 turns the nose to the right.
    #[reflect(name = "yaw")]
    Yaw,
}

/// Where a thruster works.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReflectEnum)]
pub enum Medium {
    #[default]
    #[reflect(name = "any")]
    Any,
    /// Only below the surface of a water volume: a ship's screw.
    #[reflect(name = "water")]
    Water,
    /// Only above it.
    #[reflect(name = "air")]
    Air,
}

/// A propeller, a screw, a rotor or a jet: a force at a point of the body.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Thruster {
    /// Where it pushes, in the body's local space.
    pub position: Vec3,
    /// Which way it pushes the body, in local space.
    pub direction: Vec3,
    /// Force at full input, in N.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    pub force: f32,
    /// Speed along `direction` at which it stops pushing, in m/s; 0 = it always pushes with full force.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m/s", step = 1.0)]
    pub top_speed: f32,
    /// Where it works.
    pub medium: Medium,
    /// What runs it. A thruster for turning pushes the way that turns the body as asked, whichever side it is on.
    pub control: Control,
    /// How far it swings with `steer`, `pitch` and `roll`, in radians: an outboard motor, a helicopter's rotor.
    #[reflect(range = 0.0..=1.5, clamp, unit = "rad", step = 0.01)]
    pub swing: f32,
}

impl Default for Thruster {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            direction: Vec3::NEG_Z,
            force: 5000.0,
            top_speed: 0.0,
            medium: Medium::Any,
            control: Control::None,
            swing: 0.0,
        }
    }
}

/// A wing, a tail fin, a keel or a rudder. It lifts across the flow, in air or in water, and stalls when it meets the
/// flow too steeply.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Wing {
    /// Where the lift acts, in the body's local space.
    pub position: Vec3,
    /// The side it lifts to, in local space: `[0, 1, 0]` for a wing, `[1, 0, 0]` for a fin or a keel.
    pub up: Vec3,
    /// Area in square metres.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.1)]
    pub area: f32,
    /// Span over depth: a glider has 20, a keel 1. A slender wing lifts more and drags less.
    #[reflect(range = 0.1..=100.0, clamp, step = 0.1)]
    pub aspect: f32,
    /// Angle to the flow at which it stalls, in radians.
    #[reflect(range = 0.01..=1.5, clamp, unit = "rad", step = 0.01)]
    pub stall: f32,
    /// Angle it is built in with, in radians: a few degrees carry a plane in level flight.
    #[reflect(range = -1.0..=1.0, clamp, unit = "rad", step = 0.01)]
    pub angle: f32,
    /// The input that turns it.
    pub control: Control,
    /// How far the input turns it, in radians.
    #[reflect(range = 0.0..=1.0, clamp, unit = "rad", step = 0.01)]
    pub swing: f32,
}

impl Default for Wing {
    fn default() -> Self {
        Self { position: Vec3::ZERO, up: Vec3::Y, area: 1.0, aspect: 6.0, stall: 0.28, angle: 0.0, control: Control::None, swing: 0.25 }
    }
}

/// One wheel: where it is mounted, how it is sprung and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
pub struct Wheel {
    /// Mount point in the body's local space, in metres. The step casts the suspension ray down from here.
    pub position: Vec3,
    /// Wheel radius in metres. The ray reaches `suspension_rest + radius` below the mount.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m", step = 0.01)]
    pub radius: f32,
    /// Suspension length at rest, in metres.
    #[reflect(range = 0.0..=f32::MAX, clamp, unit = "m", step = 0.01)]
    pub suspension_rest: f32,
    /// Spring stiffness in N/m.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    pub stiffness: f32,
    /// Damper strength in N·s/m.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    pub damping: f32,
    /// This wheel turns with `steer`.
    pub steer: bool,
    /// This wheel receives engine force from `throttle`.
    pub drive: bool,
    /// This wheel brakes with `brake` (and with `handbrake`).
    pub brake: bool,
}

impl Default for Wheel {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            radius: DEFAULT_WHEEL_RADIUS,
            suspension_rest: DEFAULT_SUSPENSION_REST,
            stiffness: DEFAULT_SUSPENSION_STIFFNESS,
            damping: DEFAULT_SUSPENSION_DAMPING,
            steer: false,
            drive: false,
            brake: false,
        }
    }
}

/// What the last step found for one wheel (written by `spark-physics`, read by scripts).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelState {
    /// The suspension ray hit something.
    pub contact: bool,
    /// Suspension compression 0..1 (0 = fully extended, 1 = bottomed out).
    pub compression: f32,
    /// World-space contact point in metres (the mount point while airborne).
    pub point: Vec3,
    /// Visual spin angle in radians, accumulated from the wheel's angular velocity.
    pub spin: f32,
    /// Longitudinal slip ratio (`(wheel speed - ground speed) / ground speed`): positive spins, negative locks.
    pub slip_ratio: f32,
    /// Slip angle in radians: the angle between the wheel's heading and its velocity.
    pub slip_angle: f32,
    /// Wheel angular velocity in rad/s (zero, or braked towards zero, when locked).
    pub angular_velocity: f32,
}

/// Driver inputs, each `-1..1` or `0..1`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VehicleInput {
    /// `-1` reverse, `1` forward.
    pub throttle: f32,
    /// `-1` left, `1` right.
    pub steer: f32,
    /// `0` no brake, `1` full brake.
    pub brake: f32,
    /// Full brake on every wheel; throttle is ignored while true.
    pub handbrake: bool,
    /// `1` lifts the nose, `-1` lowers it.
    pub pitch: f32,
    /// `1` leans to the right, `-1` to the left.
    pub roll: f32,
}

impl VehicleInput {
    /// What a control asks for.
    pub fn of(&self, control: Control) -> f32 {
        let value = match control {
            Control::None => self.throttle,
            Control::Pitch => self.pitch,
            Control::Roll => self.roll,
            Control::Yaw => self.steer,
        };
        if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 }
    }
}

/// How strong and how grippy the car is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VehicleTuning {
    /// Engine force in N, split between the drive wheels.
    pub engine_force: f32,
    /// Brake force in N, split between the braked wheels.
    pub brake_force: f32,
    /// Largest steering angle in radians.
    pub max_steer: f32,
    /// Lateral-friction coefficient; the sideways force never exceeds `grip * load`.
    pub grip: f32,
}

impl Default for VehicleTuning {
    fn default() -> Self {
        Self { engine_force: DEFAULT_ENGINE_FORCE, brake_force: DEFAULT_BRAKE_FORCE, max_steer: DEFAULT_MAX_STEER, grip: DEFAULT_GRIP }
    }
}

/// A raycast-wheel vehicle on an object with a dynamic body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vehicle {
    /// The wheels, in the order their state is reported.
    pub wheels: Vec<Wheel>,
    /// Driver inputs.
    pub input: VehicleInput,
    /// Engine, brake and grip tuning of the simple model.
    pub tuning: VehicleTuning,
    /// Engine, gearbox, differential, tyres and aero. `None` = the simple force model.
    pub drivetrain: Option<Drivetrain>,
    /// Steers with the difference between the left and the right wheels.
    pub tracks: Option<Tracks>,
    /// Holds a two-wheeler up, or a flying machine level.
    pub balance: Option<Balance>,
    pub thrusters: Vec<Thruster>,
    pub wings: Vec<Wing>,
    /// A wing of the last step met the flow too steeply to carry.
    pub stalled: bool,
    /// Engine speed of the last step (rpm), for telemetry and a HUD.
    pub rpm: f32,
    /// Engaged gear of the last step: `-1` reverse, `0` neutral, `1..` forward.
    pub gear: i32,
    /// Seconds left before an automatic may shift again (prevents hunting at a threshold).
    pub shift_timer: f32,
    /// Wheel angular velocity in rad/s, one per wheel, integrated by the physics step.
    pub wheel_velocity: Vec<f32>,
    /// Per-wheel state of the last fixed step, in wheel order.
    pub state: Vec<WheelState>,
}

impl Vehicle {
    /// A vehicle with `wheels` and `tuning`, and zeroed inputs, drivetrain and wheel state.
    pub fn new(wheels: Vec<Wheel>, tuning: VehicleTuning) -> Self {
        let state = vec![WheelState::default(); wheels.len()];
        let wheel_velocity = vec![0.0; wheels.len()];
        Self {
            wheels,
            input: VehicleInput::default(),
            tuning,
            drivetrain: None,
            tracks: None,
            balance: None,
            thrusters: Vec::new(),
            wings: Vec::new(),
            stalled: false,
            rpm: 0.0,
            gear: 0,
            shift_timer: 0.0,
            wheel_velocity,
            state,
        }
    }

    /// Forward speed in m/s: the body velocity along its local -Z (negative when reversing).
    pub fn forward_speed(&self, rotation: Quat, velocity: Vec3) -> f32 {
        velocity.dot(rotation * Vec3::NEG_Z)
    }

    /// Puts a drivetrain on the car: first gear, idle rpm and every wheel at rest.
    pub fn with_drivetrain(mut self, drivetrain: Drivetrain) -> Self {
        self.rpm = drivetrain.idle_rpm.max(0.0);
        self.gear = if drivetrain.gears.is_empty() { 0 } else { 1 };
        self.shift_timer = 0.0;
        self.drivetrain = Some(drivetrain);
        self.wheel_velocity.clear();
        self.wheel_velocity.resize(self.wheels.len(), 0.0);
        self
    }

    /// Engages `gear` directly and switches the gearbox to manual: `-1` reverse, `0` neutral, `1..` forward.
    /// Out-of-range gears clamp to the gearbox. A vehicle without a drivetrain ignores the call.
    pub fn shift(&mut self, gear: i32) {
        let Some(drivetrain) = self.drivetrain.as_mut() else { return };
        drivetrain.manual = true;
        let top = drivetrain.top_gear();
        if top == 0 {
            self.gear = 0;
        } else if gear < 0 {
            self.gear = if drivetrain.reverse > 0.0 { -1 } else { 0 };
        } else {
            self.gear = gear.min(top);
        }
        self.shift_timer = 0.0;
    }
}

/// The reflected form of [`Vehicle`]: the wheels and the tuning, flattened into one table. The driver inputs and the
/// per-wheel state are runtime state (the physics step writes them), so they are not reflected and never saved.
///
/// A scene file writes `[node.vehicle] wheels = [{ position = ..., steer = ... }] engine_force = ...`; the registry,
/// the inspector, the commands and the Luau API read this metadata.
#[derive(Clone, Debug, PartialEq, Reflect)]
struct VehicleMeta {
    /// The wheels, in the order their state is reported. Each needs a local mount point.
    wheels: Vec<Wheel>,
    /// Engine force in N, split between the drive wheels.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    engine_force: f32,
    /// Brake force in N, split between the braked wheels.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 100.0)]
    brake_force: f32,
    /// Largest steering angle in radians.
    #[reflect(range = 0.0..=std::f32::consts::FRAC_PI_2, clamp, unit = "rad")]
    max_steer: f32,
    /// Lateral-friction coefficient; the sideways force never exceeds `grip * load`.
    #[reflect(range = 0.0..=f32::MAX, clamp, step = 0.01)]
    grip: f32,
    /// Engine, gearbox, differential, tyres and aero. Absent = the simple force model.
    drivetrain: Option<Drivetrain>,
    /// Tracks in place of steered wheels: a tank, an excavator.
    tracks: Option<Tracks>,
    /// Holds a motorcycle up and leans it into turns; holds a machine without wheels level.
    balance: Option<Balance>,
    /// Propellers, screws, rotors and jets.
    thrusters: Vec<Thruster>,
    /// Wings, fins, keels and rudders.
    wings: Vec<Wing>,
}

impl Default for VehicleMeta {
    fn default() -> Self {
        Self::from(&Vehicle::default())
    }
}

impl From<&Vehicle> for VehicleMeta {
    fn from(v: &Vehicle) -> Self {
        Self {
            wheels: v.wheels.clone(),
            engine_force: v.tuning.engine_force,
            brake_force: v.tuning.brake_force,
            max_steer: v.tuning.max_steer,
            grip: v.tuning.grip,
            drivetrain: v.drivetrain.clone(),
            tracks: v.tracks,
            balance: v.balance,
            thrusters: v.thrusters.clone(),
            wings: v.wings.clone(),
        }
    }
}

impl From<VehicleMeta> for Vehicle {
    /// The authored part of a vehicle; inputs start at zero and the state is empty (the physics step fills it).
    fn from(m: VehicleMeta) -> Self {
        let tuning = VehicleTuning { engine_force: m.engine_force, brake_force: m.brake_force, max_steer: m.max_steer, grip: m.grip };
        let mut vehicle = Self::new(m.wheels, tuning);
        if let Some(drivetrain) = m.drivetrain {
            vehicle = vehicle.with_drivetrain(drivetrain);
        }
        vehicle.tracks = m.tracks;
        vehicle.balance = m.balance;
        vehicle.thrusters = m.thrusters;
        vehicle.wings = m.wings;
        vehicle
    }
}

impl Reflect for Vehicle {
    /// The metadata of [`VehicleMeta`], under the name `Vehicle` (errors and tools name the component's type).
    fn type_info() -> &'static TypeInfo {
        static INFO: std::sync::OnceLock<TypeInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(|| {
            let meta = VehicleMeta::type_info();
            TypeInfo { name: "Vehicle", doc: meta.doc, fields: meta.fields }
        })
    }
    fn to_value(&self) -> Value {
        VehicleMeta::from(self).to_value()
    }
    fn from_value(v: &Value) -> Result<Self, ReflectError> {
        Ok(VehicleMeta::from_value(v)?.into())
    }
    fn get(&self, path: &str) -> Result<Value, ReflectError> {
        VehicleMeta::from(self).get(path)
    }
    fn set(&mut self, path: &str, v: Value) -> Result<(), ReflectError> {
        let mut m = VehicleMeta::from(&*self);
        m.set(path, v)?;
        // Inputs, the drivetrain's running state and the wheel state are runtime state that no file, inspector or
        // command carries: editing the wheels or the tuning keeps the car driving. Both lists follow the wheel list.
        let (input, state) = (self.input, std::mem::take(&mut self.state));
        let (rpm, gear, shift_timer) = (self.rpm, self.gear, self.shift_timer);
        let wheel_velocity = std::mem::take(&mut self.wheel_velocity);
        let mut next = Self::from(m);
        next.input = input;
        next.state = state;
        next.state.resize(next.wheels.len(), WheelState::default());
        next.wheel_velocity = wheel_velocity;
        next.wheel_velocity.resize(next.wheels.len(), 0.0);
        next.rpm = rpm;
        next.gear = gear;
        next.shift_timer = shift_timer;
        *self = next;
        Ok(())
    }
}
