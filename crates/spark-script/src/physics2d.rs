//! Luau's independent XY physics world. XY values use Luau vectors with Z = 0 on output.

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::physics2d::{self, Body2d, CharacterConfig2d, ColliderPart2d, Hit2d, Joint2d, Outline2d, Shape2d};
use spark_core::{BodyKind, JointKind, JointMotor, ObjectId, QueryOptions, Vec2, World};

use crate::convert::*;
use crate::physics::{kind_of, max_distance, motor, ordered_limits, query_options};
use crate::types::{Obj, to_parent};

/// Keys `add_body2d` / `spawn(..., { body2d = {...} })` accept; the same list `Body2dSpec` declares.
pub(crate) const BODY2D_KEYS: &[&str] = &[
    "type",
    "shape",
    "size",
    "radius",
    "height",
    "points",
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
    "velocity",
    "angular_velocity",
];
/// Keys of one entry in a 2D `colliders` array; the same list `ColliderPart2d` declares.
pub(crate) const PART2D_KEYS: &[&str] = &["shape", "size", "radius", "height", "points", "position", "rotation"];

pub(crate) fn xy(v: &Value, what: &str) -> LuaResult<Vec2> {
    Ok(to_vec3(v, what)?.truncate())
}

fn point(w: &World, v: &Value, what: &str) -> LuaResult<Vec2> {
    Ok(to_point(w, v, what)?.truncate())
}

fn direction(v: &Value, what: &str) -> LuaResult<Vec2> {
    let d = xy(v, what)?.normalize_or_zero();
    if d == Vec2::ZERO { Err(rt(format!("{what}: expected a nonzero XY direction"))) } else { Ok(d) }
}

#[derive(Default)]
struct ShapeSpec {
    name: Option<String>,
    size: Option<Vec2>,
    radius: Option<f32>,
    height: Option<f32>,
    points: Option<Outline2d>,
}

