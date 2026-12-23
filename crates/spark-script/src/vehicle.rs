//! `vehicle.attach(obj, { ... })`: a car, a tank, a motorcycle, a boat or a plane on an object with a dynamic body.
//!
//! Inputs are clamped on write, the state (`speed`, `wheels`) is read-only, and every rejection is a plain Lua error.
//! The component itself lives on the object (`spark_core::vehicle::Vehicle`); the physics backend reads it every step.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::vehicle::{Balance, Differential, Drivetrain, Thruster, Tire, TorquePoint, Tracks, Vehicle, VehicleTuning, Wheel, Wing};
use spark_core::{BodyKind, ObjectId};

use crate::convert::*;
use crate::names;
use crate::types::Obj;

/// Every key `vehicle.attach` accepts.
const VEHICLE_KEYS: &[&str] =
    &["wheels", "engine_force", "brake_force", "max_steer", "grip", "drivetrain", "tracks", "balance", "thrusters", "wings"];
/// Every key of one wheel table.
const WHEEL_KEYS: &[&str] = &["position", "radius", "suspension_rest", "stiffness", "damping", "steer", "drive", "brake"];
/// Every key of the `drivetrain` table.
const DRIVETRAIN_KEYS: &[&str] = &[
    "torque",
    "idle_rpm",
    "redline_rpm",
    "gears",
    "reverse",
    "final_drive",
    "up_rpm",
    "down_rpm",
    "manual",
    "clutch",
    "differential",
    "limited_slip_bias",
    "wheel_inertia",
    "front_tire",
    "rear_tire",
    "anti_roll_front",
    "anti_roll_rear",
    "downforce",
    "abs",
    "traction_control",
];
/// Every key of one tyre table.
const TIRE_KEYS: &[&str] = &["b", "c", "d", "e", "longitudinal_b", "load_sensitivity"];
/// Every key of one engine torque curve point.
const TORQUE_KEYS: &[&str] = &["rpm", "torque"];

fn object(v: &Value, what: &str) -> LuaResult<ObjectId> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        return Ok(o.0);
    }
    Err(rt(format!("{what}: expected an object, got {}", v.type_name())))
}

fn stale() -> mlua::Error {
    rt("vehicle is detached (call vehicle.attach again with a dynamic body)")
}

fn no_body() -> mlua::Error {
    rt("vehicle: the object lost its body; a vehicle needs a dynamic body")
}

fn wheel(t: &Table, what: &str) -> LuaResult<Wheel> {
    let mut wheel = Wheel::default();
    let mut position = false;
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "position" => {
                wheel.position = to_vec3(&value, &at)?;
                position = true;
            }
            "radius" => wheel.radius = positive(to_num(&value, &at)?, &at)?,
            "suspension_rest" => wheel.suspension_rest = non_negative(to_num(&value, &at)?, &at)?,
            "stiffness" => wheel.stiffness = non_negative(to_num(&value, &at)?, &at)?,
            "damping" => wheel.damping = non_negative(to_num(&value, &at)?, &at)?,
            "steer" => wheel.steer = to_bool(&value, &at)?,
            "drive" => wheel.drive = to_bool(&value, &at)?,
            "brake" => wheel.brake = to_bool(&value, &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, WHEEL_KEYS.iter().copied()),
                    WHEEL_KEYS.join(", ")
                )));
            }
        }
    }
    if !position {
        return Err(rt(format!("{what}.position is required (the wheel's local mount point in metres)")));
    }
    Ok(wheel)
}

fn wheels(v: &Value, what: &str) -> LuaResult<Vec<Wheel>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected a dense array of wheel tables starting at index 1")));
    };
    let len = t.raw_len();
    if len == 0 {
        return Err(rt(format!("{what}: at least one wheel is required")));
    }
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(rt(format!("{what}: expected a dense array of wheel tables starting at index 1")));
        }
    }
    (1..=len)
        .map(|i| match t.raw_get::<Value>(i)? {
            Value::Table(t) => wheel(&t, &format!("{what}[{i}]")),
            Value::Nil => Err(rt(format!("{what}[{i}]: expected a wheel table"))),
            other => Err(rt(format!("{what}[{i}]: expected a wheel table, got {}", other.type_name()))),
        })
        .collect()
}

