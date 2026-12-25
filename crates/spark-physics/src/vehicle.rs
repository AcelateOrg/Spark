//! Raycast-wheel vehicle forces (`spark_core::vehicle`), applied before every physics step.
//!
//! Each wheel casts one ray down the body's local -Y from its mount point. A hit gives a spring-damper force along the
//! contact normal, engine/brake force along the (steered) wheel forward, and a lateral friction force clamped by grip
//! and suspension load. Everything is applied as one impulse at the contact point, so the wheel offsets steer and roll
//! the body exactly like a real axle.
//!
//! A vehicle with a [`Drivetrain`](spark_core::vehicle::Drivetrain) runs the drivetrain model instead: an engine torque
//! curve through a gearbox and differential, a simplified Pacejka tyre per axle, wheel angular velocity integration,
//! anti-roll bars, downforce, ABS and traction control. A vehicle without one keeps the simple force model above.

use rapier3d::prelude as rp;
use rapier3d::prelude::{QueryFilter, Ray, RigidBodyHandle};
use spark_core::vehicle::{Control, Drivetrain, Medium, Tire, Tracks, Vehicle, WheelState};
use spark_core::{Quat, Vec3, Water};

use crate::{EPS, rv, sq, sv, water_at};

/// Forces below this many newtons are float noise at rest and would only wake the body.
const MIN_FORCE: f32 = 1e-3;
/// Slip ratio and angle divide by ground speed; below this (m/s) the tyre is treated as standing still.
const LOW_SPEED_SLIP: f32 = 0.5;
/// Halvings of the slip interval in [`tyre_force`]: enough for a 100 m/s slip to settle within 2 mm/s.
const SLIP_ITERATIONS: usize = 16;
/// An automatic waits this long (s) after a shift before it may shift again, so it cannot hunt at a threshold.
const SHIFT_COOLDOWN: f32 = 0.35;
/// Above this forward speed (m/s) a reverse request is ignored: the car brakes instead of selecting reverse.
const REVERSE_ENTRY_SPEED: f32 = 0.5;
/// ABS holds a braking wheel near this slip ratio, where the tyre has its peak grip.
const ABS_TARGET_SLIP: f32 = 0.22;
/// ABS only intervenes above this ground speed (m/s): a stopped car must stay stopped.
const MIN_ABS_SPEED: f32 = 1.0;
/// A fully sliding tyre keeps this share less than its peak grip: kinetic friction is lower than static.
const LOCKED_SLIDE_GRIP_LOSS: f32 = 0.2;
/// A driven wheel with more slip ratio than this is spinning.
const TC_SLIP_THRESHOLD: f32 = 0.22;
/// Traction control never cuts more than this share of the engine torque.
const TC_MIN_FACTOR: f32 = 0.2;
/// Wheel speed difference (rad/s) at which a limited slip moves half of its maximum bias.
const LSD_SPEED_REF: f32 = 2.0;
/// A limited slip keeps at least this share on the faster wheel, so neither side is driven backwards.
const LSD_MAX_BIAS: f32 = 0.49;
/// Standard gravity (m/s^2) for the nominal tyre load; the simulation itself uses the scene's gravity.
const STANDARD_GRAVITY: f32 = 9.81;
/// Engine speed is reported in rpm, wheel speed in rad/s.
const RPM_PER_RAD_PER_SECOND: f32 = 60.0 / (2.0 * std::f32::consts::PI);
/// The Pacejka peak force is clamped to this range (friction coefficient), never negative.
const MIN_MU: f32 = 0.05;
/// A tyre never has more grip than this (racing slicks are around 1.7).
const MAX_MU: f32 = 4.0;
/// Share of the engine's torque at the current speed that drags the car when the throttle is closed.
const ENGINE_BRAKE_SHARE: f32 = 0.3;
/// Engine braking fades out below this speed (m/s), like a clutch that opens at a crawl.
const ENGINE_BRAKE_MIN_SPEED: f32 = 2.0;

/// Kilograms per cubic metre.
const AIR_DENSITY: f32 = 1.225;
/// A machine that leans further than this without a wheel on the ground lies on its side: nobody holds it up.
const FALLEN: f32 = 1.2;

/// One wheel's suspension/contact data for the drivetrain model, gathered before any force is applied.
struct Contact {
    point: Vec3,
    normal: Vec3,
    forward: Vec3,
    velocity: Vec3,
    load: f32,
    compression: f32,
    hit: bool,
}

/// Snapshot before the first wheel impulse. Wheel mounts are authored relative to the
/// pivot, but Rapier's linear velocity is measured at the centre of mass, not the pivot.
struct Chassis {
    pivot: Vec3,
    rotation: Quat,
    centre: Vec3,
    linear: Vec3,
    angular: Vec3,
    mass: f32,
    inverse_mass: Vec3,
    inverse_inertia: rp::AngularInertia,
    gravity: Vec3,
}

impl Chassis {
    fn mount(&self, local: Vec3) -> Vec3 {
        self.pivot + self.rotation * local
    }

    fn velocity_at(&self, point: Vec3) -> Vec3 {
        self.linear + self.angular.cross(point - self.centre)
    }

    /// Speed (m/s) the body gains at `point` along `direction` from a unit impulse there, turning included.
    fn mobility(&self, point: Vec3, direction: Vec3) -> f32 {
        let lever = (point - self.centre).cross(direction);
        (direction * direction).dot(self.inverse_mass) + lever.dot(sv(self.inverse_inertia * rv(lever)))
    }

