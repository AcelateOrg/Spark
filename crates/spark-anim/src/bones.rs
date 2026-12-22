//! What bones do besides playing clips: following other bones, aiming, and swinging like springs.
//!
//! The parts here are plain data and the math on it; `spark-core` applies them to the bones of an instance.

use glam::{Quat, Vec3};
use spark_reflect::{Reflect, ReflectEnum};

/// Most bones one chain of springs drives.
pub const MAX_SPRING_BONES: usize = 256;
/// Most springs, and most constraints, of one character.
pub const MAX_BONE_RULES: usize = 256;
/// Longest step of a spring; a longer frame takes several.
const SPRING_STEP: f32 = 1.0 / 120.0;
/// Most steps of one frame. A slower frame simulates less time instead of taking even longer.
const SPRING_STEPS: usize = 12;
/// A bone that moves farther in one frame was put elsewhere: its springs go along (m).
const TELEPORT: f32 = 2.5;

/// A ball that springs do not enter: a head, a hip, a thigh.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SpringBall {
    pub bone: String,
    /// Center in the space of the bone.
    pub offset: Vec3,
    #[reflect(range = 0.0..=100.0, clamp, unit = "m", step = 0.005)]
    pub radius: f32,
}

impl Default for SpringBall {
    fn default() -> Self {
        Self { bone: String::new(), offset: Vec3::ZERO, radius: 0.1 }
    }
}

/// A chain of bones that swings behind the animation: a tail, hair, ears, a strap, a cape.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct SpringBones {
    /// The first bone; all bones below it swing too.
    pub bone: String,
    /// How fast the bones go back to the animation: swings per second. 0 = only gravity and the damping hold them.
    #[reflect(range = 0.0..=15.0, clamp, unit = "Hz", step = 0.1)]
    pub stiffness: f32,
    /// How fast a swing dies out: 0 = never, 1 = it does not swing over.
    #[reflect(range = 0.0..=5.0, clamp, step = 0.05)]
    pub damping: f32,
    /// Pull (world space).
    #[reflect(unit = "m/s2")]
    pub gravity: Vec3,
    /// Thickness of the bones for the balls below.
    #[reflect(range = 0.0..=100.0, clamp, unit = "m", step = 0.005)]
    pub radius: f32,
    pub balls: Vec<SpringBall>,
    /// How much of the swing is applied.
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub weight: f32,
}

impl Default for SpringBones {
    fn default() -> Self {
        Self { bone: String::new(), stiffness: 2.5, damping: 0.35, gravity: Vec3::ZERO, radius: 0.02, balls: Vec::new(), weight: 1.0 }
    }
}

/// What a constrained bone takes from its source.
#[derive(Clone, Copy, Debug, Default, PartialEq, ReflectEnum)]
pub enum BoneRule {
    /// The place and the turn of the source.
    #[default]
    #[reflect(name = "copy")]
    Copy,
    #[reflect(name = "copy_position")]
    CopyPosition,
    #[reflect(name = "copy_rotation")]
    CopyRotation,
    #[reflect(name = "copy_scale")]
    CopyScale,
    /// Turns `axis` of the bone to the source.
    #[reflect(name = "aim")]
    Aim {
        /// In the space of the bone.
        #[reflect(default = Vec3::NEG_Z)]
        axis: Vec3,
        /// Farthest turn away from the animation.
        #[reflect(unit = "rad", default = std::f32::consts::PI)]
        limit: f32,
    },
    /// Takes the turn of the source around one axis only: a forearm that follows the hand by half does not wring.
    #[reflect(name = "twist")]
    Twist {
        /// Along the bone, in its space.
        #[reflect(default = Vec3::Y)]
        axis: Vec3,
    },
}

/// A bone that follows another bone or an object, after the clips and the inverse kinematics.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct BoneConstraint {
    pub bone: String,
    pub rule: BoneRule,
    /// A bone of the same model, otherwise the name of an object of the scene.
    pub source: String,
    #[reflect(range = 0.0..=1.0, clamp, step = 0.05)]
    pub weight: f32,
    /// Keeps the distance and the turn the two have in the rest pose, instead of making them the same.
    pub keep_offset: bool,
}

