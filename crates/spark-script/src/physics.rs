//! Physics for scripts: bodies on objects, raycasts, gravity, collision events.

use std::collections::BTreeMap;

use mlua::{Lua, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::physics::{AxisDrive, AxisLimit, AxisRule, BallLimits};
use spark_core::water::WaterLook;
use spark_core::{
    Body, BodyKind, ColliderPart, Joint, JointKind, JointMotor, ObjectId, Quat, QueryOptions, RayHit, Shape, Vec3, Water, Waves,
};

use crate::convert::*;
use crate::names;
use crate::runtime::{self, object_event};
use crate::types::Obj;

/// Keys `add_body` / `spawn(..., { body = {...} })` accept; the same list `BodySpec` declares.
pub(crate) const BODY_KEYS: &[&str] = &[
    "type",
    "shape",
    "size",
    "radius",
    "height",
    "pieces",
    "colliders",
    "mass",
    "friction",
    "bounciness",
    "layer",
    "sensor",
    "lock_rotation",
    "gravity_scale",
    "damping",
    "angular_damping",
    "ccd",
    "solver_iterations",
    "surface",
    "conveyor",
    "one_way",
    "climbable",
    "zone",
    "velocity",
    "angular_velocity",
];
/// Keys of one entry in `colliders`; the same list `ColliderPart` declares.
pub(crate) const PART_KEYS: &[&str] = &["shape", "size", "radius", "height", "pieces", "position", "rotation"];
/// Keys of a shape table (`{ shape = "capsule", radius = ... }`), inside a part or a query.
pub(crate) const SHAPE_KEYS: &[&str] = &["shape", "size", "radius", "height"];

#[derive(Default)]
struct ShapeSpec {
    name: Option<String>,
    size: Option<Vec3>,
    radius: Option<f32>,
    height: Option<f32>,
    pieces: Option<u32>,
}

impl ShapeSpec {
    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<bool> {
        match key {
            "shape" => self.name = Some(to_str(v, what)?),
            "size" => self.size = Some(to_scale(v, what)?),
            "radius" => self.radius = Some(positive(to_num(v, what)?, what)?),
            "height" => self.height = Some(positive(to_num(v, what)?, what)?),
            "pieces" => self.pieces = Some(in_range(to_num(v, what)?, 1.0, 64.0, what, "")? as u32),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn resolve(self, what: &str, part: bool) -> LuaResult<Shape> {
        let name = self.name.as_deref().unwrap_or(if part { "box" } else { "auto" });
        let r = self.radius.unwrap_or(0.5);
        let shape = match name {
            "auto" if part => Shape::Auto,
            "auto" => self.size.map_or(Shape::Auto, |size| Shape::Box { size }),
            "box" => Shape::Box { size: self.size.unwrap_or(Vec3::ONE) },
            "sphere" | "ball" => Shape::Sphere { radius: r },
            "capsule" => Shape::Capsule { radius: r, height: self.height.unwrap_or(2.0) },
            "cylinder" => Shape::Cylinder { radius: r, height: self.height.unwrap_or(1.0) },
            "convex" if !part => Shape::Convex { pieces: self.pieces.unwrap_or(16) },
            other => {
                return Err(rt(format!(
                    "{what}.shape: unknown shape '{other}'{} (use auto, box, sphere, capsule, cylinder{})",
                    names::suggestion(other, ["auto", "box", "sphere", "capsule", "cylinder", "convex"]),
                    if part { "" } else { ", convex" }
                )));
            }
        };
        if part {
            for (key, unused) in [
                ("size", self.size.is_some() && !matches!(shape, Shape::Box { .. })),
                ("radius", self.radius.is_some() && matches!(shape, Shape::Auto | Shape::Box { .. })),
                ("height", self.height.is_some() && !matches!(shape, Shape::Capsule { .. } | Shape::Cylinder { .. })),
            ] {
                if unused {
                    return Err(rt(format!("{what}.{key}: '{name}' does not use this dimension")));
                }
            }
        }
        Ok(shape)
    }
}

fn collider_parts(v: &Value, what: &str) -> LuaResult<Vec<ColliderPart>> {
    let not_array = || rt(format!("{what}: expected a dense array of collider parts starting at index 1"));
    let Value::Table(t) = v else { return Err(not_array()) };
    let len = t.raw_len();
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(not_array());
        }
    }
    (1..=len)
        .map(|i| match t.raw_get::<Value>(i)? {
            Value::Nil => Err(not_array()),
            Value::Table(t) => collider_part(&t, &format!("{what}[{i}]")),
            _ => Err(rt(format!("{what}[{i}]: expected a collider part table"))),
        })
        .collect()
}

fn collider_part(t: &Table, what: &str) -> LuaResult<ColliderPart> {
    let mut part = ColliderPart::default();
    let mut shape = ShapeSpec::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("{what}.{k}");
        match k.as_str() {
            "position" => part.position = to_vec3(&v, &w)?,
            "rotation" => part.rotation = from_euler(to_vec3(&v, &w)?),
            _ if shape.read(&k, &v, &w)? => {}
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{k}'{} (allowed: {})",
                    names::suggestion(&k, PART_KEYS.iter().copied()),
                    PART_KEYS.join(", ")
                )));
            }
        }
    }
    part.shape = shape.resolve(what, true)?;
    Ok(part)
}

pub(crate) fn kind_of(v: &Value, what: &str) -> LuaResult<BodyKind> {
    let s = to_str(v, what)?;
    BodyKind::parse(&s).ok_or_else(|| {
        rt(format!(
            "{what}: unknown body type '{s}'{} (use \"dynamic\", \"static\" or \"kinematic\")",
            names::suggestion(&s, ["dynamic", "static", "kinematic"])
        ))
    })
}

/// `"dynamic"` / `"static"` / `"kinematic"` / `true` (dynamic) / `{ type = ..., mass = ..., ... }`.
pub(crate) fn to_body(v: &Value, what: &str) -> LuaResult<Body> {
    match v {
        Value::Boolean(true) => Ok(Body::dynamic()),
        Value::String(_) => Ok(Body::new(kind_of(v, what)?)),
        Value::Table(t) => body_from_table(t, what),
        _ => Err(rt(format!("{what}: expected \"dynamic\", \"static\", \"kinematic\" or a table, got {}", v.type_name()))),
    }
}