    /// The force that brings `speed` along `direction` to rest within this step when `wheels` wheels share the work.
    /// A friction force must not exceed it: every wheel sees the same body speed, so four wheels that each stop the
    /// whole car push it back three times as fast, and a parked car shakes.
    fn stopping_force(&self, point: Vec3, direction: Vec3, speed: f32, wheels: f32, dt: f32) -> f32 {
        (speed + self.gravity.dot(direction) * dt) / (self.mobility(point, direction) * wheels * dt).max(f32::MIN_POSITIVE)
    }
}

/// Advances one vehicle by `dt` seconds: casts every wheel ray, applies its forces and writes the wheel state back.
pub(crate) fn drive(
    world: &mut rp::PhysicsWorld,
    body: RigidBodyHandle,
    vehicle: &mut Vehicle,
    waters: &[(u64, Water)],
    time: f32,
    dt: f32,
) {
    if !(dt.is_finite() && dt > 0.0) {
        return;
    }
    let Some(rigid) = world.bodies.get(body) else { return };
    if !rigid.is_dynamic() {
        return;
    }
    let chassis = Chassis {
        pivot: sv(rigid.translation()),
        rotation: sq(*rigid.rotation()),
        centre: sv(rigid.center_of_mass()),
        linear: sv(rigid.linvel()),
        angular: sv(rigid.angvel()),
        mass: rigid.mass(),
        inverse_mass: sv(rigid.mass_properties().effective_inv_mass),
        inverse_inertia: rigid.mass_properties().effective_world_inv_inertia,
        gravity: sv(world.gravity) * rigid.gravity_scale(),
    };

    if let Some(tracks) = vehicle.tracks {
        drive_tracks(world, body, vehicle, tracks, dt, &chassis);
    } else if let Some(drivetrain) = vehicle.drivetrain.take() {
        drive_drivetrain(world, body, vehicle, &drivetrain, dt, &chassis);
        vehicle.drivetrain = Some(drivetrain);
    } else {
        drive_simple(world, body, vehicle, dt, &chassis);
    }
    balance(world, body, vehicle, dt, &chassis);
    if !vehicle.thrusters.is_empty() || !vehicle.wings.is_empty() {
        fly(world, body, vehicle, waters, time, dt, &chassis);
    }
}

/// How far the steered wheels turn. A two-wheeler at speed turns them less: it could not lean enough for more.
fn steer_angle(vehicle: &Vehicle, chassis: &Chassis) -> f32 {
    let mut most = vehicle.tuning.max_steer.max(0.0);
    if let Some(balance) = vehicle.balance {
        let speed = chassis.linear.dot(chassis.rotation * Vec3::NEG_Z);
        // Nor may the tyres have to hold more than they can.
        let pull = chassis.gravity.length() * balance.max_lean.clamp(0.0, 1.4).tan().min(vehicle.tuning.grip.max(0.0) * 0.85);
        most = most.min((pull * wheelbase(vehicle)).atan2(speed * speed));
    }
    vehicle.input.steer.clamp(-1.0, 1.0) * most
}

fn wheelbase(vehicle: &Vehicle) -> f32 {
    let ends = vehicle.wheels.iter().fold((f32::MAX, f32::MIN), |e, w| (e.0.min(w.position.z), e.1.max(w.position.z)));
    (ends.1 - ends.0).max(0.1)
}

/// Leans a two-wheeler to where the turn it makes balances it; a machine without wheels tilts as `pitch` and `roll` ask.
/// It decides the turn after the wheels have pushed, so what they do to the lean is already answered.
fn balance(world: &mut rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &Vehicle, dt: f32, chassis: &Chassis) {
    let Some(balance) = vehicle.balance else { return };
    let Some(up) = (-chassis.gravity).try_normalize() else { return };
    let forward = chassis.rotation * Vec3::NEG_Z;
    let Some(side) = forward.cross(up).try_normalize() else { return };
    let own = chassis.rotation * Vec3::Y;
    // The end of the step is what the spring and the damper look at, so any strength is stable.
    let (k, d) = (balance.strength.max(0.0), balance.damping.max(0.0));
    let next = |error: Vec3, rate: Vec3| (rate + error * (k * dt)) / (1.0 + d * dt + k * dt * dt);
    let most = balance.max_lean.clamp(0.0, 1.4);
    let Some(rigid) = world.bodies.get_mut(body) else { return };
    let turning = sv(rigid.angvel());
    let turned = if vehicle.wheels.is_empty() {
        let (pitch, roll) = (vehicle.input.of(Control::Pitch), vehicle.input.of(Control::Roll));
        let level = up.cross(side);
        let wanted = (up + side * (roll * most).tan() - level * (pitch * most).tan()).normalize_or(up);
        let (axis, angle) = Quat::from_rotation_arc(own, wanted).to_axis_angle();
        let around = own * turning.dot(own);
        around + next(axis * angle, chassis.angular - own * chassis.angular.dot(own))
    } else {
        let lean = own.dot(side).atan2(own.dot(up));
        if lean.abs() > FALLEN && !vehicle.state.iter().any(|s| s.contact) {
            return;
        }
        let speed = chassis.linear.dot(forward);
        let pull = speed * speed * steer_angle(vehicle, chassis).tan() / wheelbase(vehicle);
        let wanted = (pull / chassis.gravity.length()).atan().clamp(-most, most);
        turning + next(forward * (wanted - lean), forward * chassis.angular.dot(forward)) - forward * turning.dot(forward)
    };
    rigid.set_angvel(rv(turned), true);
}

