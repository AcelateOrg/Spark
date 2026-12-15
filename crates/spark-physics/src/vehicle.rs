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
use spark_core::vehicle::{Drivetrain, Tire, Vehicle, WheelState};
use spark_core::{Quat, Vec3};

use crate::{EPS, rv, sq, sv};

/// Forces below this many newtons are float noise at rest and would only wake the body.
const MIN_FORCE: f32 = 1e-3;
/// A wheel slower than this (m/s) gets no brake impulse: it would chatter around zero.
const MIN_BRAKE_SPEED: f32 = 0.05;
/// Slip ratio and angle divide by ground speed; below this (m/s) the tyre is treated as standing still.
const LOW_SPEED_SLIP: f32 = 0.5;
/// Below this angular speed (rad/s) a brake has no direction to oppose; the wheel is already stopped.
const MIN_SPIN: f32 = 0.1;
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
}

impl Chassis {
    fn mount(&self, local: Vec3) -> Vec3 {
        self.pivot + self.rotation * local
    }

    fn velocity_at(&self, point: Vec3) -> Vec3 {
        self.linear + self.angular.cross(point - self.centre)
    }
}

/// Advances one vehicle by `dt` seconds: casts every wheel ray, applies its forces and writes the wheel state back.
pub(crate) fn drive(world: &mut rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &mut Vehicle, dt: f32) {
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
    };

    if let Some(drivetrain) = vehicle.drivetrain.take() {
        drive_drivetrain(world, body, vehicle, &drivetrain, dt, &chassis);
        vehicle.drivetrain = Some(drivetrain);
    } else {
        drive_simple(world, body, vehicle, dt, &chassis);
    }
}