/// `zone = { gravity = vec3(...) | { type = "point", ... }, wind, grip, damping, priority }`.
fn zone(v: &Value, what: &str) -> LuaResult<spark_core::physics::ForceZone> {
    use spark_core::physics::{ForceZone, ZoneGravity};
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected a table: {{ gravity = vec3(0, 3, 0) }}"))) };
    let mut out = ForceZone::default();
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        if key == "gravity" && matches!(value, Value::Vector(_)) {
            out.gravity = ZoneGravity::Direction { gravity: to_vec3(&value, &at)? };
            continue;
        }
        let value = crate::object_scripts::lua_to_prop(&value, &at, 0)?;
        spark_reflect::Reflect::set(&mut out, &key, value).map_err(|e| rt(format!("{what}: {e}")))?;
    }
    Ok(out)
}

fn body_from_table(t: &Table, what: &str) -> LuaResult<Body> {
    let mut body = Body::dynamic();
    let mut velocity_set = false;
    let mut angular_velocity_set = false;
    let mut shape = ShapeSpec::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("{what}.{k}");
        match k.as_str() {
            "type" | "kind" => body.kind = kind_of(&v, &w)?,
            "colliders" => body.colliders = collider_parts(&v, &w)?,
            "mass" => body.mass = Some(positive(to_num(&v, &w)?, &w)?),
            "friction" => body.friction = non_negative(to_num(&v, &w)?, &w)?,
            "bounciness" | "bounce" => body.bounciness = non_negative(to_num(&v, &w)?, &w)?,
            "layer" => body.layer = to_str(&v, &w)?,
            "sensor" => body.sensor = to_bool(&v, &w)?,
            "lock_rotation" => body.lock_rotation = to_bool(&v, &w)?,
            "gravity_scale" => body.gravity_scale = to_num(&v, &w)?,
            "damping" => body.linear_damping = non_negative(to_num(&v, &w)?, &w)?,
            "angular_damping" => body.angular_damping = non_negative(to_num(&v, &w)?, &w)?,
            "ccd" => body.ccd = to_bool(&v, &w)?,
            "solver_iterations" => body.solver_iterations = to_iterations(&v, &w)?,
            "surface" => body.surface = to_str(&v, &w)?,
            "conveyor" => body.conveyor = to_vec3(&v, &w)?,
            "one_way" => body.one_way = to_bool(&v, &w)?,
            "climbable" => body.climbable = to_bool(&v, &w)?,
            "zone" => body.zone = Some(zone(&v, &w)?),
            "velocity" => {
                velocity_set = true;
                body.velocity = to_vec3(&v, &w)?;
            }
            "angular_velocity" => {
                angular_velocity_set = true;
                body.angular_velocity = to_vec3(&v, &w)?;
            }
            _ if shape.read(&k, &v, &w)? => {}
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{k}'{} (allowed: {})",
                    names::suggestion(&k, BODY_KEYS.iter().copied()),
                    BODY_KEYS.join(", ")
                )));
            }
        }
    }
    if body.kind == BodyKind::Kinematic && (velocity_set || angular_velocity_set) {
        return Err(rt(format!(
            "{what}: kinematic bodies are position-driven and do not accept velocity; move or rotate the object instead"
        )));
    }
    body.shape = shape.resolve(what, false)?;
    Ok(body)
}

/// Gives object `id` a body (or none); a 33rd collision layer is an error.
pub(crate) fn place_body(w: &mut spark_core::World, id: ObjectId, body: Option<Body>, what: &str) -> LuaResult<()> {
    let o = w.scene.get(id).ok_or_else(dead)?;
    if let Some(b) = &body {
        if o.body2d.is_some() {
            return Err(rt(format!("{what}: remove the 2D body before adding a 3D body")));
        }
        spark_core::physics::check_new_layer(w, &b.layer).map_err(|e| rt(format!("{what}: {e}")))?;
        w.physics_mut().claim_layers(&[&b.layer]);
    }
    w.scene[id].body = body;
    Ok(())
}

/// Checks the layers of a query against the world's (a misspelled layer would find nothing).
fn check_layers(w: &spark_core::World, opts: &QueryOptions, what: &str) -> LuaResult<()> {
    spark_core::physics::check_query_layers(w, &opts.layers).map_err(|e| rt(format!("{what}: {e}")))
}

/// Writing a body field of an object that has none.
pub(crate) fn no_body(what: &str) -> mlua::Error {
    rt(format!("{what}: object has no body (add one with obj:add_body() or spawn(..., {{ body = \"dynamic\" }}))"))
}

fn body_mut<R>(lua: &Lua, id: ObjectId, what: &str, f: impl FnOnce(&mut Body) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get_mut(id).ok_or_else(dead)?;
        let b = o.body.as_mut().ok_or_else(|| no_body(what))?;
        Ok(f(b))
    })
}

fn body_ref<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(Option<&Body>) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        Ok(f(o.body.as_ref()))
    })
}

/// `body`; the scalars of the body (`velocity`, `mass`, ...) are generated from the registry (`reflect_bind`).
pub(crate) fn add_object_fields<F: UserDataFields<Obj>>(f: &mut F) {
    f.add_field_method_get("body", |lua, this| body_ref(lua, this.0, |b| b.map(|b| b.kind.name())));
    f.add_field_method_set("body", |lua, this, v: Value| {
        let body = if v.is_nil() || v == Value::Boolean(false) { None } else { Some(to_body(&v, "obj.body")?) };
        with(lua, |w| place_body(w, this.0, body, "obj.body"))
    });
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("add_body", |lua, this, spec: Option<Value>| {
        let body = match spec {
            None => Body::dynamic(),
            Some(v) => to_body(&v, "add_body")?,
        };
        with(lua, |w| place_body(w, this.0, Some(body), "add_body"))
    });
    m.add_method("remove_body", |lua, this, ()| {
        with(lua, |w| {
            w.scene.get_mut(this.0).ok_or_else(dead)?.body = None;
            Ok(())
        })
    });
    m.add_method("impulse", |lua, this, v: Value| {
        let v = to_vec3(&v, "impulse")?;
        body_mut(lua, this.0, "impulse", |b| b.impulse += v)
    });
    m.add_method("force", |lua, this, v: Value| {
        let v = to_vec3(&v, "force")?;
        body_mut(lua, this.0, "force", |b| b.force += v)
    });
    m.add_method("torque", |lua, this, v: Value| {
        let v = to_vec3(&v, "torque")?;
        body_mut(lua, this.0, "torque", |b| b.torque_impulse += v)
    });
}

/// The global `physics` object.
struct PhysicsRef;