/// Two tracks: every wheel of a side wants the speed of its track, and the engine or the brakes give what they can.
fn drive_tracks(world: &mut rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &mut Vehicle, tracks: Tracks, dt: f32, chassis: &Chassis) {
    let input = vehicle.input;
    let brake = if input.handbrake { 1.0 } else { input.brake.clamp(0.0, 1.0) };
    let go = 1.0 - brake;
    let (throttle, steer) = (input.throttle.clamp(-1.0, 1.0) * go, input.steer.clamp(-1.0, 1.0) * go);
    let count = vehicle.wheels.len();
    vehicle.state.resize(count, WheelState::default());
    vehicle.wheel_velocity.resize(count, 0.0);
    (vehicle.rpm, vehicle.gear) = (0.0, 0);
    let contacts = suspension(world, body, vehicle, 0.0, chassis);
    let grounded = contacts.iter().filter(|c| c.load > MIN_FORCE).count().max(1) as f32;
    let power = (vehicle.tuning.engine_force + vehicle.tuning.brake_force * brake) / grounded;
    for (index, (wheel, contact)) in vehicle.wheels.iter().zip(&contacts).enumerate() {
        let wanted = throttle * tracks.speed - wheel.position.x * steer * tracks.turn;
        let mut rolls = wanted;
        if contact.hit {
            let mut force = contact.normal * if contact.load > MIN_FORCE { contact.load } else { 0.0 };
            let along = contact.velocity.dot(contact.forward);
            // Grip holds the hull as a whole: a turn on the spot scrapes the ends of the tracks sideways.
            let grip = vehicle.tuning.grip.max(0.0) * contact.load;
            let push = -chassis.stopping_force(contact.point, contact.forward, along - wanted, grounded, dt);
            let given = limit(push, power.min(grip));
            force += contact.forward * given;
            if given == push {
                rolls = along;
            }
            let lateral = contact.forward.cross(contact.normal).normalize_or_zero();
            if lateral != Vec3::ZERO {
                let stop = chassis.stopping_force(contact.point, lateral, chassis.linear.dot(lateral), grounded, dt);
                force -= lateral * limit(stop, grip);
            }
            if let Some(rigid) = world.bodies.get_mut(body) {
                rigid.apply_impulse_at_point(rv(force * dt), rv(contact.point), true);
            }
        }
        let state = &mut vehicle.state[index];
        state.angular_velocity = rolls / wheel.radius.max(EPS);
        state.spin += state.angular_velocity * dt;
        vehicle.wheel_velocity[index] = state.angular_velocity;
    }
}

/// Which way a push along `along` at `point` answers a control: 1, -1, or 0 when it cannot turn the body that way.
fn answer(chassis: &Chassis, control: Control, point: Vec3, along: Vec3) -> f32 {
    let axis = match control {
        Control::None => return 1.0,
        Control::Pitch => Vec3::X,
        Control::Roll => Vec3::NEG_Z,
        Control::Yaw => Vec3::NEG_Y,
    };
    let turn = (point - chassis.centre).cross(along).dot(chassis.rotation * axis);
    if turn.abs() < 1e-3 { 0.0 } else { turn.signum() }
}

/// Thrusters and wings, in the air and in the water.
fn fly(
    world: &mut rp::PhysicsWorld,
    body: RigidBodyHandle,
    vehicle: &mut Vehicle,
    waters: &[(u64, Water)],
    time: f32,
    dt: f32,
    chassis: &Chassis,
) {
    let input = vehicle.input;
    let rotation = chassis.rotation;
    let water = |point: Vec3| water_at(waters, point, 0.0, time).map(|(i, _)| &waters[i].1);
    let mut push = |force: Vec3, point: Vec3| {
        if force.is_finite()
            && force.length_squared() > MIN_FORCE * MIN_FORCE
            && let Some(rigid) = world.bodies.get_mut(body)
        {
            rigid.apply_impulse_at_point(rv(force * dt), rv(point), true);
        }
    };
    for t in &vehicle.thrusters {
        let point = chassis.mount(t.position);
        let works = match t.medium {
            Medium::Any => true,
            Medium::Water => water(point).is_some(),
            Medium::Air => water(point).is_none(),
        };
        let Some(own) = t.direction.try_normalize() else { continue };
        if !works {
            continue;
        }
        // The swing turns the push to the side that turns the body as asked: about the up axis with `steer`, and a
        // rotor that lifts tilts forward and to the sides.
        let mut local = own;
        if t.swing > 0.0 && t.control == Control::None {
            for (control, axis) in [(Control::Yaw, Vec3::Y), (Control::Pitch, Vec3::X), (Control::Roll, Vec3::Z)] {
                let across = axis.cross(own);
                if across.length_squared() < 0.25 {
                    continue;
                }
                let side = answer(chassis, control, point, rotation * across);
                local = Quat::from_axis_angle(axis, side * input.of(control) * t.swing) * local;
            }
        }
        let along = rotation * local;
        let ask = input.of(t.control) * answer(chassis, t.control, point, along);
        let speed = chassis.velocity_at(point).dot(along) * ask.signum();
        let fade = if t.top_speed > 0.0 { (1.0 - speed / t.top_speed).clamp(0.0, 1.0) } else { 1.0 };
        push(along * (ask * t.force * fade), point);
    }
    vehicle.stalled = false;
    let mut lifts: Vec<Lift> = Vec::with_capacity(vehicle.wings.len());
    for w in &vehicle.wings {
        let point = chassis.mount(w.position);
        let (density, flow) = water(point).map_or((AIR_DENSITY, Vec3::ZERO), |w| (w.density, w.flow));
        let Some(up) = w.up.try_normalize() else { continue };
        let up = rotation * up;
        // Only the flow across the span lifts.
        let Some(forward) = (rotation * Vec3::NEG_Z).reject_from(up).try_normalize() else { continue };
        let span = forward.cross(up);
        let through = (chassis.velocity_at(point) - flow).reject_from(span);
        let speed = through.length();
        if speed < 0.05 {
            continue;
        }
        let turned = if w.control == Control::None { 0.0 } else { input.of(w.control) * answer(chassis, w.control, point, up) * w.swing };
        let angle = (-through.dot(up)).atan2(through.dot(forward)) + w.angle + turned;
        let (lift, drag, slope, stalled) = foil(angle, w.aspect.max(0.1), w.stall.clamp(0.01, 1.5));
        vehicle.stalled |= stalled && speed > 2.0;
        let pressure = 0.5 * density * speed * speed * w.area.max(0.0);
        let dir = through / speed;
        let across = span.cross(dir);
        // Drag stops the body at most.
        let drag = pressure * drag;
        push(-dir * (drag / (1.0 + drag / speed * chassis.mobility(point, dir) * dt)), point);
        let give = 0.5 * density * speed * w.area.max(0.0) * slope * dt;
        lifts.push(Lift { point, across, force: pressure * lift, give });
    }
    for (lift, force) in lifts.iter().zip(settle(&lifts, chassis)) {
        push(lift.across * force, lift.point);
    }
}