fn torque_curve(v: &Value, what: &str) -> LuaResult<Vec<TorquePoint>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected an array of {{ rpm, torque }} points starting at index 1")));
    };
    let len = t.raw_len();
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(rt(format!("{what}: expected a dense array of {{ rpm, torque }} points starting at index 1")));
        }
    }
    (1..=len)
        .map(|i| {
            let at = format!("{what}[{i}]");
            let pair = match t.raw_get::<Value>(i)? {
                Value::Table(t) => t,
                other => return Err(rt(format!("{at}: expected a table with rpm and torque, got {}", other.type_name()))),
            };
            let mut point = TorquePoint::default();
            for entry in pair.pairs::<String, Value>() {
                let (key, value) = entry?;
                match key.as_str() {
                    "rpm" => point.rpm = non_negative(to_num(&value, &format!("{at}.rpm"))?, &at)?,
                    "torque" => point.torque = non_negative(to_num(&value, &format!("{at}.torque"))?, &at)?,
                    _ => {
                        return Err(rt(format!(
                            "{at}: unknown key '{key}'{} (allowed: {})",
                            names::suggestion(&key, TORQUE_KEYS.iter().copied()),
                            TORQUE_KEYS.join(", ")
                        )));
                    }
                }
            }
            Ok(point)
        })
        .collect()
}

fn gears(v: &Value, what: &str) -> LuaResult<Vec<f32>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected a dense array of gear ratios starting at index 1")));
    };
    let len = t.raw_len();
    if len == 0 {
        return Err(rt(format!("{what}: needs at least one forward gear ratio")));
    }
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(rt(format!("{what}: expected a dense array of gear ratios starting at index 1")));
        }
    }
    (1..=len)
        .map(|i| {
            let at = format!("{what}[{i}]");
            positive(to_num(&t.raw_get::<Value>(i)?, &at)?, &at)
        })
        .collect()
}

fn tire(t: &Table, what: &str, mut tire: Tire) -> LuaResult<Tire> {
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "b" => tire.b = non_negative(to_num(&value, &at)?, &at)?,
            "c" => tire.c = non_negative(to_num(&value, &at)?, &at)?,
            "d" => tire.d = non_negative(to_num(&value, &at)?, &at)?,
            "e" => tire.e = in_range(to_num(&value, &at)?, 0.0, 1.0, &at, "")?,
            "longitudinal_b" => tire.longitudinal_b = non_negative(to_num(&value, &at)?, &at)?,
            "load_sensitivity" => tire.load_sensitivity = non_negative(to_num(&value, &at)?, &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, TIRE_KEYS.iter().copied()),
                    TIRE_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(tire)
}