impl UserData for PhysicsRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("gravity", |lua, _| with(lua, |w| Ok(vv(w.physics().gravity))));
        f.add_field_method_set("gravity", |lua, _, v: Value| {
            let g = to_vec3(&v, "physics.gravity")?;
            with(lua, |w| {
                w.physics_mut().gravity = g;
                Ok(())
            })
        });
        f.add_field_method_get("enabled", |lua, _| with(lua, |w| Ok(w.physics().enabled)));
        f.add_field_method_set("enabled", |lua, _, v: bool| {
            with(lua, |w| {
                w.physics_mut().enabled = v;
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("layers_collide", |lua, (a, b, on): (String, String, Option<bool>)| {
            with(lua, |w| {
                if let Some(on) = on {
                    w.physics().check_new_layers(&[&a, &b]).map_err(|e| rt(format!("physics.layers_collide: {e}")))?;
                    w.physics_mut().claim_layers(&[&a, &b]);
                    w.physics_mut().set_layers_collide(&a, &b, on);
                }
                Ok(w.physics().layers_collide(&a, &b))
            })
        });
        m.add_function("gravity_at", |lua, point: Value| {
            with(lua, |w| {
                let point = to_point(w, &point, "physics.gravity_at")?;
                spark_core::physics::sync(w).map_err(|e| rt(format!("physics: {e}")))?;
                Ok(vv(spark_core::physics::gravity_at(w, point)))
            })
        });
        m.add_function("surface", surface);
        m.add_function("raycast_all", |lua, (origin, dir, max, opts): (Value, Value, ONum, Option<Table>)| {
            let max = max_distance(max, "raycast_all")?;
            let opts = query_options(opts, &[], "raycast_all")?;
            let hits = with(lua, |w| {
                check_layers(w, &opts, "raycast_all")?;
                let o = to_point(w, &origin, "raycast_all origin")?;
                let d = to_vec3(&dir, "raycast_all direction")?;
                spark_core::physics::sync(w).map_err(|e| rt(format!("physics: {e}")))?;
                Ok(w.physics().raycast_all(o, d, max, &opts))
            })?;
            hits.into_iter().map(|h| hit_table(lua, h)).collect::<LuaResult<Vec<_>>>()
        });
        m.add_function("overlap", |lua, (shape, at, opts): (Value, Value, Option<Table>)| {
            let rotation = query_rotation(&opts, "overlap")?;
            let shape = query_shape(&shape, "overlap")?;
            let opts = query_options(opts, &["rotation"], "overlap")?;
            with(lua, |w| {
                check_layers(w, &opts, "overlap")?;
                let at = to_point(w, &at, "overlap position")?;
                spark_core::physics::sync(w).map_err(|e| rt(format!("physics: {e}")))?;
                Ok(w.physics().overlap(shape, at, rotation, &opts).into_iter().map(Obj).collect::<Vec<_>>())
            })
        });
        m.add_function("sweep", |lua, (shape, from, dir, max, opts): (Value, Value, Value, ONum, Option<Table>)| {
            let max = max_distance(max, "sweep")?;
            let rotation = query_rotation(&opts, "sweep")?;
            let shape = query_shape(&shape, "sweep")?;
            let opts = query_options(opts, &["rotation"], "sweep")?;
            let hit = with(lua, |w| {
                check_layers(w, &opts, "sweep")?;
                let from = to_point(w, &from, "sweep position")?;
                let dir = to_vec3(&dir, "sweep direction")?;
                spark_core::physics::sync(w).map_err(|e| rt(format!("physics: {e}")))?;
                Ok(w.physics().sweep(shape, from, rotation, dir, max, &opts))
            })?;
            hit.map_or(Ok(Value::Nil), |h| hit_table(lua, h).map(Value::Table))
        });
        m.add_function("joint", joint);
        m.add_function("rope", crate::rope::rope);
        m.add_function("ragdoll", ragdoll);
        m.add_function("character", crate::character::character);
        m.add_function("water", water);
    }
}

/// `{ ignore = obj, layers = "a" | { "a", "b" }, sensors = true }`; `more` are keys the caller reads itself.
pub(crate) fn query_options(opts: Option<Table>, more: &[&str], what: &str) -> LuaResult<QueryOptions> {
    let mut out = QueryOptions::default();
    let Some(t) = opts else { return Ok(out) };
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("{what}: {k}");
        match k.as_str() {
            "ignore" => out.ignore = crate::types::to_parent(&v, &w)?,
            "sensors" => out.sensors = to_bool(&v, &w)?,
            "one_way" => out.skip_one_way = !to_bool(&v, &w)?,
            "layers" => match &v {
                Value::Table(list) => {
                    for l in list.clone().sequence_values::<Value>() {
                        out.layers.push(to_str(&l?, &w)?);
                    }
                }
                _ => out.layers.push(to_str(&v, &w)?),
            },
            k if more.contains(&k) => {}
            _ => {
                let mut all = vec!["ignore", "layers", "sensors", "one_way"];
                all.extend(more);
                return Err(rt(format!("{what}: unknown option '{k}' (allowed: {})", all.join(", "))));
            }
        }
    }
    Ok(out)
}

fn query_rotation(opts: &Option<Table>, what: &str) -> LuaResult<Quat> {
    let v: Value = match opts {
        Some(t) => t.get("rotation")?,
        None => Value::Nil,
    };
    if v.is_nil() {
        return Ok(Quat::IDENTITY);
    }
    let r = to_vec3(&v, &format!("{what}: rotation"))?;
    Ok(crate::convert::from_euler(r))
}

/// A number (sphere radius), a vector (box size) or `{ shape = "capsule", radius = ..., height = ... }`.
fn query_shape(v: &Value, what: &str) -> LuaResult<Shape> {
    match v {
        Value::Number(_) | Value::Integer(_) => Ok(Shape::Sphere { radius: positive(to_num(v, what)?, what)? }),
        Value::Vector(_) => Ok(Shape::Box { size: to_vec3(v, what)? }),
        Value::Table(t) => {
            for pair in t.pairs::<String, Value>() {
                let (k, _) = pair?;
                if !SHAPE_KEYS.contains(&k.as_str()) {
                    return Err(rt(format!(
                        "{what}: unknown key '{k}' in the shape{} (allowed: {})",
                        names::suggestion(&k, SHAPE_KEYS.iter().copied()),
                        SHAPE_KEYS.join(", ")
                    )));
                }
            }
            let body = body_from_table(t, what)?;
            Ok(body.shape)
        }
        _ => Err(rt(format!("{what}: expected a radius, a box size (vector) or {{ shape = ... }}, got {}", v.type_name()))),
    }
}

fn hit_table(lua: &Lua, hit: RayHit) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.set("object", Obj(hit.object))?;
    t.set("point", vv(hit.point))?;
    t.set("normal", vv(hit.normal))?;
    t.set("distance", hit.distance)?;
    t.set("surface", with(lua, |w| Ok(spark_core::surface::at(w, hit.object, hit.point).map(str::to_string)))?)?;
    Ok(t)
}