/// The lift of one wing at the start of a step, and how much of it a speed of 1 m/s along it takes away times the step.
struct Lift {
    point: Vec3,
    across: Vec3,
    force: f32,
    give: f32,
}

/// The lifts of all wings for the speeds the body ends the step with. A fin in water is so stiff that the forces of the
/// start would throw it past the flow and back every step.
fn settle(lifts: &[Lift], chassis: &Chassis) -> Vec<f32> {
    let n = lifts.len();
    let arms: Vec<Vec3> = lifts.iter().map(|l| (l.point - chassis.centre).cross(l.across)).collect();
    let turns: Vec<Vec3> = arms.iter().map(|&arm| sv(chassis.inverse_inertia * rv(arm))).collect();
    // f + give * (what all the lifts do to the speed of this wing) = force
    let mut rows: Vec<Vec<f32>> = Vec::with_capacity(n);
    for (i, lift) in lifts.iter().enumerate() {
        let own = lift.across * chassis.inverse_mass;
        let mut row: Vec<f32> = (0..n).map(|j| lift.give * (own.dot(lifts[j].across) + arms[i].dot(turns[j]))).collect();
        row[i] += 1.0;
        row.push(lift.force);
        rows.push(row);
    }
    for i in 0..n {
        let best = (i..n).max_by(|&a, &b| rows[a][i].abs().total_cmp(&rows[b][i].abs())).unwrap_or(i);
        rows.swap(i, best);
        let pivot = rows[i].clone();
        if pivot[i].abs() < 1e-9 {
            return vec![0.0; n];
        }
        for row in rows.iter_mut().skip(i + 1) {
            let share = row[i] / pivot[i];
            for (value, p) in row.iter_mut().zip(&pivot).skip(i) {
                *value -= share * p;
            }
        }
    }
    let mut out = vec![0.0; n];
    for i in (0..n).rev() {
        let rest: f32 = (i + 1..n).map(|j| rows[i][j] * out[j]).sum();
        out[i] = (rows[i][n] - rest) / rows[i][i];
    }
    out
}