fn drivetrain(t: &Table, what: &str) -> LuaResult<Drivetrain> {
    let mut drivetrain = Drivetrain::default();
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "torque" => drivetrain.torque = torque_curve(&value, &at)?,
            "idle_rpm" => drivetrain.idle_rpm = non_negative(to_num(&value, &at)?, &at)?,
            "redline_rpm" => drivetrain.redline_rpm = non_negative(to_num(&value, &at)?, &at)?,
            "gears" => drivetrain.gears = gears(&value, &at)?,
            "reverse" => drivetrain.reverse = non_negative(to_num(&value, &at)?, &at)?,
            "final_drive" => drivetrain.final_drive = non_negative(to_num(&value, &at)?, &at)?,
            "up_rpm" => drivetrain.up_rpm = non_negative(to_num(&value, &at)?, &at)?,
            "down_rpm" => drivetrain.down_rpm = non_negative(to_num(&value, &at)?, &at)?,
            "manual" => drivetrain.manual = to_bool(&value, &at)?,
            "clutch" => drivetrain.clutch = in_range(to_num(&value, &at)?, 0.0, 1.0, &at, "")?,
            "differential" => {
                let Value::String(s) = &value else {
                    return Err(rt(format!("{at}: expected \"open\" or \"limited_slip\", got {}", value.type_name())));
                };
                drivetrain.differential = match s.to_str()?.as_ref() {
                    "open" => Differential::Open,
                    "limited_slip" => Differential::LimitedSlip,
                    other => {
                        return Err(rt(format!("{at}: expected \"open\" or \"limited_slip\", got \"{other}\"")));
                    }
                };
            }
            "limited_slip_bias" => drivetrain.limited_slip_bias = in_range(to_num(&value, &at)?, 0.0, 0.5, &at, "")?,
            "wheel_inertia" => drivetrain.wheel_inertia = positive(to_num(&value, &at)?, &at)?,
            "front_tire" => {
                let Value::Table(t) = &value else {
                    return Err(rt(format!("{at}: expected a table of tyre coefficients, got {}", value.type_name())));
                };
                drivetrain.front_tire = tire(t, &at, drivetrain.front_tire)?;
            }
            "rear_tire" => {
                let Value::Table(t) = &value else {
                    return Err(rt(format!("{at}: expected a table of tyre coefficients, got {}", value.type_name())));
                };
                drivetrain.rear_tire = tire(t, &at, drivetrain.rear_tire)?;
            }
            "anti_roll_front" => drivetrain.anti_roll_front = non_negative(to_num(&value, &at)?, &at)?,
            "anti_roll_rear" => drivetrain.anti_roll_rear = non_negative(to_num(&value, &at)?, &at)?,
            "downforce" => drivetrain.downforce = non_negative(to_num(&value, &at)?, &at)?,
            "abs" => drivetrain.abs = to_bool(&value, &at)?,
            "traction_control" => drivetrain.traction_control = to_bool(&value, &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, DRIVETRAIN_KEYS.iter().copied()),
                    DRIVETRAIN_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(drivetrain)
}

/// A table of settings, or `true` for the usual ones.
fn part<T: spark_reflect::Reflect + Default>(v: &Value, what: &str) -> LuaResult<Option<T>> {
    match v {
        Value::Boolean(on) => Ok(on.then(T::default)),
        _ => {
            let value = crate::object_scripts::lua_to_prop(v, what, 0)?;
            T::from_value(&value).map(Some).map_err(|e| rt(format!("{what}: {e}")))
        }
    }
}

fn parse(t: &Table, what: &str) -> LuaResult<Vehicle> {
    let mut wheels = None;
    let (mut tracks, mut balance, mut thrusters, mut wings) = (None, None, Vec::new(), Vec::new());
    let mut tuning = VehicleTuning::default();
    let mut drivetrain = None;
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "wheels" => wheels = Some(crate::vehicle::wheels(&value, &at)?),
            "engine_force" => tuning.engine_force = non_negative(to_num(&value, &at)?, &at)?,
            "brake_force" => tuning.brake_force = non_negative(to_num(&value, &at)?, &at)?,
            "max_steer" => tuning.max_steer = radians(to_num(&value, &at)?, std::f32::consts::FRAC_PI_2, &at)?,
            "grip" => tuning.grip = non_negative(to_num(&value, &at)?, &at)?,
            "drivetrain" => {
                let Value::Table(t) = &value else {
                    return Err(rt(format!("{at}: expected a table of drivetrain options, got {}", value.type_name())));
                };
                drivetrain = Some(crate::vehicle::drivetrain(t, &at)?);
            }
            "tracks" => tracks = part::<Tracks>(&value, &at)?,
            "balance" => balance = part::<Balance>(&value, &at)?,
            "thrusters" => thrusters = crate::model::bone_rules::<Thruster>(Some(value), &at)?,
            "wings" => wings = crate::model::bone_rules::<Wing>(Some(value), &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, VEHICLE_KEYS.iter().copied()),
                    VEHICLE_KEYS.join(", ")
                )));
            }
        }
    }
    let wheels = match wheels {
        Some(wheels) => wheels,
        None if !thrusters.is_empty() || !wings.is_empty() => Vec::new(),
        None => return Err(rt(format!("{what}: needs wheels (a list of wheel tables), thrusters or wings"))),
    };
    let mut vehicle = Vehicle::new(wheels, tuning);
    if let Some(drivetrain) = drivetrain {
        vehicle = vehicle.with_drivetrain(drivetrain);
    }
    (vehicle.tracks, vehicle.balance, vehicle.thrusters, vehicle.wings) = (tracks, balance, thrusters, wings);
    Ok(vehicle)
}