pub(crate) fn ordered_limits(v: &Value, what: &str) -> LuaResult<[f32; 2]> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected {{ min, max }}"))) };
    // `min`/`max` are the documented keys; the positional `{ -1, 1 }` form stays accepted for scripts written
    // before the docs and the parser agreed, and any other key is an error instead of a silently missing limit.
    let (mut lo, mut hi) = (None, None);
    for pair in t.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let slot = match key {
            Value::String(s) => match s.to_str()?.as_ref() {
                "min" => &mut lo,
                "max" => &mut hi,
                other => return Err(rt(format!("{what}: unknown key '{other}' (allowed: min, max)"))),
            },
            Value::Integer(1) => &mut lo,
            Value::Integer(2) => &mut hi,
            other => return Err(rt(format!("{what}: expected keys min and max, found {}", other.type_name()))),
        };
        *slot = Some(to_num(&value, what)?);
    }
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return Err(rt(format!("{what}: expected {{ min = ..., max = ... }}")));
    };
    if lo > hi {
        return Err(rt(format!("{what}: min must not be larger than max")));
    }
    Ok([lo, hi])
}

pub(crate) fn motor(v: &Value, what: &str) -> LuaResult<JointMotor> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected {{ speed = ..., force = ... }}"))) };
    for pair in t.pairs::<String, Value>() {
        let (key, _) = pair?;
        if !matches!(key.as_str(), "speed" | "force") {
            return Err(rt(format!("{what}: unknown key '{key}' (allowed: speed, force)")));
        }
    }
    let force: Value = t.get("force")?;
    let force = if force.is_nil() { 100.0 } else { non_negative(to_num(&force, what)?, what)? };
    Ok(JointMotor { speed: to_num(&t.get::<Value>("speed")?, what)?, force })
}

/// `limits = { [bone] = { swing, twist } }`: radians, starting from the default for that bone name.
fn ragdoll_limits(v: &Value, what: &str) -> LuaResult<BTreeMap<String, BallLimits>> {
    let Value::Table(by_bone) = v else { return Err(rt(format!("{what}: expected a table of bone = {{ swing, twist }}"))) };
    let mut out = BTreeMap::new();
    for pair in by_bone.pairs::<String, Value>() {
        let (bone, spec) = pair?;
        let Value::Table(spec) = spec else { return Err(rt(format!("{what}.{bone}: expected {{ swing = ..., twist = ... }}"))) };
        let mut limits = spark_core::physics::default_limits(&bone);
        for pair in spec.pairs::<String, Value>() {
            let (key, value) = pair?;
            let field = format!("{what}.{bone}.{key}");
            let angle = |value: &Value| -> LuaResult<f32> {
                let angle = to_num(value, &field)?;
                if !angle.is_finite() || !(0.0..=std::f32::consts::PI).contains(&angle) {
                    return Err(rt(format!("{field}: an angle must be between 0 and pi radians")));
                }
                Ok(angle)
            };
            match key.as_str() {
                "swing" => limits.swing = angle(&value)?,
                "twist" => limits.twist = angle(&value)?,
                other => {
                    return Err(rt(format!("{what}.{bone}: unknown key '{other}' (allowed: swing, twist)")));
                }
            }
        }
        out.insert(bone, limits);
    }
    Ok(out)
}

/// `physics.ragdoll(model, { layer, friction, bounciness, radius, collide, limits })`.
fn ragdoll(lua: &Lua, (model, opts): (Value, Option<Table>)) -> LuaResult<LuaRagdoll> {
    let model = crate::types::to_parent(&model, "ragdoll: model")?.ok_or_else(|| rt("ragdoll: expected a model spawned from a file"))?;
    let mut options = spark_core::physics::RagdollOptions::default();
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        let w = format!("ragdoll: {k}");
        match k.as_str() {
            "layer" => options.layer = to_str(&v, &w)?,
            "friction" => options.friction = non_negative(to_num(&v, &w)?, &w)?,
            "bounciness" => options.bounciness = non_negative(to_num(&v, &w)?, &w)?,
            "radius" => options.radius = positive(to_num(&v, &w)?, &w)?,
            "collide" => options.collide = to_bool(&v, &w)?,
            "limits" => options.limits = ragdoll_limits(&v, &w)?,
            _ => {
                return Err(rt(format!("ragdoll: unknown option '{k}' (allowed: layer, friction, bounciness, radius, collide, limits)")));
            }
        }
    }
    let made = with(lua, |w| spark_core::physics::spawn_ragdoll(w, model, &options).map_err(rt))?;
    Ok(LuaRagdoll(made))
}

const AXIS_NAMES: [&str; 6] = ["x", "y", "z", "rx", "ry", "rz"];

/// `{ x = "free", ry = { -1, 1 }, z = { limits = { 0, 2 }, position = 1, stiffness = 50 } }`; the others are locked.
fn axis_rules(v: &Value, what: &str, rules: &mut [AxisRule; 6]) -> LuaResult<()> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected {{ x = \"free\", ry = {{ -1, 1 }} }}"))) };
    for pair in t.pairs::<String, Value>() {
        let (name, v) = pair?;
        let at = format!("{what}.{name}");
        let i = AXIS_NAMES.iter().position(|n| *n == name);
        let i = i.ok_or_else(|| rt(format!("{what}: unknown axis '{name}' (use {})", AXIS_NAMES.join(", "))))?;
        rules[i] = axis_rule(&v, &at)?;
    }
    Ok(())
}

fn axis_rule(v: &Value, what: &str) -> LuaResult<AxisRule> {
    let simple = |v: &Value| -> LuaResult<AxisLimit> {
        Ok(match v {
            Value::String(s) if s.as_bytes() == b"free" => AxisLimit::Free,
            Value::String(s) if s.as_bytes() == b"locked" => AxisLimit::Locked,
            Value::String(_) => return Err(rt(format!("{what}: expected \"free\", \"locked\" or {{ min, max }}"))),
            v => AxisLimit::Range(ordered_limits(v, what)?),
        })
    };
    let Value::Table(t) = v else { return Ok(AxisRule { limit: simple(v)?, drive: None }) };
    if t.raw_len() > 0 || t.contains_key("min")? {
        return Ok(AxisRule { limit: simple(v)?, drive: None });
    }
    let mut limit = AxisLimit::Free;
    let mut drive = AxisDrive { position: 0.0, speed: 0.0, stiffness: 0.0, damping: 0.0, force: f32::MAX };
    let mut driven = false;
    for pair in t.pairs::<String, Value>() {
        let (key, v) = pair?;
        let at = format!("{what}.{key}");
        let number = || to_num(&v, &at);
        match key.as_str() {
            "limits" => limit = simple(&v)?,
            "position" => (drive.position, driven) = (number()?, true),
            "speed" => (drive.speed, driven) = (number()?, true),
            "stiffness" => (drive.stiffness, driven) = (non_negative(number()?, &at)?, true),
            "damping" => (drive.damping, driven) = (non_negative(number()?, &at)?, true),
            "force" => drive.force = non_negative(number()?, &at)?,
            _ => return Err(rt(format!("{what}: unknown key '{key}' (allowed: limits, position, speed, stiffness, damping, force)"))),
        }
    }
    if driven && drive.stiffness == 0.0 && drive.damping == 0.0 {
        return Err(rt(format!("{what}: a drive needs stiffness (to reach a position) or damping (to keep a speed)")));
    }
    Ok(AxisRule { limit, drive: driven.then_some(drive) })
}