/// Lift and drag coefficients of a wing at an angle to the flow, the slope of the lift, and whether it has stalled.
fn foil(angle: f32, aspect: f32, stall: f32) -> (f32, f32, f32, bool) {
    let slope = std::f32::consts::TAU * aspect / (aspect + 2.0);
    // Backwards a wing works too, badly.
    let angle = (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    let attached = |a: f32| {
        let lift = slope * a;
        (lift, 0.012 + lift * lift / (std::f32::consts::PI * aspect * 0.85))
    };
    let plate = |a: f32| ((2.0 * a).sin(), 0.012 + 1.8 * a.sin() * a.sin());
    let over = ((angle.abs() - stall) / (stall * 0.35 + 0.03)).clamp(0.0, 1.0);
    let (a, b) = (attached(angle.clamp(-stall * 1.5, stall * 1.5)), plate(angle));
    (a.0 + (b.0 - a.0) * over, a.1 + (b.1 - a.1) * over, slope, over > 0.0)
}

/// The original force model: engine force along the wheel, braking and one-step lateral friction. No drivetrain table
/// means exactly this, so old cars keep their handling.
fn drive_simple(world: &mut rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &mut Vehicle, dt: f32, chassis: &Chassis) {
    let throttle = vehicle.input.throttle.clamp(-1.0, 1.0);
    let handbrake = vehicle.input.handbrake;
    let brake_input = if handbrake { 1.0 } else { vehicle.input.brake.clamp(0.0, 1.0) };
    let steer_angle = steer_angle(vehicle, chassis);
    let drive_count = vehicle.wheels.iter().filter(|w| w.drive).count().max(1) as f32;
    let brake_count =
        if handbrake { vehicle.wheels.len().max(1) as f32 } else { vehicle.wheels.iter().filter(|w| w.brake).count().max(1) as f32 };

    vehicle.state.resize(vehicle.wheels.len(), WheelState::default());
    vehicle.wheel_velocity.resize(vehicle.wheels.len(), 0.0);
    vehicle.rpm = 0.0;
    vehicle.gear = 0;
    let contacts = suspension(world, body, vehicle, steer_angle, chassis);
    let grounded = contacts.iter().filter(|c| c.load > MIN_FORCE).count().max(1) as f32;
    let braking = contacts.iter().zip(&vehicle.wheels).filter(|(c, w)| c.hit && (w.brake || handbrake)).count().max(1) as f32;
    for (index, (wheel, contact)) in vehicle.wheels.iter().zip(&contacts).enumerate() {
        let state = &mut vehicle.state[index];
        state.angular_velocity = 0.0;
        if !contact.hit {
            continue;
        }
        let forward_speed = contact.velocity.dot(contact.forward);

        let mut force = Vec3::ZERO;
        if contact.load > MIN_FORCE {
            force += contact.normal * contact.load;
        }
        if wheel.drive && !handbrake {
            force += contact.forward * (throttle * vehicle.tuning.engine_force / drive_count);
        }
        if (wheel.brake || handbrake) && brake_input > 0.0 {
            let most = brake_input * vehicle.tuning.brake_force / brake_count;
            let stop = chassis.stopping_force(contact.point, contact.forward, forward_speed, braking, dt);
            force -= contact.forward * limit(stop, most);
        }
        // Sideways slip is cancelled in one step, but never by more than the tyre's grip times the suspension load.
        let lateral = contact.forward.cross(contact.normal).normalize_or_zero();
        if lateral != Vec3::ZERO {
            let slip = contact.velocity.dot(lateral);
            let stop = chassis.stopping_force(contact.point, lateral, slip, grounded, dt);
            force -= lateral * limit(stop, vehicle.tuning.grip.max(0.0) * contact.load);
        }

        let radius = wheel.radius.max(EPS);
        state.spin += forward_speed / radius * dt;
        state.angular_velocity = forward_speed / radius;
        vehicle.wheel_velocity[index] = state.angular_velocity;

        if force.length_squared() > 0.0
            && let Some(rigid) = world.bodies.get_mut(body)
        {
            rigid.apply_impulse_at_point(rv(force * dt), rv(contact.point), true);
        }
    }
}

/// `value`, at most `most` either way.
fn limit(value: f32, most: f32) -> f32 {
    value.clamp(-most.max(0.0), most.max(0.0))
}

/// Casts every wheel ray before any force is applied, so all wheels see the same body, and resets their state.
fn suspension(world: &rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &mut Vehicle, steer_angle: f32, chassis: &Chassis) -> Vec<Contact> {
    let rotation = chassis.rotation;
    let down = rotation * Vec3::NEG_Y;
    let base_forward = rotation * Vec3::NEG_Z;
    let mut contacts = Vec::with_capacity(vehicle.wheels.len());
    for (index, wheel) in vehicle.wheels.iter().enumerate() {
        let mount = chassis.mount(wheel.position);
        let rest = wheel.suspension_rest.max(0.0);
        let radius = wheel.radius.max(0.0);
        let reach = rest + radius;
        let mut contact = Contact {
            point: mount,
            normal: rotation * Vec3::Y,
            forward: if wheel.steer { rotation * Quat::from_rotation_y(-steer_angle) * Vec3::NEG_Z } else { base_forward },
            velocity: Vec3::ZERO,
            load: 0.0,
            compression: 0.0,
            hit: false,
        };
        // The ray starts at the mount and goes down the body's -Y; the car's own collider is skipped.
        let filter = QueryFilter::default().exclude_sensors().exclude_rigid_body(body);
        let ray = Ray::new(rv(mount), rv(down));
        if reach > EPS
            && let Some((_, hit)) = world.cast_ray_and_get_normal(&ray, reach, true, filter)
        {
            contact.normal = sv(hit.normal).normalize_or(rotation * Vec3::Y);
            contact.point = mount + down * hit.time_of_impact;
            contact.velocity = chassis.velocity_at(contact.point);
            contact.hit = true;
            let length = (hit.time_of_impact - radius).max(0.0);
            contact.compression = if rest > EPS { ((rest - length) / rest).clamp(0.0, 1.0) } else { 0.0 };
            // Spring pushes out of the ground; the damper removes the vertical speed that would make it bounce.
            let spring = wheel.stiffness.max(0.0) * (rest - length);
            let damper = wheel.damping.max(0.0) * contact.velocity.dot(contact.normal);
            contact.load = (spring - damper).max(0.0);
        }
        let state = &mut vehicle.state[index];
        state.contact = contact.hit;
        state.compression = contact.compression;
        state.point = contact.point;
        state.slip_ratio = 0.0;
        state.slip_angle = 0.0;
        contacts.push(contact);
    }
    contacts
}

/// The drivetrain model: engine torque curve, gearbox, differential, Pacejka tyres and wheel inertia.
fn drive_drivetrain(
    world: &mut rp::PhysicsWorld,
    body: RigidBodyHandle,
    vehicle: &mut Vehicle,
    drivetrain: &Drivetrain,
    dt: f32,
    chassis: &Chassis,
) {
    let rotation = chassis.rotation;
    let handbrake = vehicle.input.handbrake;
    // A handbrake is a full brake and ignores the throttle, so holding it can never drive through the rear lock.
    let throttle = if handbrake { 0.0 } else { vehicle.input.throttle.clamp(-1.0, 1.0) };
    let brake_input = if handbrake { 1.0 } else { vehicle.input.brake.clamp(0.0, 1.0) };
    let steer_angle = steer_angle(vehicle, chassis);
    let base_forward = rotation * Vec3::NEG_Z;
    let forward_speed = chassis.linear.dot(base_forward);
    let wheel_count = vehicle.wheels.len();
    if wheel_count == 0 {
        return;
    }
    vehicle.state.resize(wheel_count, WheelState::default());
    vehicle.wheel_velocity.resize(wheel_count, 0.0);
    vehicle.shift_timer = (vehicle.shift_timer - dt).max(0.0);

    // 1. Cast every ray first, so anti-roll and tyre forces see the same state.
    let contacts = suspension(world, body, vehicle, steer_angle, chassis);
    let grounded = contacts.iter().filter(|c| c.load > MIN_FORCE).count().max(1) as f32;

    // 2. Anti-roll bars: the more compressed side of an axle pushes up, the other side down.
    let mut anti_roll = vec![0.0f32; wheel_count];
    for front in [true, false] {
        let stiffness = if front { drivetrain.anti_roll_front } else { drivetrain.anti_roll_rear };
        if stiffness <= 0.0 {
            continue;
        }
        let left = axle_side(vehicle, &contacts, front, true);
        let right = axle_side(vehicle, &contacts, front, false);
        let (Some(left), Some(right)) = (left, right) else { continue };
        let force = stiffness * (contacts[left].compression - contacts[right].compression);
        anti_roll[left] += force;
        anti_roll[right] -= force;
    }

    // 3. Engine speed from the driven wheels through the engaged gear, then the automatic shift.
    vehicle.rpm = engine_rpm(vehicle, drivetrain);
    auto_shift(vehicle, drivetrain, throttle, forward_speed);
    vehicle.rpm = engine_rpm(vehicle, drivetrain);

    // 4. Engine torque, traction control and the differential split.
    let reverse = vehicle.gear < 0;
    let request = if reverse { (-throttle).clamp(0.0, 1.0) } else { throttle.max(0.0) };
    let fallback = (vehicle.tuning.engine_force * vehicle.wheels[0].radius / drivetrain.final_drive.max(EPS)).max(0.0);
    // A closed throttle still drags: the engine has to be turned through the gearbox, so a car in gear slows down
    // instead of coasting forever. Below walking pace the torque would roll the car backwards, so it fades out there.
    let motoring = if request == 0.0 && forward_speed.abs() > ENGINE_BRAKE_MIN_SPEED {
        drivetrain.torque_at(vehicle.rpm, fallback) * ENGINE_BRAKE_SHARE * drivetrain.clutch.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut engine_torque = if request > 0.0 && vehicle.rpm < drivetrain.redline_rpm {
        drivetrain.torque_at(vehicle.rpm, fallback) * request * drivetrain.clutch.clamp(0.0, 1.0)
    } else {
        -motoring
    };
    if request > 0.0 && drivetrain.traction_control {
        engine_torque *= traction_factor(vehicle, &contacts);
    }
    let gear_ratio = drivetrain.ratio(vehicle.gear).abs();
    let total_torque = engine_torque * gear_ratio * drivetrain.final_drive * if reverse { -1.0 } else { 1.0 };
    let drive_torque = split_torque(vehicle, drivetrain, total_torque);

    // 5. Per wheel: the drive, brake and tyre torques are solved together for the speed the wheel ends the step with.
    let nominal_load = chassis.mass * STANDARD_GRAVITY / wheel_count as f32;
    let inertia = drivetrain.wheel_inertia.max(EPS);
    let braked = if handbrake { wheel_count.max(1) as f32 } else { vehicle.wheels.iter().filter(|w| w.brake).count().max(1) as f32 };
    let brake_force = vehicle.tuning.brake_force / braked;
    for index in 0..wheel_count {
        let wheel = vehicle.wheels[index];
        let rear = wheel.position.z > 0.0;
        let radius = wheel.radius.max(EPS);
        let contact = &contacts[index];
        let tire = if rear { &drivetrain.rear_tire } else { &drivetrain.front_tire };
        let right = contact.forward.cross(contact.normal).normalize_or_zero();
        let v_long = contact.velocity.dot(contact.forward);
        let v_lat = contact.velocity.dot(right);
        let denominator = v_long.abs().max(LOW_SPEED_SLIP);
        let slip_angle = if contact.hit { v_lat.atan2(denominator) } else { 0.0 };

        // Only wheels configured for the service brake receive its torque. The handbrake
        // still acts on every wheel and locks the rear axle whatever torque that takes.
        let brake_torque = match (handbrake && rear, wheel.brake || handbrake) {
            (true, _) => f32::INFINITY,
            (_, true) => brake_input * brake_force * radius,
            _ => 0.0,
        };
        // Wheel speed after this step without the tyre: the brake can stop the wheel but never turn it back.
        let after_brake = |omega: f32| {
            let stop = brake_torque / inertia * dt;
            if stop >= omega.abs() { 0.0 } else { omega - omega.signum() * stop }
        };
        let driven = vehicle.wheel_velocity[index] + drive_torque[index] / inertia * dt;
        let mut omega = after_brake(driven);

        let mut force = Vec3::ZERO;
        let load = if contact.load > MIN_FORCE { (contact.load + anti_roll[index]).max(0.0) } else { 0.0 };
        if contact.hit && load > 0.0 {
            let mu = tire_mu(tire, load, nominal_load);
            let peak = mu * load;
            let curve = |slip: f32| {
                // A locked or spinning wheel slides on kinetic friction, which is lower than the static peak.
                let sliding = ((slip.abs() - ABS_TARGET_SLIP) / (1.0 - ABS_TARGET_SLIP)).clamp(0.0, 1.0);
                magic(slip, tire.longitudinal_b, tire.c, mu * (1.0 - LOCKED_SLIDE_GRIP_LOSS * sliding), tire.e) * load
            };
            // What one newton of tyre force changes in a step: the ground speed of this wheel's share of the car, and
            // the rim speed of the wheel itself.
            let body_give = chassis.mobility(contact.point, contact.forward) * grounded * dt;
            let wheel_give = radius * radius / inertia * dt;
            let ground = v_long + chassis.gravity.dot(contact.forward) * dt;
            let held = tyre_force(-ground, body_give, denominator, curve);
            let mut fx = held;
            // The brake holds the wheel when it is stronger than the drive and the tyre that try to turn it.
            if brake_torque > 0.0 && (driven * inertia / dt - held * radius).abs() <= brake_torque {
                omega = 0.0;
            } else {
                // A wheel the brake just stopped still turns with the ground: the brake works against that spin.
                let spin = if omega != 0.0 { omega } else { ground };
                let free = driven - if brake_torque > 0.0 { spin.signum() * brake_torque / inertia * dt } else { 0.0 };
                fx = tyre_force(free * radius - ground, wheel_give + body_give, denominator, curve);
                omega = free - fx * radius / inertia * dt;
            }
            // ABS lets a locking wheel back up to the slip ratio where the tyre grips best.
            if drivetrain.abs && brake_torque > 0.0 && v_long.abs() > MIN_ABS_SPEED {
                let target = v_long * (1.0 - ABS_TARGET_SLIP) / radius;
                if if v_long > 0.0 { omega < target } else { omega > target } {
                    omega = target;
                    fx = curve(-v_long.signum() * ABS_TARGET_SLIP);
                }
            }
            let most = chassis.stopping_force(contact.point, right, v_lat, grounded, dt).abs();
            let mut fy = limit(magic(slip_angle, tire.b, tire.c, mu, tire.e) * load, most);
            // The friction circle: longitudinal and lateral forces share one peak.
            let magnitude = (fx * fx + fy * fy).sqrt();
            if magnitude > peak && magnitude > EPS {
                let scale = peak / magnitude;
                fx *= scale;
                fy *= scale;
            }
            force = contact.forward * fx - right * fy + contact.normal * load;
        }
        vehicle.wheel_velocity[index] = omega;
        let slip_ratio = if contact.hit { (omega * radius - v_long) / denominator } else { 0.0 };

        let state = &mut vehicle.state[index];
        state.slip_ratio = slip_ratio;
        state.slip_angle = slip_angle;
        state.angular_velocity = omega;
        state.spin += omega * dt;

        if force.length_squared() > 0.0
            && let Some(rigid) = world.bodies.get_mut(body)
        {
            rigid.apply_impulse_at_point(rv(force * dt), rv(contact.point), true);
        }
    }

    // 6. Aero downforce at the centre of mass, proportional to the square of the forward speed.
    if drivetrain.downforce > 0.0 {
        let speed = forward_speed.abs();
        // Negate the local axis, not the quaternion: q and -q describe the same rotation.
        let force = rotation * Vec3::NEG_Y * (drivetrain.downforce * speed * speed);
        if force.length_squared() > 0.0
            && let Some(rigid) = world.bodies.get_mut(body)
        {
            rigid.apply_impulse(rv(force * dt), true);
        }
    }

    // 7. Telemetry: the engine speed after any shift and the new wheel speeds.
    vehicle.rpm = engine_rpm(vehicle, drivetrain);
}

/// Engine speed (rpm) from the driven wheels and the engaged gear.
fn engine_rpm(vehicle: &Vehicle, drivetrain: &Drivetrain) -> f32 {
    let idle = drivetrain.idle_rpm.max(0.0);
    if vehicle.gear == 0 {
        return idle;
    }
    let mut sum = 0.0;
    let mut count = 0usize;
    for (index, wheel) in vehicle.wheels.iter().enumerate() {
        if wheel.drive {
            sum += vehicle.wheel_velocity.get(index).copied().unwrap_or(0.0).abs();
            count += 1;
        }
    }
    if count == 0 {
        return idle;
    }
    let wheel_rpm = sum / count as f32 * RPM_PER_RAD_PER_SECOND;
    let rpm = wheel_rpm * drivetrain.ratio(vehicle.gear).abs() * drivetrain.final_drive.max(0.0);
    // The rev limiter caps what the engine reports, however fast a spinning wheel drives the gearbox.
    rpm.clamp(idle, drivetrain.redline_rpm.max(idle))
}

/// Automatic shifting: reverse when the driver asks for it at a crawl, up/down around the rpm thresholds otherwise.
fn auto_shift(vehicle: &mut Vehicle, drivetrain: &Drivetrain, throttle: f32, forward_speed: f32) {
    let top = drivetrain.top_gear();
    if top == 0 {
        vehicle.gear = 0;
        return;
    }
    if drivetrain.manual {
        vehicle.gear = vehicle.gear.clamp(-1, top);
        return;
    }
    if vehicle.gear < -1 || vehicle.gear > top || vehicle.gear == 0 {
        vehicle.gear = 1;
    }
    if vehicle.shift_timer > 0.0 {
        return;
    }
    if vehicle.gear == -1 {
        if throttle > 0.05 && forward_speed > -REVERSE_ENTRY_SPEED {
            vehicle.gear = 1;
            vehicle.shift_timer = SHIFT_COOLDOWN;
        }
        return;
    }
    if throttle < -0.05 && forward_speed < REVERSE_ENTRY_SPEED {
        vehicle.gear = -1;
        vehicle.shift_timer = SHIFT_COOLDOWN;
        return;
    }
    if vehicle.rpm > drivetrain.up_rpm && vehicle.gear < top {
        vehicle.gear += 1;
        vehicle.shift_timer = SHIFT_COOLDOWN;
    } else if vehicle.rpm < drivetrain.down_rpm && vehicle.gear > 1 {
        vehicle.gear -= 1;
        vehicle.shift_timer = SHIFT_COOLDOWN;
    }
}

/// Splits `total` torque between the driven wheels: open differential halves it, a limited slip sends more to the slower
/// wheel. A four-wheel-drive car splits between its two axles first.
fn split_torque(vehicle: &Vehicle, drivetrain: &Drivetrain, total: f32) -> Vec<f32> {
    let count = vehicle.wheels.len();
    let mut torque = vec![0.0f32; count];
    let axles = [true, false];
    let driven_axles =
        axles.iter().filter(|&&front| vehicle.wheels.iter().any(|w| w.drive && (w.position.z <= 0.0) == front)).count().max(1) as f32;
    for front in axles {
        let group: Vec<usize> =
            vehicle.wheels.iter().enumerate().filter(|(_, w)| w.drive && (w.position.z <= 0.0) == front).map(|(index, _)| index).collect();
        if group.is_empty() {
            continue;
        }
        let axle = total / driven_axles;
        if group.len() == 2 && drivetrain.differential == spark_core::vehicle::Differential::LimitedSlip {
            let a = vehicle.wheel_velocity[group[0]].abs();
            let b = vehicle.wheel_velocity[group[1]].abs();
            let bias =
                ((a - b).abs() / ((a - b).abs() + LSD_SPEED_REF)).clamp(0.0, 1.0) * drivetrain.limited_slip_bias.clamp(0.0, LSD_MAX_BIAS);
            let (slow, fast) = if a <= b { (group[0], group[1]) } else { (group[1], group[0]) };
            torque[slow] = axle * (0.5 + bias);
            torque[fast] = axle * (0.5 - bias);
        } else {
            for &index in &group {
                torque[index] = axle / group.len() as f32;
            }
        }
    }
    torque
}

/// The left or right wheel of the front or rear axle.
fn axle_side(vehicle: &Vehicle, contacts: &[Contact], front: bool, left: bool) -> Option<usize> {
    vehicle
        .wheels
        .iter()
        .enumerate()
        .find(|(index, w)| (w.position.z <= 0.0) == front && (w.position.x < 0.0) == left && contacts[*index].hit)
        .map(|(index, _)| index)
}

/// Traction control: the share of engine torque left when a driven wheel spins.
fn traction_factor(vehicle: &Vehicle, contacts: &[Contact]) -> f32 {
    let mut max_slip: f32 = 0.0;
    for (index, wheel) in vehicle.wheels.iter().enumerate() {
        if !wheel.drive || !contacts[index].hit {
            continue;
        }
        let v_long = contacts[index].velocity.dot(contacts[index].forward);
        let denominator = v_long.abs().max(LOW_SPEED_SLIP);
        let slip = (vehicle.wheel_velocity[index] * wheel.radius - v_long) / denominator;
        max_slip = max_slip.max(if vehicle.gear < 0 { -slip } else { slip });
    }
    if max_slip > TC_SLIP_THRESHOLD { (TC_SLIP_THRESHOLD / max_slip).clamp(TC_MIN_FACTOR, 1.0) } else { 1.0 }
}

/// The longitudinal tyre force of a step that would end with `slip` m/s of slip speed if the tyre did nothing, when one
/// newton takes `give` m/s of it away. The force is read from the curve at the slip that is left, not at the slip the
/// step started with: a tyre is so stiff that the latter pushes the wheel past the ground speed and back every step.
fn tyre_force(slip: f32, give: f32, denominator: f32, curve: impl Fn(f32) -> f32) -> f32 {
    let (size, sign) = (slip.abs(), slip.signum());
    let force = |left: f32| curve(left / denominator);
    let settled = |left: f32| left + give * force(left) >= size;
    // Up to the peak the curve only rises, so a tyre that can hold the wheel there does; past it the wheel slides.
    let peak = size.min(ABS_TARGET_SLIP * denominator);
    let (mut low, mut high) = if settled(peak) { (0.0, peak) } else { (peak, size) };
    for _ in 0..SLIP_ITERATIONS {
        let middle = (low + high) * 0.5;
        if settled(middle) { high = middle } else { low = middle }
    }
    sign * force(high)
}

/// Peak friction coefficient after load sensitivity: a tyre gives less grip per newton when heavily loaded.
fn tire_mu(tire: &Tire, load: f32, nominal: f32) -> f32 {
    let ratio = if nominal > EPS { load / nominal } else { 1.0 };
    (tire.d * (1.0 - tire.load_sensitivity * (ratio - 1.0))).clamp(MIN_MU, MAX_MU)
}

/// A simplified Pacejka magic formula: `D sin(C atan(B x - E (B x - atan(B x))))`.
fn magic(x: f32, b: f32, c: f32, d: f32, e: f32) -> f32 {
    let bx = b * x;
    d * (c * (bx - e * (bx - bx.atan())).atan()).sin()
}