impl ShapeSpec {
    fn read(&mut self, k: &str, v: &Value, what: &str) -> LuaResult<bool> {
        match k {
            "shape" => self.name = Some(to_str(v, what)?),
            "size" => self.size = Some(xy(v, what)?),
            "radius" => self.radius = Some(to_num(v, what)?),
            "height" => self.height = Some(to_num(v, what)?),
            "points" => {
                let Value::Table(list) = v else { return Err(rt(format!("{what}: expected a list of points"))) };
                let points =
                    list.sequence_values::<Value>().map(|p| crate::convert::to_vec2(&p?, what)).collect::<LuaResult<Vec<Vec2>>>()?;
                self.points = Some(Outline2d::new(&points).map_err(|e| rt(format!("{what}: {e}")))?);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn finish(self, what: &str) -> LuaResult<Shape2d> {
        let name = self.name.as_deref().unwrap_or("box");
        let radius = self.radius.unwrap_or(0.5);
        let shape = match name {
            "box" => Shape2d::Box { size: self.size.unwrap_or(Vec2::ONE) },
            "circle" => Shape2d::Circle { radius },
            "capsule" => Shape2d::Capsule { radius, height: self.height.unwrap_or(2.0) },
            "polygon" => Shape2d::Polygon { points: self.points.ok_or_else(|| rt(format!("{what}: a polygon needs points")))? },
            _ => return Err(rt(format!("{what}: unknown shape '{name}' (use box, circle, capsule or polygon)"))),
        };
        if let Some(wrong) = [
            ("size", self.size.is_some(), name == "box"),
            ("radius", self.radius.is_some(), matches!(name, "circle" | "capsule")),
            ("height", self.height.is_some(), name == "capsule"),
            ("points", self.points.is_some(), name == "polygon"),
        ]
        .into_iter()
        .find(|&(_, given, allowed)| given && !allowed)
        {
            return Err(rt(format!("{what}: '{}' does not apply to shape '{name}'", wrong.0)));
        }
        shape.validate().map_err(|e| rt(format!("{what}: {e}")))?;
        Ok(shape)
    }
}

fn collider_parts(v: &Value, what: &str) -> LuaResult<Vec<ColliderPart2d>> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected an array of collider parts"))) };
    let mut parts = vec![None; t.raw_len()];
    for pair in t.pairs::<Value, Value>() {
        let (i, part) = pair?;
        let Value::Integer(i) = i else { return Err(rt(format!("{what}: expected consecutive integer keys starting at 1"))) };
        let Some(slot) = usize::try_from(i).ok().and_then(|i| i.checked_sub(1)).and_then(|i| parts.get_mut(i)) else {
            return Err(rt(format!("{what}: expected consecutive integer keys starting at 1")));
        };
        let at = format!("{what}[{i}]");
        let Value::Table(part) = part else { return Err(rt(format!("{at}: expected a collider table"))) };
        let mut out = ColliderPart2d::default();
        let mut shape = ShapeSpec::default();
        for pair in part.pairs::<String, Value>() {
            let (k, v) = pair?;
            let field = format!("{at}.{k}");
            match k.as_str() {
                "position" => out.position = xy(&v, &field)?,
                "rotation" => out.rotation = to_num(&v, &field)?,
                _ if shape.read(&k, &v, &field)? => {}
                _ => return Err(rt(format!("{at}: unknown key '{k}' (allowed: {})", PART2D_KEYS.join(", ")))),
            }
        }
        out.shape = shape.finish(&at)?;
        *slot = Some(out);
    }
    parts.into_iter().collect::<Option<_>>().ok_or_else(|| rt(format!("{what}: collider array has a gap")))
}

pub(crate) fn to_body(v: &Value, what: &str) -> LuaResult<Body2d> {
    let t = match v {
        Value::Boolean(true) => return Ok(Body2d::default()),
        Value::String(_) => return Ok(Body2d::new(kind_of(v, what)?)),
        Value::Table(t) => t,
        _ => return Err(rt(format!("{what}: expected dynamic, static, kinematic or a body table, got {}", v.type_name()))),
    };
    let mut b = Body2d::default();
    let mut shape = ShapeSpec::default();
    let mut has_velocity = false;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let field = format!("{what}.{k}");
        match k.as_str() {
            "type" => b.kind = kind_of(&v, &field)?,
            "colliders" => b.colliders = collider_parts(&v, &field)?,
            "mass" => b.mass = Some(positive(to_num(&v, &field)?, &field)?),
            "friction" => b.friction = non_negative(to_num(&v, &field)?, &field)?,
            "bounciness" => b.bounciness = in_range(to_num(&v, &field)?, 0.0, 1.0, &field, "")?,
            "layer" => b.layer = to_str(&v, &field)?,
            "sensor" => b.sensor = to_bool(&v, &field)?,
            "lock_rotation" => b.lock_rotation = to_bool(&v, &field)?,
            "gravity_scale" => b.gravity_scale = to_num(&v, &field)?,
            "damping" => b.linear_damping = non_negative(to_num(&v, &field)?, &field)?,
            "angular_damping" => b.angular_damping = non_negative(to_num(&v, &field)?, &field)?,
            "ccd" => b.ccd = to_bool(&v, &field)?,
            "solver_iterations" => b.solver_iterations = to_iterations(&v, &field)?,
            "velocity" => {
                b.velocity = xy(&v, &field)?;
                has_velocity = true;
            }
            "angular_velocity" => {
                b.angular_velocity = to_num(&v, &field)?;
                has_velocity = true;
            }
            _ if shape.read(&k, &v, &field)? => {}
            _ => {
                return Err(rt(format!("{what}: unknown key '{k}' (allowed: {})", BODY2D_KEYS.join(", "))));
            }
        }
    }
    if b.kind != BodyKind::Dynamic && has_velocity {
        return Err(rt(format!("{what}: only dynamic 2D bodies accept velocity; change the object's position or rotation instead")));
    }
    b.shape = shape.finish(what)?;
    Ok(b)
}

pub(crate) fn place_body(w: &mut World, id: ObjectId, body: Option<Body2d>, what: &str) -> LuaResult<()> {
    let o = w.scene.get(id).ok_or_else(dead)?;
    if let Some(b) = &body {
        if o.body.is_some() {
            return Err(rt(format!("{what}: remove the 3D body before adding a 2D body")));
        }
        physics2d::check_new_layers(w, &[&b.layer]).map_err(|e| rt(format!("{what}: {e}")))?;
        w.physics2d_mut().claim_layers(&[&b.layer]);
    }
    w.scene[id].body2d = body;
    Ok(())
}

fn dynamic<'w>(w: &'w mut World, id: ObjectId, what: &str) -> LuaResult<&'w mut Body2d> {
    let b = w.scene.get_mut(id).ok_or_else(dead)?.body2d.as_mut().ok_or_else(|| rt(format!("{what}: object has no 2D body")))?;
    if b.kind != BodyKind::Dynamic {
        return Err(rt(format!("{what}: requires a dynamic 2D body")));
    }
    Ok(b)
}