/// `physics.joint(a, b, { type = "hinge", ... })`.
fn joint(lua: &Lua, (a, b, opts): (Value, Value, Option<Table>)) -> LuaResult<LuaJoint> {
    let object = |v: &Value, what: &str| -> LuaResult<ObjectId> {
        crate::types::to_parent(v, what)?.ok_or_else(|| rt(format!("{what}: expected an object")))
    };
    let (a, b) = (object(&a, "joint: first object")?, object(&b, "joint: second object")?);
    let mut kind = "fixed".to_string();
    let (mut anchor, mut axis, mut limits, mut drive) = (None, Vec3::Y, None, None);
    let (mut length, mut stiffness, mut damping, mut collide) = (None, 50.0, 2.0, false);
    let (mut multibody, mut softness) = (false, None);
    let (mut strength, mut rules, mut axis_given) = ([f32::INFINITY; 2], [AxisRule::default(); 6], false);
    let mut given: Vec<String> = Vec::new();
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        given.push(k.clone());
        let w = format!("joint: {k}");
        match k.as_str() {
            "type" => kind = to_str(&v, &w)?,
            "anchor" => anchor = Some(with(lua, |world| to_point(world, &v, &w))?),
            "axis" => {
                axis_given = true;
                axis = to_vec3(&v, &w)?;
            }
            "axes" => axis_rules(&v, &w, &mut rules)?,
            "break_force" => strength[0] = positive(to_num(&v, &w)?, &w)?,
            "break_torque" => strength[1] = positive(to_num(&v, &w)?, &w)?,
            "limits" => limits = Some(ordered_limits(&v, &w)?),
            "motor" => drive = Some(motor(&v, &w)?),
            "length" => length = Some(non_negative(to_num(&v, &w)?, &w)?),
            "stiffness" => stiffness = non_negative(to_num(&v, &w)?, &w)?,
            "damping" => damping = non_negative(to_num(&v, &w)?, &w)?,
            "collide" => collide = to_bool(&v, &w)?,
            "multibody" => multibody = to_bool(&v, &w)?,
            "softness" => softness = Some(in_range(to_num(&v, &w)?, 0.0, 1.0, &w, "")?),
            _ => {
                return Err(rt(format!(
                    "joint: unknown option '{k}' (allowed: type, anchor, axis, limits, motor, length, stiffness, damping, collide, multibody, softness, axes, break_force, break_torque)"
                )));
            }
        }
    }
    with(lua, |w| {
        let (pa, pb) = (w.scene.world_position(a), w.scene.world_position(b));
        let apart = length.unwrap_or(pa.distance(pb));
        let (kind, rope) = match kind.as_str() {
            "fixed" => (JointKind::Fixed, false),
            "hinge" => (JointKind::Hinge { limits }, false),
            "slider" => (JointKind::Slider { limits }, false),
            "ball" => (JointKind::Ball, false),
            "rope" => (JointKind::Rope { length: apart.max(0.001) }, true),
            "spring" => (JointKind::Spring { length: apart, stiffness, damping }, true),
            "axes" => (JointKind::Axes(rules), false),
            other => return Err(rt(format!("joint: unknown type '{other}' (use fixed, hinge, slider, ball, rope, spring, axes)"))),
        };
        // An option another type would use is a mistake, not something to ignore.
        let fits = |k: &str| match k {
            "axes" => matches!(kind, JointKind::Axes(_)),
            "axis" if matches!(kind, JointKind::Axes(_)) => true,
            "limits" | "axis" | "motor" => matches!(kind, JointKind::Hinge { .. } | JointKind::Slider { .. }),
            "length" => rope,
            "stiffness" | "damping" => matches!(kind, JointKind::Spring { .. }),
            _ => true,
        };
        if let Some(k) = given.iter().find(|k| !fits(k)) {
            let types = match k.as_str() {
                "length" => "a rope or a spring",
                "stiffness" | "damping" => "a spring",
                "axes" => "type = \"axes\"",
                _ => "a hinge or a slider",
            };
            return Err(rt(format!("joint: '{k}' is only for {types}, not for type = \"{}\"", kind_name(&kind))));
        }
        // Its x, y and z are those of the world unless `axis` turns x.
        let axis = if matches!(kind, JointKind::Axes(_)) && !axis_given { Vec3::X } else { axis };
        let mut j = Joint::at(w, a, b, kind, anchor.unwrap_or(pb), axis).map_err(rt)?;
        if rope && anchor.is_none() {
            // A rope or spring connects the two centers.
            j.frame_a.0 = Vec3::ZERO;
            j.frame_b.0 = Vec3::ZERO;
        }
        j.motor = drive;
        j.collide = collide;
        j.multibody = multibody;
        j.softness = softness;
        j.strength = strength;
        Ok(LuaJoint(w.physics_mut().add_joint(j)))
    })
}

/// `physics.water(spec)`: every key the volume accepts.
const WATER_KEYS: &[&str] = &["min", "max", "level", "density", "drag", "angular_drag", "flow", "waves", "look"];
/// Keys of the optional `look` table.
const LOOK_KEYS: &[&str] = &["color", "clarity", "foam", "ripples", "caustics", "mirror"];
/// Keys of the optional `waves` table.
const WAVE_KEYS: &[&str] = &["amplitude", "length", "speed", "direction"];
/// Fresh water weighs 1000 kg per cubic meter; a different density makes heavier or lighter liquids.
const WATER_DENSITY: f32 = 1000.0;
/// How fast a body is pulled towards the water flow (1/s). It covers most of the gap in about half a second.
const WATER_DRAG: f32 = 2.0;
/// How fast a spinning body slows down in water (1/s).
const WATER_ANGULAR_DRAG: f32 = 0.5;
/// Default peak height of a wave sum when `waves` is given without an amplitude (m).
const WAVE_AMPLITUDE: f32 = 0.25;
/// Default wavelength (m).
const WAVE_LENGTH: f32 = 8.0;
/// Default phase speed (m/s).
const WAVE_SPEED: f32 = 1.0;