/// `vehicle.attach(obj, { wheels = { ... }, engine_force = ..., ... })`.
fn attach(lua: &Lua, (obj, opts): (Value, Table)) -> LuaResult<LuaVehicle> {
    let id = object(&obj, "vehicle.attach")?;
    let vehicle = parse(&opts, "vehicle.attach")?;
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        if o.vehicle.is_some() {
            let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
            return Err(rt(format!("vehicle.attach: '{name}' already has a vehicle; read it with vehicle.of(obj) or detach it first")));
        }
        match &o.body {
            Some(body) if body.kind == BodyKind::Dynamic => {}
            Some(body) => {
                let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
                return Err(rt(format!("vehicle.attach: '{name}' has a {} body; a vehicle needs a dynamic body", body.kind.name())));
            }
            None => {
                let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
                return Err(rt(format!(
                    "vehicle.attach: '{name}' has no body; add one with obj:add_body({{ type = \"dynamic\", mass = 1200, ... }})"
                )));
            }
        }
        w.scene.get_mut(id).ok_or_else(dead)?.vehicle = Some(vehicle);
        Ok(LuaVehicle { id })
    })
}

/// `vehicle.of(obj)`: the vehicle an object already has (a scene file's `[node.vehicle]`, or one `vehicle.attach`
/// made), or an error naming the object when it has none.
fn of(lua: &Lua, obj: Value) -> LuaResult<LuaVehicle> {
    let id = object(&obj, "vehicle.of")?;
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        if o.vehicle.is_none() {
            let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
            return Err(rt(format!(
                "vehicle.of: '{name}' has no vehicle; add one with vehicle.attach(obj, {{ ... }}) or a [node.vehicle] table"
            )));
        }
        Ok(LuaVehicle { id })
    })
}

/// Reads a field of a live vehicle.
fn read<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&Vehicle) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        let vehicle = o.vehicle.as_ref().ok_or_else(stale)?;
        Ok(f(vehicle))
    })
}

/// Writes a field of a live vehicle.
fn write(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Vehicle)) -> LuaResult<()> {
    with(lua, |w| {
        let o = w.scene.get_mut(id).ok_or_else(dead)?;
        let vehicle = o.vehicle.as_mut().ok_or_else(stale)?;
        f(vehicle);
        Ok(())
    })
}

/// Handle of a vehicle. Fields read the object's component; writes are clamped.
pub(crate) struct LuaVehicle {
    id: ObjectId,
}