pub(crate) fn add_object_fields<F: UserDataFields<Obj>>(f: &mut F) {
    f.add_field_method_get("body2d", |lua, this| crate::types::read(lua, this.0, |_, o| o.body2d.as_ref().map(|b| b.kind.name())));
    f.add_field_method_set("body2d", |lua, this, v: Value| {
        let b = if v.is_nil() || v == Value::Boolean(false) { None } else { Some(to_body(&v, "obj.body2d")?) };
        with(lua, |w| place_body(w, this.0, b, "obj.body2d"))
    });
    f.add_field_method_get("velocity2d", |lua, this| {
        crate::types::read(lua, this.0, |_, o| o.body2d.as_ref().map(|b| vv(b.velocity.extend(0.0))))
    });
    f.add_field_method_set("velocity2d", |lua, this, v: Value| {
        let velocity = xy(&v, "obj.velocity2d")?;
        with(lua, |w| {
            dynamic(w, this.0, "obj.velocity2d")?.velocity = velocity;
            Ok(())
        })
    });
    f.add_field_method_get("angular_velocity2d", |lua, this| {
        crate::types::read(lua, this.0, |_, o| o.body2d.as_ref().map(|b| b.angular_velocity))
    });
    f.add_field_method_set("angular_velocity2d", |lua, this, Num(velocity): Num| {
        with(lua, |w| {
            dynamic(w, this.0, "obj.angular_velocity2d")?.angular_velocity = velocity;
            Ok(())
        })
    });
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("add_body2d", |lua, this, spec: Option<Value>| {
        let b = spec.map_or_else(|| Ok(Body2d::default()), |v| to_body(&v, "add_body2d"))?;
        with(lua, |w| place_body(w, this.0, Some(b), "add_body2d"))
    });
    m.add_method("remove_body2d", |lua, this, ()| with(lua, |w| place_body(w, this.0, None, "remove_body2d")));
    m.add_method("impulse2d", |lua, this, v: Value| {
        let v = xy(&v, "impulse2d")?;
        with(lua, |w| {
            dynamic(w, this.0, "impulse2d")?.impulse += v;
            Ok(())
        })
    });
    m.add_method("force2d", |lua, this, v: Value| {
        let v = xy(&v, "force2d")?;
        with(lua, |w| {
            dynamic(w, this.0, "force2d")?.force += v;
            Ok(())
        })
    });
    m.add_method("torque2d", |lua, this, Num(v): Num| {
        with(lua, |w| {
            dynamic(w, this.0, "torque2d")?.torque_impulse += v;
            Ok(())
        })
    });
    m.add_method("move2d", move_character);
}