/// `physics.water({ min, max, level, density, drag, angular_drag, flow, waves })`.
fn water(lua: &Lua, spec: Option<Table>) -> LuaResult<LuaWater> {
    let Some(t) = spec else {
        return Err(rt("physics.water: expected a table: { min = vec3(...), max = vec3(...), level = 0 }"));
    };
    let (mut min, mut max, mut level) = (None, None, None);
    let (mut density, mut drag, mut angular_drag) = (WATER_DENSITY, WATER_DRAG, WATER_ANGULAR_DRAG);
    let mut flow = Vec3::ZERO;
    let mut waves = None;
    let mut look = None;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("physics.water: {k}");
        match k.as_str() {
            "min" => min = Some(to_vec3(&v, &w)?),
            "max" => max = Some(to_vec3(&v, &w)?),
            "level" => level = Some(to_num(&v, &w)?),
            "density" => density = positive(to_num(&v, &w)?, &w)?,
            "drag" => drag = non_negative(to_num(&v, &w)?, &w)?,
            "angular_drag" => angular_drag = non_negative(to_num(&v, &w)?, &w)?,
            "flow" => flow = to_vec3(&v, &w)?,
            "waves" => waves = Some(waves_from(&v, &w)?),
            "look" => look = look_from(&v, &w)?,
            _ => {
                return Err(rt(format!(
                    "physics.water: unknown key '{k}'{} (allowed: {})",
                    names::suggestion(&k, WATER_KEYS.iter().copied()),
                    WATER_KEYS.join(", ")
                )));
            }
        }
    }
    let (Some(min), Some(max), Some(level)) = (min, max, level) else {
        return Err(rt("physics.water: min, max and level are required"));
    };
    for (axis, lo, hi) in [("x", min.x, max.x), ("y", min.y, max.y), ("z", min.z, max.z)] {
        if lo >= hi {
            return Err(rt(format!("physics.water: min.{axis} ({lo}) must be below max.{axis} ({hi}): the volume has no size")));
        }
    }
    if level < min.y || level > max.y {
        return Err(rt(format!(
            "physics.water: level {level} is outside the volume (min.y {} .. max.y {}); the surface must be between them",
            min.y, max.y
        )));
    }
    if !(level.is_finite() && min.is_finite() && max.is_finite()) {
        return Err(rt("physics.water: min, max and level must be finite numbers"));
    }
    let water = Water { min, max, level, density, drag, angular_drag, flow, waves, look, pattern: with(lua, |w| Ok(w.origin.at()))? };
    let id = with(lua, |w| Ok(w.physics_mut().add_water(water)))?;
    Ok(LuaWater(id))
}

/// The optional `look`: `true` for the default water, or a table of what differs from it.
fn look_from(v: &Value, what: &str) -> LuaResult<Option<WaterLook>> {
    let t = match v {
        Value::Nil | Value::Boolean(false) => return Ok(None),
        Value::Boolean(true) => return Ok(Some(WaterLook::default())),
        Value::Table(t) => t,
        _ => return Err(rt(format!("{what}: expected true or a table: {{ {} }}", LOOK_KEYS.join(", ")))),
    };
    let mut out = WaterLook::default();
    for pair in t.pairs::<String, Value>() {
        let (k, value) = pair?;
        let field = format!("{what}.{k}");
        match k.as_str() {
            "color" => out.color = to_color(&value, &field)?,
            "clarity" => out.clarity = positive(to_num(&value, &field)?, &field)?,
            "foam" => out.foam = non_negative(to_num(&value, &field)?, &field)?,
            "ripples" => out.ripples = non_negative(to_num(&value, &field)?, &field)?,
            "mirror" => {
                out.mirror = value.as_boolean().ok_or_else(|| rt(format!("{field}: expected true or false, got {}", value.type_name())))?
            }
            "caustics" => out.caustics = non_negative(to_num(&value, &field)?, &field)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{k}'{} (allowed: {})",
                    names::suggestion(&k, LOOK_KEYS.iter().copied()),
                    LOOK_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(Some(out))
}

/// The optional `waves = { amplitude, length, speed, direction }` sum.
fn waves_from(v: &Value, what: &str) -> LuaResult<Waves> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected a table: {{ amplitude, length, speed, direction }}")));
    };
    let mut out = Waves { amplitude: WAVE_AMPLITUDE, length: WAVE_LENGTH, speed: WAVE_SPEED, direction: Vec3::X };
    for pair in t.pairs::<String, Value>() {
        let (k, value) = pair?;
        let field = format!("{what}.{k}");
        match k.as_str() {
            "amplitude" => out.amplitude = non_negative(to_num(&value, &field)?, &field)?,
            "length" => out.length = positive(to_num(&value, &field)?, &field)?,
            "speed" => out.speed = to_num(&value, &field)?,
            "direction" => out.direction = to_vec3(&value, &field)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{k}'{} (allowed: {})",
                    names::suggestion(&k, WAVE_KEYS.iter().copied()),
                    WAVE_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(out)
}

fn water_gone() -> mlua::Error {
    rt("water: the volume is gone (remove() was called or the world was cleared)")
}

/// Handle of a water volume.
#[derive(Clone, Copy)]
pub(crate) struct LuaWater(u64);

impl UserData for LuaWater {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("alive", |lua, this| with(lua, |w| Ok(w.physics().water(this.0).is_some())));
        f.add_field_method_get("level", |lua, this| with(lua, |w| Ok(w.physics().water(this.0).ok_or_else(water_gone)?.level)));
        f.add_field_method_set("level", |lua, this, level: Num| {
            with(lua, |w| {
                w.physics_mut().water_mut(this.0).ok_or_else(water_gone)?.level = level.0;
                Ok(())
            })
        });
        f.add_field_method_get("flow", |lua, this| with(lua, |w| Ok(vv(w.physics().water(this.0).ok_or_else(water_gone)?.flow))));
        f.add_field_method_set("flow", |lua, this, v: Value| {
            let flow = to_vec3(&v, "water.flow")?;
            with(lua, |w| {
                w.physics_mut().water_mut(this.0).ok_or_else(water_gone)?.flow = flow;
                Ok(())
            })
        });
        f.add_field_method_set("look", |lua, this, v: Value| {
            let look = look_from(&v, "water.look")?;
            with(lua, |w| {
                w.physics_mut().water_mut(this.0).ok_or_else(water_gone)?.look = look;
                Ok(())
            })
        });
        // The camera is below the surface: a game dulls its sounds and starts to count the breath.
        f.add_field_method_get("camera_inside", |lua, this| {
            with(lua, |w| {
                let eye = w.scene.camera.position;
                let water = w.physics().water(this.0).ok_or_else(water_gone)?;
                let top = water.height(eye.x, eye.z, w.physics().water_time());
                Ok(eye.cmpge(water.min).all() && eye.x <= water.max.x && eye.z <= water.max.z && eye.y < top)
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // The height the mesh and gameplay should follow, waves included, at this fixed step.
        m.add_method("height", |lua, this, (x, z): (Num, Num)| {
            with(lua, |w| {
                let time = w.physics().water_time();
                w.physics().water(this.0).map(|water| water.height(x.0, z.0, time)).ok_or_else(water_gone)
            })
        });
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.physics_mut().remove_water(this.0))));
    }
}

/// Handle of a joint.
#[derive(Clone, Copy)]
pub(crate) struct LuaJoint(u64);

impl UserData for LuaJoint {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // A joint goes away with either object: dead as soon as one is destroyed, not only after the next physics step.
        f.add_field_method_get("alive", |lua, this| {
            with(lua, |w| Ok(w.physics().joint(this.0).is_some_and(|j| w.scene.contains(j.a) && w.scene.contains(j.b))))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.physics_mut().remove_joint(this.0))));
        m.add_method("set_axis", |lua, this, (name, rule): (String, Value)| {
            let i = AXIS_NAMES.iter().position(|n| *n == name);
            let i = i.ok_or_else(|| rt(format!("set_axis: unknown axis '{name}' (use {})", AXIS_NAMES.join(", "))))?;
            let rule = axis_rule(&rule, "set_axis")?;
            with(lua, |w| match w.physics_mut().joint_mut(this.0).map(|j| &mut j.kind) {
                Some(JointKind::Axes(rules)) => {
                    rules[i] = rule;
                    Ok(())
                }
                Some(_) => Err(rt("set_axis: only a joint with type = \"axes\" has them")),
                None => Err(rt("set_axis: the joint is gone")),
            })
        });
        m.add_method("set_motor", |lua, this, (speed, force): (Option<Num>, ONum)| {
            let force = force.0.map(|f| non_negative(f, "set_motor: force")).transpose()?;
            with(lua, |w| {
                let j = w.physics_mut().joint_mut(this.0).ok_or_else(|| rt("set_motor: the joint is gone"))?;
                if !matches!(j.kind, JointKind::Hinge { .. } | JointKind::Slider { .. }) {
                    return Err(rt("set_motor: only a hinge or a slider has a motor"));
                }
                j.motor = speed.map(|s| JointMotor { speed: s.0, force: force.unwrap_or(100.0) });
                Ok(())
            })
        });
    }
}