/// The original force model: engine force along the wheel, braking and one-step lateral friction. No drivetrain table
/// means exactly this, so old cars keep their handling.
fn drive_simple(world: &mut rp::PhysicsWorld, body: RigidBodyHandle, vehicle: &mut Vehicle, dt: f32, chassis: &Chassis) {
    let rotation = chassis.rotation;
    let throttle = vehicle.input.throttle.clamp(-1.0, 1.0);
    let steer_input = vehicle.input.steer.clamp(-1.0, 1.0);
    let handbrake = vehicle.input.handbrake;
    let brake_input = if handbrake { 1.0 } else { vehicle.input.brake.clamp(0.0, 1.0) };
    let steer_angle = steer_input * vehicle.tuning.max_steer.max(0.0);
    let drive_count = vehicle.wheels.iter().filter(|w| w.drive).count().max(1) as f32;
    let brake_count =
        if handbrake { vehicle.wheels.len().max(1) as f32 } else { vehicle.wheels.iter().filter(|w| w.brake).count().max(1) as f32 };
    let base_forward = rotation * Vec3::NEG_Z;

    vehicle.state.resize(vehicle.wheels.len(), WheelState::default());
    vehicle.wheel_velocity.resize(vehicle.wheels.len(), 0.0);
    vehicle.rpm = 0.0;
    vehicle.gear = 0;
    for (index, wheel) in vehicle.wheels.iter().enumerate() {
        let mount = chassis.mount(wheel.position);
        let rest = wheel.suspension_rest.max(0.0);
        let radius = wheel.radius.max(0.0);
        let reach = rest + radius;
        let state = &mut vehicle.state[index];
        state.point = mount;
        state.contact = false;
        state.compression = 0.0;
        state.slip_ratio = 0.0;
        state.slip_angle = 0.0;
        state.angular_velocity = 0.0;
        if reach <= EPS {
            continue;
        }

        // The ray starts at the mount and goes down the body's -Y; the car's own collider is skipped.
        let filter = QueryFilter::default().exclude_sensors().exclude_rigid_body(body);
        let ray = Ray::new(rv(mount), rv(rotation * Vec3::NEG_Y));
        let Some((_, hit)) = world.cast_ray_and_get_normal(&ray, reach, true, filter) else { continue };

        let normal = sv(hit.normal).normalize_or(rotation * Vec3::Y);
        let point = mount + (rotation * Vec3::NEG_Y) * hit.time_of_impact;
        let suspension_length = (hit.time_of_impact - radius).max(0.0);
        let compression = if rest > EPS { ((rest - suspension_length) / rest).clamp(0.0, 1.0) } else { 0.0 };
        let velocity_at_wheel = chassis.velocity_at(point);

        // Spring pushes out of the ground; the damper removes the vertical speed that would make it bounce.
        let spring = wheel.stiffness.max(0.0) * (rest - suspension_length);
        let damper = wheel.damping.max(0.0) * velocity_at_wheel.dot(normal);
        let load = (spring - damper).max(0.0);

        let wheel_forward = if wheel.steer { rotation * Quat::from_rotation_y(-steer_angle) * Vec3::NEG_Z } else { base_forward };
        let forward_speed = velocity_at_wheel.dot(wheel_forward);

        let mut force = Vec3::ZERO;
        if load > MIN_FORCE {
            force += normal * load;
        }
        if wheel.drive && !handbrake {
            force += wheel_forward * (throttle * vehicle.tuning.engine_force / drive_count);
        }
        if (wheel.brake || handbrake) && brake_input > 0.0 && forward_speed.abs() > MIN_BRAKE_SPEED {
            force -= wheel_forward * (forward_speed.signum() * brake_input * vehicle.tuning.brake_force / brake_count);
        }
        // Sideways slip is cancelled in one step, but never by more than the tyre's grip times the suspension load.
        let lateral = wheel_forward.cross(normal).normalize_or_zero();
        let max_lateral = vehicle.tuning.grip.max(0.0) * load;
        if lateral != Vec3::ZERO && max_lateral > 0.0 {
            let slip = velocity_at_wheel.dot(lateral);
            let wanted = (-slip * chassis.mass / dt).clamp(-max_lateral, max_lateral);
            force += lateral * wanted;
        }

        state.contact = true;
        state.compression = compression;
        state.point = point;
        state.spin += forward_speed / radius.max(EPS) * dt;
        state.angular_velocity = forward_speed / radius.max(EPS);
        vehicle.wheel_velocity[index] = state.angular_velocity;

        if force.length_squared() > 0.0
            && let Some(rigid) = world.bodies.get_mut(body)
        {
            rigid.apply_impulse_at_point(rv(force * dt), rv(point), true);
        }
    }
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
    let steer_input = vehicle.input.steer.clamp(-1.0, 1.0);
    let brake_input = if handbrake { 1.0 } else { vehicle.input.brake.clamp(0.0, 1.0) };
    let steer_angle = steer_input * vehicle.tuning.max_steer.max(0.0);
    let base_forward = rotation * Vec3::NEG_Z;
    let forward_speed = chassis.linear.dot(base_forward);
    let wheel_count = vehicle.wheels.len();
    if wheel_count == 0 {
        return;
    }
    vehicle.state.resize(wheel_count, WheelState::default());
    vehicle.wheel_velocity.resize(wheel_count, 0.0);
    vehicle.shift_timer = (vehicle.shift_timer - dt).max(0.0);

    // 1. Cast every ray and remember the contact data, so anti-roll and tyre forces see the same state.
    let mut contacts = Vec::with_capacity(wheel_count);
    for index in 0..wheel_count {
        let wheel = vehicle.wheels[index];
        let mount = chassis.mount(wheel.position);
        let rest = wheel.suspension_rest.max(0.0);
        let radius = wheel.radius.max(0.0);
        let reach = rest + radius;
        let wheel_forward = if wheel.steer { rotation * Quat::from_rotation_y(-steer_angle) * Vec3::NEG_Z } else { base_forward };
        let mut contact = Contact {
            point: mount,
            normal: rotation * Vec3::Y,
            forward: wheel_forward,
            velocity: Vec3::ZERO,
            load: 0.0,
            compression: 0.0,
            hit: false,
        };
        let state = &mut vehicle.state[index];
        state.point = mount;
        state.contact = false;
        state.compression = 0.0;
        state.slip_ratio = 0.0;
        state.slip_angle = 0.0;
        state.angular_velocity = vehicle.wheel_velocity[index];
        if reach > EPS {
            let filter = QueryFilter::default().exclude_sensors().exclude_rigid_body(body);
            let ray = Ray::new(rv(mount), rv(rotation * Vec3::NEG_Y));
            if let Some((_, hit)) = world.cast_ray_and_get_normal(&ray, reach, true, filter) {
                let normal = sv(hit.normal).normalize_or(rotation * Vec3::Y);
                let point = mount + (rotation * Vec3::NEG_Y) * hit.time_of_impact;
                let suspension_length = (hit.time_of_impact - radius).max(0.0);
                let compression = if rest > EPS { ((rest - suspension_length) / rest).clamp(0.0, 1.0) } else { 0.0 };
                let velocity_at_wheel = chassis.velocity_at(point);
                let spring = wheel.stiffness.max(0.0) * (rest - suspension_length);
                let damper = wheel.damping.max(0.0) * velocity_at_wheel.dot(normal);
                let load = (spring - damper).max(0.0);
                contact.point = point;
                contact.normal = normal;
                contact.velocity = velocity_at_wheel;
                contact.load = load;
                contact.compression = compression;
                contact.hit = true;
                state.contact = true;
                state.compression = compression;
                state.point = point;
            }
        }
        contacts.push(contact);
    }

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

    // 5. Per wheel: the brake first, then tyre force from the resulting slip, then drive and tyre reaction.
    let nominal_load = chassis.mass * STANDARD_GRAVITY / wheel_count as f32;
    let inertia = drivetrain.wheel_inertia.max(EPS);
    let braked = if handbrake { wheel_count.max(1) as f32 } else { vehicle.wheels.iter().filter(|w| w.brake).count().max(1) as f32 };
    let brake_force = vehicle.tuning.brake_force / braked;
    for index in 0..wheel_count {
        let wheel = vehicle.wheels[index];
        let rear = wheel.position.z > 0.0;
        let contact = &contacts[index];
        let tire = if rear { &drivetrain.rear_tire } else { &drivetrain.front_tire };
        let locked = handbrake && rear;
        let right = contact.forward.cross(contact.normal).normalize_or_zero();
        let v_long = contact.velocity.dot(contact.forward);
        let v_lat = contact.velocity.dot(right);
        // Only wheels configured for the service brake receive its torque. The handbrake
        // still acts on every wheel, locking the rear axle before the tyre force is computed.
        let brake_torque = if !locked && (wheel.brake || handbrake) { brake_input * brake_force * wheel.radius } else { 0.0 };
        let mut omega = if locked { 0.0 } else { vehicle.wheel_velocity[index] };
        // The brake acts before the tyre reads the wheel speed. A locked wheel must slip from zero in this step, not
        // from the free-spinning speed it had at the start: a hard brake otherwise alternates lock / release every
        // frame, and the backward force of the release cancels the forward force of the lock, so the car creeps on.
        if brake_torque > 0.0 && omega.abs() > MIN_SPIN {
            let stop = brake_torque / inertia * dt;
            omega = if stop >= omega.abs() { 0.0 } else { omega - omega.signum() * stop };
        }
        let denominator = v_long.abs().max(LOW_SPEED_SLIP);
        let slip_ratio = (omega * wheel.radius - v_long) / denominator;
        let slip_angle = if contact.hit { v_lat.atan2(denominator) } else { 0.0 };

        let mut force = Vec3::ZERO;
        let mut tyre_fx = 0.0;
        if contact.hit && contact.load > MIN_FORCE {
            let load = (contact.load + anti_roll[index]).max(0.0);
            let mu = tire_mu(tire, load, nominal_load);
            // A locked or spinning wheel slides on kinetic friction, which is lower than the static peak.
            let sliding = ((slip_ratio.abs() - ABS_TARGET_SLIP) / (1.0 - ABS_TARGET_SLIP)).clamp(0.0, 1.0);
            let longitudinal_mu = mu * (1.0 - LOCKED_SLIDE_GRIP_LOSS * sliding);
            let peak = mu * load;
            let mut fx = magic(slip_ratio, tire.longitudinal_b, tire.c, longitudinal_mu, tire.e) * load;
            let mut fy = magic(slip_angle, tire.b, tire.c, mu, tire.e) * load;
            // The friction circle: longitudinal and lateral forces share one peak.
            let magnitude = (fx * fx + fy * fy).sqrt();
            if magnitude > peak && magnitude > EPS {
                let scale = peak / magnitude;
                fx *= scale;
                fy *= scale;
            }
            tyre_fx = fx;
            force += contact.forward * fx;
            if right != Vec3::ZERO {
                force -= right * fy;
            }
            force += contact.normal * load;
        } else if contact.load > MIN_FORCE {
            force += contact.normal * contact.load;
        }

        if !locked {
            omega += (drive_torque[index] - tyre_fx * wheel.radius) / inertia * dt;
            // ABS lets a locking wheel back up to the slip ratio where the tyre grips best.
            if drivetrain.abs && brake_torque > 0.0 && v_long.abs() > MIN_ABS_SPEED {
                let target = v_long * (1.0 - ABS_TARGET_SLIP) / wheel.radius.max(EPS);
                let slipping = if v_long > 0.0 { omega < target } else { omega > target };
                if slipping {
                    omega = target;
                }
            }
            vehicle.wheel_velocity[index] = omega;
        } else {
            vehicle.wheel_velocity[index] = 0.0;
            omega = 0.0;
        }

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