fn move_character(lua: &Lua, o: &Obj, (v, opts): (Value, Option<Table>)) -> LuaResult<(mlua::Vector, bool)> {
    let delta = xy(&v, "move2d: translation")?;
    let mut c = CharacterConfig2d::default();
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        let what = format!("move2d: {k}");
        match k.as_str() {
            "up" => c.up = direction(&v, &what)?,
            "step_height" => c.step_height = non_negative(to_num(&v, &what)?, &what)?,
            "step_width" => c.step_width = positive(to_num(&v, &what)?, &what)?,
            "snap" => c.snap = non_negative(to_num(&v, &what)?, &what)?,
            "max_slope" => c.max_slope = in_range(to_num(&v, &what)?, 0.0, std::f32::consts::FRAC_PI_2, &what, " radians")?,
            "slide_slope" => c.slide_slope = in_range(to_num(&v, &what)?, 0.0, std::f32::consts::FRAC_PI_2, &what, " radians")?,
            "include_dynamic" => c.include_dynamic = to_bool(&v, &what)?,
            "slide" => c.slide = to_bool(&v, &what)?,
            _ => {
                return Err(rt(format!(
                    "move2d: unknown option '{k}' (allowed: up, step_height, step_width, snap, max_slope, slide_slope, include_dynamic, slide)"
                )));
            }
        }
    }
    with(lua, |w| {
        let b = w.scene.get(o.0).ok_or_else(dead)?.body2d.as_ref();
        if !b.is_some_and(|b| b.kind == BodyKind::Kinematic && !b.sensor) {
            return Err(rt("move2d: requires a solid kinematic 2D body"));
        }
        physics2d::sync(w).map_err(|e| rt(format!("physics2d: {e}")))?;
        let at = physics2d::world_pose(&w.scene, o.0);
        let m = w
            .physics2d()
            .move_character(o.0, at, delta, w.time.fixed_dt, &c)
            .ok_or_else(|| rt("move2d: no valid 2D body in the backend"))?;
        if !physics2d::set_world_pose(&mut w.scene, o.0, at.0 + m.translation, at.1) {
            return Err(rt("move2d: the parent transform is singular"));
        }
        Ok((vv(m.translation.extend(0.0)), m.grounded))
    })
}

fn query_shape(v: &Value, what: &str) -> LuaResult<Shape2d> {
    let mut shape = ShapeSpec::default();
    match v {
        Value::Number(_) | Value::Integer(_) => {
            shape.name = Some("circle".into());
            shape.radius = Some(to_num(v, what)?);
        }
        Value::Vector(_) => shape.size = Some(xy(v, what)?),
        Value::Table(t) => {
            for pair in t.pairs::<String, Value>() {
                let (k, v) = pair?;
                if !shape.read(&k, &v, &format!("{what}.{k}"))? {
                    return Err(rt(format!("{what}: unknown key '{k}' (allowed: shape, size, radius, height, points)")));
                }
            }
        }
        _ => return Err(rt(format!("{what}: expected a circle radius, box vector or shape table"))),
    }
    shape.finish(what)
}

fn query<T>(lua: &Lua, what: &str, opts: &QueryOptions, f: impl FnOnce(&World) -> LuaResult<T>) -> LuaResult<T> {
    with(lua, |w| {
        physics2d::check_query_layers(w, &opts.layers).map_err(|e| rt(format!("{what}: {e}")))?;
        physics2d::sync(w).map_err(|e| rt(format!("physics2d: {e}")))?;
        f(w)
    })
}

fn hit_table(lua: &Lua, hit: Hit2d) -> LuaResult<Table> {
    let t = lua.create_table()?;
    t.set("object", Obj(hit.object))?;
    t.set("point", vv(hit.point.extend(0.0)))?;
    t.set("normal", vv(hit.normal.extend(0.0)))?;
    t.set("distance", hit.distance)?;
    Ok(t)
}

fn query_pose(opts: Option<Table>, what: &str) -> LuaResult<(QueryOptions, f32)> {
    let q = query_options(opts.clone(), &["rotation"], what)?;
    let rotation: ONum = opts.as_ref().map_or(Ok(ONum(None)), |o| o.get("rotation"))?;
    Ok((q, rotation.0.unwrap_or(0.0)))
}

type RayArgs = (Value, Value, ONum, Option<Table>);