/// The ragdoll returned by `physics.ragdoll`: its bodies and joints, plus drive / recovery.
#[derive(Clone)]
pub(crate) struct LuaRagdoll(spark_core::physics::Ragdoll);

impl UserData for LuaRagdoll {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("root", |_lua, this| Ok(Obj(this.0.root)));
        // Only what the ragdoll still simulates: `recover` removes the physics bodies and joints, while the bone
        // objects stay under the model (they are the rig, not the ragdoll).
        f.add_field_method_get("bodies", |lua, this| {
            with(lua, |w| {
                let table = lua.create_table()?;
                let mut n = 0;
                for &body in &this.0.bodies {
                    if w.scene.get(body).and_then(|o| o.body.as_ref()).is_some() {
                        n += 1;
                        table.set(n, Obj(body))?;
                    }
                }
                Ok(table)
            })
        });
        f.add_field_method_get("joints", |lua, this| {
            with(lua, |w| {
                let table = lua.create_table()?;
                let mut n = 0;
                for &joint in &this.0.joints {
                    if w.physics().joint(joint).is_some() {
                        n += 1;
                        table.set(n, lua.create_userdata(LuaJoint(joint))?)?;
                    }
                }
                Ok(table)
            })
        });
        f.add_field_method_get("settled", |lua, this| with(lua, |w| Ok(this.0.settled(w))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // 0 = limp, 1 = full torque: power the bones toward the animation pose.
        m.add_method("drive", |lua, this, strength: Num| with(lua, |w| this.0.drive(w, strength.0).map_err(rt)));
        // Remove the bodies and blend back to the animation pose over `seconds`.
        m.add_method("recover", |lua, this, seconds: Num| with(lua, |w| this.0.recover(w, seconds.0).map_err(rt)));
    }
}

/// `max` of a query: 1000 when missing, otherwise a finite number of 0 or more.
pub(crate) fn max_distance(max: ONum, what: &str) -> LuaResult<f32> {
    max.0.map_or(Ok(1000.0), |m| non_negative(m, &format!("{what}: max")))
}

fn kind_name(k: &JointKind) -> &'static str {
    match k {
        JointKind::Fixed => "fixed",
        JointKind::Hinge { .. } => "hinge",
        JointKind::Slider { .. } => "slider",
        JointKind::Ball => "ball",
        JointKind::Cone { .. } => "cone",
        JointKind::Rope { .. } => "rope",
        JointKind::Spring { .. } => "spring",
        JointKind::Axes(_) => "axes",
    }
}

fn raycast(lua: &Lua, (origin, dir, max, opts): (Value, Value, ONum, Option<Table>)) -> LuaResult<Value> {
    let max = max_distance(max, "raycast")?;
    let opts = query_options(opts, &[], "raycast")?;
    let hit = with(lua, |w| {
        check_layers(w, &opts, "raycast")?;
        let o = to_point(w, &origin, "raycast origin")?;
        let d = to_vec3(&dir, "raycast direction")?;
        spark_core::physics::sync(w).map_err(|e| rt(format!("physics: {e}")))?;
        Ok(w.physics().raycast_with(o, d, max, &opts))
    })?;
    hit.map_or(Ok(Value::Nil), |h| hit_table(lua, h).map(Value::Table))
}

/// `physics.surface(name)` reads a surface, `physics.surface(name, { friction = 0.1, ... })` makes or changes one.
fn surface(lua: &Lua, (name, spec): (String, Option<Table>)) -> LuaResult<Value> {
    if let Some(t) = spec {
        let mut made = with(lua, |w| Ok(w.physics().surfaces.get(&name).cloned()))?.unwrap_or_default();
        for pair in t.pairs::<String, Value>() {
            let (key, value) = pair?;
            let at = format!("physics.surface: {key}");
            made.set(&key, crate::object_scripts::lua_to_prop(&value, &at, 0)?).map_err(|e| rt(format!("physics.surface: {e}")))?;
        }
        with(lua, |w| {
            let physics = w.physics_mut();
            physics.surfaces.insert(&name, made).map_err(|e| rt(format!("physics.surface: {e}")))?;
            physics.touch();
            Ok(())
        })?;
    }
    let Some(found) = with(lua, |w| Ok(w.physics().surfaces.get(&name).cloned()))? else { return Ok(Value::Nil) };
    let out = lua.create_table()?;
    for (key, value) in &found.data {
        out.set(key.as_str(), crate::object_scripts::prop_to_lua(lua, value)?)?;
    }
    out.set("friction", found.friction)?;
    out.set("bounciness", found.bounciness)?;
    out.set("density", found.density)?;
    Ok(Value::Table(out))
}