impl UserData for LuaVehicle {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("throttle", |lua, this| read(lua, this.id, |v| v.input.throttle));
        f.add_field_method_set("throttle", |lua, this, Num(v): Num| {
            write(lua, this.id, |vehicle| vehicle.input.throttle = v.clamp(-1.0, 1.0))
        });
        f.add_field_method_get("steer", |lua, this| read(lua, this.id, |v| v.input.steer));
        f.add_field_method_set("steer", |lua, this, Num(v): Num| write(lua, this.id, |vehicle| vehicle.input.steer = v.clamp(-1.0, 1.0)));
        f.add_field_method_get("pitch", |lua, this| read(lua, this.id, |v| v.input.pitch));
        f.add_field_method_set("pitch", |lua, this, Num(v): Num| write(lua, this.id, |vehicle| vehicle.input.pitch = v.clamp(-1.0, 1.0)));
        f.add_field_method_get("roll", |lua, this| read(lua, this.id, |v| v.input.roll));
        f.add_field_method_set("roll", |lua, this, Num(v): Num| write(lua, this.id, |vehicle| vehicle.input.roll = v.clamp(-1.0, 1.0)));
        f.add_field_method_get("stalled", |lua, this| read(lua, this.id, |v| v.stalled));
        f.add_field_method_get("brake", |lua, this| read(lua, this.id, |v| v.input.brake));
        f.add_field_method_set("brake", |lua, this, Num(v): Num| write(lua, this.id, |vehicle| vehicle.input.brake = v.clamp(0.0, 1.0)));
        f.add_field_method_get("handbrake", |lua, this| read(lua, this.id, |v| v.input.handbrake));
        f.add_field_method_set("handbrake", |lua, this, on: bool| write(lua, this.id, |vehicle| vehicle.input.handbrake = on));
        // Engine speed in rpm (0 without a drivetrain). Read-only.
        f.add_field_method_get("rpm", |lua, this| read(lua, this.id, |v| v.rpm));
        // Engaged gear: -1 reverse, 0 neutral, 1.. forward (0 without a drivetrain). Read-only.
        f.add_field_method_get("gear", |lua, this| read(lua, this.id, |v| v.gear));
        // Forward speed in m/s from the simulated body: negative when reversing.
        f.add_field_method_get("speed", |lua, this| {
            with(lua, |w| {
                let o = w.scene.get(this.id).ok_or_else(dead)?;
                let vehicle = o.vehicle.as_ref().ok_or_else(stale)?;
                let body = o.body.as_ref().ok_or_else(no_body)?;
                Ok(vehicle.forward_speed(w.scene.rigid_rotation(this.id), body.velocity))
            })
        });
        // Per-wheel state of the last fixed step, in attach order.
        f.add_field_method_get("wheels", |lua, this| {
            with(lua, |w| {
                let o = w.scene.get(this.id).ok_or_else(dead)?;
                let vehicle = o.vehicle.as_ref().ok_or_else(stale)?;
                let list = lua.create_table()?;
                for (i, state) in vehicle.state.iter().enumerate() {
                    let wheel = lua.create_table()?;
                    wheel.set("contact", state.contact)?;
                    wheel.set("compression", state.compression)?;
                    wheel.set("position", vv(state.point))?;
                    wheel.set("spin", state.spin)?;
                    wheel.set("slip_ratio", state.slip_ratio)?;
                    wheel.set("slip_angle", state.slip_angle)?;
                    list.set(i + 1, wheel)?;
                }
                Ok(list)
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // `vehicle:shift(n)`: engages gear n and switches the gearbox to manual (out of range clamps).
        m.add_method("shift", |lua, this, gear: Value| {
            // `1.6` used to fail as "converting Lua number to i64" (mlua's type error), which sends the reader looking
            // for an integer type instead of saying a gear is a whole number.
            let gear = match gear {
                whole @ Value::Integer(_) => whole.as_i64().unwrap_or(0),
                Value::Number(f) if f.fract() == 0.0 && f.is_finite() => f as i64,
                Value::Number(f) => {
                    return Err(rt(format!("vehicle.shift: gear must be a whole number, got {f} (the gearbox clamps to -99 .. 99)")));
                }
                other => return Err(rt(format!("vehicle.shift: expected a gear number, got {}", other.type_name()))),
            };
            let gear = gear.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            write(lua, this.id, |vehicle| vehicle.shift(gear))
        });
        // `vehicle:detach()`: removes the component; this handle then raises a clear stale-handle error.
        m.add_method("detach", |lua, this, ()| {
            with(lua, |w| {
                let o = w.scene.get_mut(this.id).ok_or_else(dead)?;
                o.vehicle = None;
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| match w.scene.get(this.id).and_then(|o| o.vehicle.as_ref()) {
                Some(vehicle) => Ok(format!("Vehicle({} wheels)", vehicle.wheels.len())),
                None => Ok("Vehicle(detached)".to_string()),
            })
        });
    }
}

/// Registers the `vehicle` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let vehicle = lua.create_table()?;
    vehicle.set("attach", lua.create_function(attach)?)?;
    vehicle.set("of", lua.create_function(of)?)?;
    g.set("vehicle", vehicle)?;
    Ok(())
}