fn ray(lua: &Lua, (at, dir, max, opts): RayArgs, all: bool) -> LuaResult<Value> {
    let what = if all { "physics2d.raycast_all" } else { "physics2d.raycast" };
    let d = direction(&dir, what)?;
    let max = max_distance(max, what)?;
    let opts = query_options(opts, &[], what)?;
    if all {
        let hits = query(lua, what, &opts, |w| Ok(w.physics2d().raycast_all(point(w, &at, what)?, d, max, &opts)))?;
        let tables = hits.into_iter().map(|h| hit_table(lua, h)).collect::<LuaResult<Vec<_>>>()?;
        lua.create_sequence_from(tables).map(Value::Table)
    } else {
        let hit = query(lua, what, &opts, |w| Ok(w.physics2d().raycast(point(w, &at, what)?, d, max, &opts)))?;
        hit.map_or(Ok(Value::Nil), |h| hit_table(lua, h).map(Value::Table))
    }
}

struct PhysicsRef;

impl UserData for PhysicsRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("gravity", |lua, _| with(lua, |w| Ok(vv(w.physics2d().gravity.extend(0.0)))));
        f.add_field_method_set("gravity", |lua, _, v: Value| {
            let gravity = xy(&v, "physics2d.gravity")?;
            with(lua, |w| {
                w.physics2d_mut().gravity = gravity;
                Ok(())
            })
        });
        f.add_field_method_get("enabled", |lua, _| with(lua, |w| Ok(w.physics2d().enabled)));
        f.add_field_method_set("enabled", |lua, _, on: bool| {
            with(lua, |w| {
                w.physics2d_mut().enabled = on;
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_function("layers_collide", |lua, (a, b, on): (String, String, Option<bool>)| {
            with(lua, |w| {
                if let Some(on) = on {
                    physics2d::check_new_layers(w, &[&a, &b]).map_err(|e| rt(format!("physics2d.layers_collide: {e}")))?;
                    w.physics2d_mut().claim_layers(&[&a, &b]);
                    w.physics2d_mut().set_layers_collide(&a, &b, on);
                }
                Ok(w.physics2d().layers_collide(&a, &b))
            })
        });
        m.add_function("raycast", |lua, args: RayArgs| ray(lua, args, false));
        m.add_function("raycast_all", |lua, args: RayArgs| ray(lua, args, true));
        m.add_function("overlap", |lua, (shape, at, opts): (Value, Value, Option<Table>)| {
            let what = "physics2d.overlap";
            let shape = query_shape(&shape, what)?;
            let (opts, rotation) = query_pose(opts, what)?;
            let ids = query(lua, what, &opts, |w| Ok(w.physics2d().overlap(shape, point(w, &at, what)?, rotation, &opts)))?;
            lua.create_sequence_from(ids.into_iter().map(Obj))
        });
        m.add_function("sweep", |lua, (shape, at, dir, max, opts): (Value, Value, Value, ONum, Option<Table>)| {
            let what = "physics2d.sweep";
            let shape = query_shape(&shape, what)?;
            let dir = direction(&dir, what)?;
            let max = max_distance(max, what)?;
            let (opts, rotation) = query_pose(opts, what)?;
            let hit = query(lua, what, &opts, |w| Ok(w.physics2d().sweep(shape, point(w, &at, what)?, rotation, dir, max, &opts)))?;
            hit.map_or(Ok(Value::Nil), |h| hit_table(lua, h).map(Value::Table))
        });
        m.add_function("joint", joint);
    }
}

#[derive(Clone, Copy)]
struct LuaJoint2d(u64);

impl UserData for LuaJoint2d {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("alive", |lua, this| {
            with(lua, |w| {
                Ok(w.physics2d()
                    .joint(this.0)
                    .is_some_and(|j| [j.a, j.b].iter().all(|id| w.scene.get(*id).is_some_and(|o| o.body2d.is_some()))))
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.physics2d_mut().remove_joint(this.0))));
        m.add_method("set_motor", |lua, this, (speed, ONum(force)): (Option<Num>, ONum)| {
            let force = non_negative(force.unwrap_or(100.0), "set_motor: force")?;
            with(lua, |w| {
                let j = w.physics2d_mut().joint_mut(this.0).ok_or_else(|| rt("set_motor: the 2D joint is gone"))?;
                if !matches!(j.kind, JointKind::Hinge { .. } | JointKind::Slider { .. }) {
                    return Err(rt("set_motor: only a 2D hinge or slider has a motor"));
                }
                j.motor = speed.map(|s| JointMotor { speed: s.0, force });
                Ok(())
            })
        });
    }
}

fn joint(lua: &Lua, (a, b, opts): (Value, Value, Option<Table>)) -> LuaResult<LuaJoint2d> {
    let object = |v: &Value| to_parent(v, "physics2d.joint")?.ok_or_else(|| rt("physics2d.joint: expected two objects"));
    let (a, b) = (object(&a)?, object(&b)?);
    let mut name = "fixed".to_string();
    let (mut anchor, mut axis, mut limits, mut drive) = (None, None, None, None);
    let (mut length, mut stiffness, mut damping, mut collide) = (None, None, None, false);
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        let what = format!("physics2d.joint: {k}");
        match k.as_str() {
            "type" => name = to_str(&v, &what)?,
            "anchor" => anchor = Some(with(lua, |w| point(w, &v, &what))?),
            "axis" => axis = Some(direction(&v, &what)?),
            "limits" => limits = Some(ordered_limits(&v, &what)?),
            "motor" => drive = Some(motor(&v, &what)?),
            "length" => length = Some(non_negative(to_num(&v, &what)?, &what)?),
            "stiffness" => stiffness = Some(non_negative(to_num(&v, &what)?, &what)?),
            "damping" => damping = Some(non_negative(to_num(&v, &what)?, &what)?),
            "collide" => collide = to_bool(&v, &what)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown option (allowed: type, anchor, axis, limits, motor, length, stiffness, damping, collide)"
                )));
            }
        }
    }
    for (given, fits, field) in [
        (axis.is_some(), name == "slider", "axis"),
        (limits.is_some(), matches!(name.as_str(), "slider" | "hinge"), "limits"),
        (drive.is_some(), matches!(name.as_str(), "slider" | "hinge"), "motor"),
        (length.is_some(), matches!(name.as_str(), "rope" | "spring"), "length"),
        (stiffness.is_some(), name == "spring", "stiffness"),
        (damping.is_some(), name == "spring", "damping"),
    ] {
        if given && !fits {
            return Err(rt(format!("physics2d.joint: '{field}' does not apply to '{name}'")));
        }
    }
    with(lua, |w| {
        let position = |id| w.scene.get(id).map(|_| w.scene.world_position(id).truncate()).ok_or_else(dead);
        let (pa, pb) = (position(a)?, position(b)?);
        let length = length.unwrap_or_else(|| pa.distance(pb));
        let kind = match name.as_str() {
            "fixed" => JointKind::Fixed,
            "hinge" => JointKind::Hinge { limits },
            "slider" => JointKind::Slider { limits },
            "rope" => JointKind::Rope { length: length.max(0.001) },
            "spring" => JointKind::Spring { length, stiffness: stiffness.unwrap_or(50.0), damping: damping.unwrap_or(2.0) },
            _ => return Err(rt(format!("physics2d.joint: unknown type '{name}' (use fixed, hinge, slider, rope or spring)"))),
        };
        let mut j = Joint2d::at(w, a, b, kind, anchor.unwrap_or(pb), axis.unwrap_or(Vec2::X)).map_err(rt)?;
        if anchor.is_none() && matches!(kind, JointKind::Rope { .. } | JointKind::Spring { .. }) {
            j.frame_a.0 = Vec2::ZERO;
            j.frame_b.0 = Vec2::ZERO;
        }
        j.collide = collide;
        j.motor = drive;
        Ok(LuaJoint2d(w.physics2d_mut().add_joint(j)))
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set("physics2d", lua.create_userdata(PhysicsRef)?)
}