/// `pick(origin, dir, max?, {ignore = obj})`: ray vs rendered triangles (no colliders needed).
fn pick(lua: &Lua, (origin, dir, max, opts): (Value, Value, ONum, Option<Table>)) -> LuaResult<Value> {
    let max = max_distance(max, "pick")?;
    let ignore = match &opts {
        Some(t) => {
            for pair in t.pairs::<String, Value>() {
                let (key, _) = pair?;
                if key != "ignore" {
                    return Err(rt(format!("pick: unknown option '{key}' (allowed: ignore)")));
                }
            }
            crate::types::to_parent(&t.get::<Value>("ignore")?, "pick ignore")?
        }
        None => None,
    };
    let hit = with(lua, |w| {
        let o = to_point(w, &origin, "pick origin")?;
        let d = to_vec3(&dir, "pick direction")?;
        Ok(w.pick(o, d, max, ignore))
    })?;
    let Some(hit) = hit else { return Ok(Value::Nil) };
    let t = lua.create_table()?;
    t.set("object", Obj(hit.object))?;
    t.set("point", vv(hit.point))?;
    t.set("normal", vv(hit.normal))?;
    t.set("distance", hit.distance)?;
    Ok(Value::Table(t))
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set("physics", lua.create_userdata(PhysicsRef)?)?;
    g.set("pick", lua.create_function(pick)?)?;
    g.set("raycast", lua.create_function(raycast)?)?;
    Ok(())
}

/// Delivers collision events of the last physics steps:
/// `obj:on("collision", fn(other, info))`, `"collision_end"`, and global `on("collision", fn(a, b, info))`.
pub(crate) fn dispatch_collisions(lua: &Lua) -> LuaResult<()> {
    let (spatial, planar) = with(lua, |w| {
        let a = if w.physics().has_backend() { w.physics_mut().take_events() } else { Vec::new() };
        let b = if w.physics2d().has_backend() { w.physics2d_mut().take_events() } else { Vec::new() };
        Ok((a, b))
    })?;
    if spatial.is_empty() && planar.is_empty() {
        return Ok(());
    }
    let rtc = runtime::runtime(lua)?;
    for (c, is_2d) in spatial.into_iter().map(|c| (c, false)).chain(planar.into_iter().map(|c| (c, true))) {
        // The entire step is drained before any Lua runs. A pickup can destroy itself, or a
        // checkpoint can replace the whole level, during this pair or any earlier pair.
        let live = || with(lua, |w| Ok(w.scene.contains(c.a) && w.scene.contains(c.b)));
        let name = match (is_2d, c.started) {
            (false, true) => "collision",
            (false, false) => "collision_end",
            (true, true) => "collision2d",
            (true, false) => "collision2d_end",
        };
        let info = lua.create_table()?;
        info.set("sensor", c.sensor)?;
        info.set("speed", c.speed)?;
        let listeners = |n: &str| rtc.borrow().bus.listener_count(n) > 0;
        for (me, other) in [(c.a, c.b), (c.b, c.a)] {
            let ev = object_event(name, me);
            if listeners(&ev) {
                let args = MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(Obj(other))?), Value::Table(info.clone())]);
                runtime::emit_while(lua, &ev, args, live)?;
            }
            // Per-object scripts get one `on_collision` for a start, 2D and 3D alike: a door that works in 3D must
            // not be dead in a 2D game. The event names stay split, because a script can listen to both worlds.
            if c.started && live()? {
                crate::object_scripts::on_collision(lua, me, other, &info)?;
            }
        }
        if listeners(name) {
            let args = MultiValue::from_vec(vec![
                Value::UserData(lua.create_userdata(Obj(c.a))?),
                Value::UserData(lua.create_userdata(Obj(c.b))?),
                Value::Table(info),
            ]);
            runtime::emit_while(lua, name, args, live)?;
        }
    }
    Ok(())
}

/// Tells the scripts about joints that broke: `obj:on("joint_broken", fn(other, force))` for both objects and the global
/// `on("joint_broken", fn(a, b, force))`.
pub(crate) fn dispatch_breaks(lua: &Lua) -> LuaResult<()> {
    for b in with(lua, |w| Ok(w.physics_mut().take_breaks()))? {
        let live = || with(lua, |w| Ok(w.scene.contains(b.a) && w.scene.contains(b.b)));
        let object = |id| LuaResult::Ok(Value::UserData(lua.create_userdata(Obj(id))?));
        let force = Value::Number(f64::from(b.force));
        for (me, other) in [(b.a, b.b), (b.b, b.a)] {
            let args = MultiValue::from_vec(vec![object(other)?, force.clone()]);
            runtime::emit_while(lua, &object_event("joint_broken", me), args, live)?;
        }
        runtime::emit_while(lua, "joint_broken", MultiValue::from_vec(vec![object(b.a)?, object(b.b)?, force]), live)?;
    }
    Ok(())
}

/// Delivers the water events of the last physics steps: `obj:on("water_enter", fn(water))`,
/// `"water_exit"`, and global `on("water_enter", fn(obj, water))`.
pub(crate) fn dispatch_water(lua: &Lua) -> LuaResult<()> {
    let events = with(lua, |w| Ok(w.physics_mut().take_water_events()))?;
    if events.is_empty() {
        return Ok(());
    }
    let rtc = runtime::runtime(lua)?;
    for event in events {
        // Collisions run first. A pickup may be gone, or a previous water handler may
        // have removed it or drained the pond. A live body still exits a removed volume.
        let live = || with(lua, |w| Ok(w.scene.contains(event.object) && (!event.entered || w.physics().water(event.water).is_some())));
        let name = if event.entered { "water_enter" } else { "water_exit" };
        let handle = Value::UserData(lua.create_userdata(LuaWater(event.water))?);
        let local_event = object_event(name, event.object);
        if rtc.borrow().bus.listener_count(&local_event) > 0 {
            runtime::emit_while(lua, &local_event, MultiValue::from_vec(vec![handle.clone()]), live)?;
        }
        if rtc.borrow().bus.listener_count(name) > 0 {
            let args = MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(Obj(event.object))?), handle]);
            runtime::emit_while(lua, name, args, live)?;
        }
    }
    Ok(())
}