impl Default for BoneConstraint {
    fn default() -> Self {
        Self { bone: String::new(), rule: BoneRule::Copy, source: String::new(), weight: 1.0, keep_offset: false }
    }
}

/// Checks what does not need the model.
pub fn check(springs: &[SpringBones], constraints: &[BoneConstraint]) -> Result<(), String> {
    for (what, count) in [("springs", springs.len()), ("constraints", constraints.len())] {
        if count > MAX_BONE_RULES {
            return Err(format!("{what}: {count} is more than the {MAX_BONE_RULES} a character can have"));
        }
    }
    for (i, s) in springs.iter().enumerate() {
        if s.bone.is_empty() {
            return Err(format!("springs[{i}].bone: names no bone"));
        }
        let numbers = [s.stiffness, s.damping, s.radius, s.weight];
        if !s.gravity.is_finite() || numbers.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(format!("springs[{i}]: expected finite numbers of 0 or more"));
        }
        if let Some(j) =
            s.balls.iter().position(|b| b.bone.is_empty() || !b.offset.is_finite() || !(b.radius >= 0.0 && b.radius.is_finite()))
        {
            return Err(format!("springs[{i}].balls[{j}]: expected a bone, a finite offset and a radius of 0 or more"));
        }
    }
    for (i, c) in constraints.iter().enumerate() {
        if c.bone.is_empty() || c.source.is_empty() {
            return Err(format!("constraints[{i}]: needs a bone and its source"));
        }
        let axis = match c.rule {
            BoneRule::Aim { axis, limit } if limit.is_finite() => axis,
            BoneRule::Aim { .. } => Vec3::ZERO,
            BoneRule::Twist { axis } => axis,
            _ => Vec3::Y,
        };
        if axis.try_normalize().is_none() || !(0.0..=1.0).contains(&c.weight) {
            return Err(format!("constraints[{i}]: expected an axis that is not zero and a weight in 0..1"));
        }
    }
    Ok(())
}

/// A [`BoneConstraint`] of a model in a scene.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundConstraint {
    pub spec: BoneConstraint,
    pub node: usize,
    pub source: spark_types::ObjectId,
    /// From the source to the bone in the rest pose.
    pub offset: glam::Affine3A,
}

/// One bone of a spring chain.
#[derive(Clone, Debug, PartialEq)]
pub struct SpringJoint {
    pub node: usize,
    /// Its end in its own space (the next bone).
    pub tail: Vec3,
    /// Where the end is now and how fast it moves, in the world. `None` = it starts where the animation has it.
    pub state: Option<(Vec3, Vec3)>,
    /// Where the bone started in the last frame.
    pub head: Vec3,
}

/// [`SpringBones`] of a model, parents before children.
#[derive(Clone, Debug, PartialEq)]
pub struct SpringChain {
    pub joints: Vec<SpringJoint>,
    pub balls: Vec<(usize, Vec3, f32)>,
    pub spec: SpringBones,
}

/// One bone as the animation has it, in the world.
pub struct SpringPose {
    pub head: Vec3,
    /// The end of the bone where the animation wants it.
    pub rest: Vec3,
}

impl SpringJoint {
    /// Lets the end of the bone swing for `dt` seconds and returns the turn (in the world) that brings it there.
    pub fn swing(&mut self, spec: &SpringBones, pose: &SpringPose, balls: &[(Vec3, f32)], dt: f32) -> Quat {
        let rest = pose.rest - pose.head;
        let length = rest.length();
        if !(length > 1e-5 && length.is_finite()) {
            return Quat::IDENTITY;
        }
        let moved = pose.head - self.head;
        let (mut at, mut speed) = match self.state {
            Some((at, speed)) if moved.length() <= TELEPORT => (at, speed),
            Some((at, speed)) => (at + moved, speed),
            None => (pose.rest, Vec3::ZERO),
        };
        self.head = pose.head;
        let omega = std::f32::consts::TAU * spec.stiffness;
        let steps = ((dt / SPRING_STEP).ceil() as usize).min(SPRING_STEPS);
        let h = (dt / steps.max(1) as f32).min(SPRING_STEP);
        // Without a spring the damping still needs a rate.
        let drag = (-2.0 * spec.damping * omega.max(2.0) * h).exp();
        for _ in 0..steps {
            speed = (speed + ((pose.rest - at) * omega * omega + spec.gravity) * h) * drag;
            let from = at;
            at += speed * h;
            for &(center, radius) in balls {
                let out = at - center;
                let least = radius + spec.radius;
                if out.length_squared() < least * least {
                    at = center + out.normalize_or(Vec3::Y) * least;
                }
            }
            at = pose.head + (at - pose.head).normalize_or(rest / length) * length;
            speed = (at - from) / h;
        }
        if !at.is_finite() || !speed.is_finite() {
            (at, speed) = (pose.rest, Vec3::ZERO);
        }
        self.state = Some((at, speed));
        let turn = Quat::from_rotation_arc(rest / length, (at - pose.head) / length);
        if spec.weight >= 1.0 { turn } else { Quat::IDENTITY.slerp(turn, spec.weight.max(0.0)) }
    }
}

/// The part of a turn that goes around `axis`.
pub fn twist(q: Quat, axis: Vec3) -> Quat {
    let along = axis * q.xyz().dot(axis);
    let t = Quat::from_xyzw(along.x, along.y, along.z, q.w);
    if t.length_squared() < 1e-12 { Quat::IDENTITY } else { t.normalize() }
}

/// The difference between two poses at a cut, which dies out: a change of clip that keeps the speed of the body.
#[derive(Clone, Debug, Default)]
pub struct Inertia {
    /// Pose on screen when the clip changed, with the speeds of its bones.
    pub from: Vec<(Vec3, Quat, Vec3, Vec3)>,
    /// Offsets of every bone: position and its speed, turn and its speed (scaled axes). Set by the first new pose.
    pub offsets: Vec<[Vec3; 4]>,
    pub elapsed: f32,
    pub duration: f32,
}

impl Inertia {
    /// Remembers the difference between the old pose and the new one.
    pub fn settle(&mut self, new: impl Iterator<Item = (Vec3, Quat)>) {
        let difference = |(&(p, q, v, w), (np, nq)): (&(Vec3, Quat, Vec3, Vec3), (Vec3, Quat))| {
            let turn = q * nq.inverse();
            let turn = if turn.w < 0.0 { -turn } else { turn };
            [p - np, v, turn.to_scaled_axis(), w]
        };
        self.offsets = self.from.iter().zip(new).map(difference).collect();
    }

    /// Adds what is left of the difference of a bone.
    pub fn apply(&self, bone: usize, (p, q): (Vec3, Quat)) -> (Vec3, Quat) {
        let Some(&[x, v, r, w]) = self.offsets.get(bone) else { return (p, q) };
        let left = |x: Vec3, v: Vec3| fade_out(x, v, self.elapsed, self.duration);
        (p + left(x, v), (Quat::from_scaled_axis(left(r, w)) * q).normalize())
    }
}

/// A smooth path from `x` with the speed `v` to rest at zero after `duration` seconds.
fn fade_out(x: Vec3, v: Vec3, t: f32, duration: f32) -> Vec3 {
    let far = x.length();
    if far < 1e-6 || t >= duration {
        return Vec3::ZERO;
    }
    let dir = x / far;
    // Only the speed towards zero is kept. One that leads away would overshoot.
    let v = v.dot(dir).min(0.0);
    let end = if v < 0.0 { duration.min(-5.0 * far / v) } else { duration };
    if t >= end {
        return Vec3::ZERO;
    }
    let a = ((-8.0 * v * end - 20.0 * far) / (end * end)).max(0.0);
    let (e2, e3) = (end * end, end * end * end);
    let c5 = -(a * e2 + 6.0 * v * end + 12.0 * far) / (2.0 * e3 * e2);
    let c4 = (3.0 * a * e2 + 16.0 * v * end + 30.0 * far) / (2.0 * e2 * e2);
    let c3 = -(3.0 * a * e2 + 12.0 * v * end + 20.0 * far) / (2.0 * e3);
    let rest = ((((c5 * t + c4) * t + c3) * t + a * 0.5) * t + v) * t + far;
    dir * rest.max(0.0)
}
