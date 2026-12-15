//! `obj:trail({ ... })`, `trail.attach`, `line.create`: the ribbon and polyline handles.
//!
//! A trail is a component of the object it follows: the handle reads and writes that component, so a scene save keeps
//! the look. A line is a standalone polyline with its own handle. Both are drawn by the engine as camera-facing (or
//! ground-aligned) ribbons.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::trail::{self, LineSpec, MAX_LINE_POINTS, TrailAlign, TrailSpec};
use spark_core::{ObjectId, TextureId, Vec3};

use crate::convert::*;
use crate::names;
use crate::types::{LuaColor, LuaTexture, Obj};

/// Every key `trail.attach` / `obj:trail` accepts.
const TRAIL_KEYS: &[&str] = &["length_seconds", "width", "width_end", "color", "color_end", "texture", "min_distance", "align"];
/// Every key `line.create` accepts.
const LINE_KEYS: &[&str] = &["width", "color", "loop", "texture", "camera_facing"];
/// A closed polyline repeats its first point to close the ribbon, so it fills one fewer pair than an open one.
const MAX_CLOSED_LINE_POINTS: usize = MAX_LINE_POINTS - 1;

fn check_line_points(count: usize, closed: bool, what: &str) -> LuaResult<()> {
    if closed && count > MAX_CLOSED_LINE_POINTS {
        return Err(rt(format!("{what}: a loop uses at most {MAX_CLOSED_LINE_POINTS} points, got {count}")));
    }
    Ok(())
}

pub(crate) fn object(v: &Value, what: &str) -> LuaResult<ObjectId> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        return Ok(o.0);
    }
    Err(rt(format!("{what}: expected an object, got {}", v.type_name())))
}

fn stale() -> mlua::Error {
    rt("the object has no trail (add one with obj:trail({ ... }) or trail.attach(obj, { ... }))")
}

fn parse_trail(w: &mut spark_core::World, t: &Table, what: &str) -> LuaResult<TrailSpec> {
    let mut spec = TrailSpec::default();
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "length_seconds" => spec.length_seconds = positive(to_num(&value, &at)?, &at)?,
            "width" => spec.width = non_negative(to_num(&value, &at)?, &at)?,
            "width_end" => spec.width_end = non_negative(to_num(&value, &at)?, &at)?,
            "color" => spec.color = to_color(&value, &at)?,
            "color_end" => spec.color_end = to_color(&value, &at)?,
            "texture" => {
                spec.texture = if value.is_nil() { None } else { Some(crate::draw::texture_of(w, &value, &at)?) };
            }
            "min_distance" => spec.min_distance = non_negative(to_num(&value, &at)?, &at)?,
            "align" => {
                let name = to_str(&value, &at)?;
                spec.align =
                    TrailAlign::parse(&name).ok_or_else(|| rt(format!("{at}: unknown align '{name}' (use \"view\" or \"up\")")))?;
            }
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, TRAIL_KEYS.iter().copied()),
                    TRAIL_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(spec)
}

fn points(v: &[Value], what: &str) -> LuaResult<Vec<Vec3>> {
    if v.len() < 2 {
        return Err(rt(format!("{what}: expected at least 2 points, got {}", v.len())));
    }
    if v.len() > MAX_LINE_POINTS {
        return Err(rt(format!("{what}: at most {MAX_LINE_POINTS} points, got {}", v.len())));
    }
    v.iter().map(|p| to_vec3(p, what)).collect()
}

fn create_line(lua: &Lua, (points_arg, opts): (Vec<Value>, Option<Table>)) -> LuaResult<LuaLine> {
    let points = points(&points_arg, "line.create")?;
    with(lua, |w| {
        let mut spec = LineSpec { points, ..LineSpec::default() };
        if let Some(t) = opts {
            for pair in t.pairs::<String, Value>() {
                let (key, value) = pair?;
                let at = format!("line.create.{key}");
                match key.as_str() {
                    "width" => spec.width = non_negative(to_num(&value, &at)?, &at)?,
                    "color" => spec.color = to_color(&value, &at)?,
                    "loop" => spec.closed = to_bool(&value, &at)?,
                    "texture" => {
                        spec.texture = if value.is_nil() { None } else { Some(crate::draw::texture_of(w, &value, &at)?) };
                    }
                    "camera_facing" => spec.camera_facing = to_bool(&value, &at)?,
                    _ => {
                        return Err(rt(format!(
                            "line.create: unknown key '{key}'{} (allowed: {})",
                            names::suggestion(&key, LINE_KEYS.iter().copied()),
                            LINE_KEYS.join(", ")
                        )));
                    }
                }
            }
        }
        check_line_points(spec.points.len(), spec.closed, "line.create")?;
        Ok(LuaLine { id: trail::add_line(w, spec) })
    })
}

fn trail_component<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&TrailSpec) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        Ok(f(o.trail.as_ref().ok_or_else(stale)?))
    })
}

fn change_trail(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut TrailSpec)) -> LuaResult<()> {
    with(lua, |w| {
        let o = w.scene.get_mut(id).ok_or_else(dead)?;
        f(o.trail.as_mut().ok_or_else(stale)?);
        Ok(())
    })
}

/// Handle of an object's trail: the component fields are writable, the runtime state is readable.
pub(crate) struct LuaTrail {
    id: ObjectId,
}

impl UserData for LuaTrail {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("emitting", |lua, this| with(lua, |w| Ok(w.trails.get(this.id).is_some_and(|t| t.emitting))));
        f.add_field_method_set("emitting", |lua, this, on: bool| {
            with(lua, |w| {
                let spec = w.scene.get(this.id).ok_or_else(dead)?.trail.ok_or_else(stale)?;
                trail::ensure(w, this.id, spec);
                if let Some(t) = w.trails.get_mut(this.id) {
                    t.emitting = on;
                }
                Ok(())
            })
        });
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(w.trails.get(this.id).map_or(0, |t| t.count()))));
        f.add_field_method_get("length_seconds", |lua, this| trail_component(lua, this.id, |s| s.length_seconds));
        f.add_field_method_set("length_seconds", |lua, this, Num(v): Num| {
            let v = positive(v, "trail.length_seconds")?;
            change_trail(lua, this.id, |s| s.length_seconds = v)
        });
        f.add_field_method_get("width", |lua, this| trail_component(lua, this.id, |s| s.width));
        f.add_field_method_set("width", |lua, this, Num(v): Num| {
            let v = non_negative(v, "trail.width")?;
            change_trail(lua, this.id, |s| s.width = v)
        });
        f.add_field_method_get("width_end", |lua, this| trail_component(lua, this.id, |s| s.width_end));
        f.add_field_method_set("width_end", |lua, this, Num(v): Num| {
            let v = non_negative(v, "trail.width_end")?;
            change_trail(lua, this.id, |s| s.width_end = v)
        });
        f.add_field_method_get("min_distance", |lua, this| trail_component(lua, this.id, |s| s.min_distance));
        f.add_field_method_set("min_distance", |lua, this, Num(v): Num| {
            let v = non_negative(v, "trail.min_distance")?;
            change_trail(lua, this.id, |s| s.min_distance = v)
        });
        f.add_field_method_get("color", |lua, this| trail_component(lua, this.id, |s| LuaColor(s.color)));
        f.add_field_method_set("color", |lua, this, v: Value| {
            let color = to_color(&v, "trail.color")?;
            change_trail(lua, this.id, |s| s.color = color)
        });
        f.add_field_method_get("color_end", |lua, this| trail_component(lua, this.id, |s| LuaColor(s.color_end)));
        f.add_field_method_set("color_end", |lua, this, v: Value| {
            let color = to_color(&v, "trail.color_end")?;
            change_trail(lua, this.id, |s| s.color_end = color)
        });
        f.add_field_method_get("texture", |lua, this| trail_component(lua, this.id, |s| s.texture.map(LuaTexture)));
        f.add_field_method_set("texture", |lua, this, v: Value| {
            let texture = with(lua, |w| if v.is_nil() { Ok(None) } else { crate::draw::texture_of(w, &v, "trail.texture").map(Some) })?;
            change_trail(lua, this.id, |s| s.texture = texture)
        });
        f.add_field_method_get("align", |lua, this| {
            trail_component(lua, this.id, |s| match s.align {
                TrailAlign::View => "view",
                TrailAlign::Up => "up",
            })
        });
        f.add_field_method_set("align", |lua, this, v: Value| {
            let name = to_str(&v, "trail.align")?;
            let align =
                TrailAlign::parse(&name).ok_or_else(|| rt(format!("trail.align: unknown align '{name}' (use \"view\" or \"up\")")))?;
            change_trail(lua, this.id, |s| s.align = align)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(trail::remove(w, this.id))));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Trail".to_string()));
    }
}

fn trail_of(lua: &Lua, obj: Value) -> LuaResult<LuaTrail> {
    let id = object(&obj, "trail.of")?;
    with(lua, |w| {
        let spec = w.scene.get(id).ok_or_else(dead)?.trail.ok_or_else(stale)?;
        trail::ensure(w, id, spec);
        Ok(LuaTrail { id })
    })
}

fn trail_attach(lua: &Lua, (obj, opts): (Value, Table)) -> LuaResult<LuaTrail> {
    let id = object(&obj, "trail.attach")?;
    with(lua, |w| {
        if !w.scene.contains(id) {
            return Err(dead());
        }
        let spec = parse_trail(w, &opts, "trail.attach")?;
        trail::attach(w, id, spec);
        Ok(LuaTrail { id })
    })
}

/// Handle of a line. `set_points` replaces the polyline; the other fields edit the spec.
pub(crate) struct LuaLine {
    id: u64,
}

fn line_mut<R>(lua: &Lua, id: u64, f: impl FnOnce(&mut LineSpec) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let line = w.lines.get_mut(id).ok_or_else(|| rt("line was removed (call line.create again)"))?;
        Ok(f(line))
    })
}

impl UserData for LuaLine {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("points", |lua, this| {
            line_mut(lua, this.id, |s| s.points.clone()).and_then(|points| lua.create_sequence_from(points.into_iter().map(vv)))
        });
        f.add_field_method_set("points", |lua, this, v: Value| {
            let Value::Table(t) = &v else {
                return Err(rt(format!("line.points: expected a dense array of points, got {}", v.type_name())));
            };
            let mut values = Vec::with_capacity(t.raw_len());
            for i in 1..=t.raw_len() {
                values.push(t.get::<Value>(i)?);
            }
            let points = points(&values, "line.points")?;
            line_mut(lua, this.id, |s| {
                check_line_points(points.len(), s.closed, "line.points")?;
                s.points = points;
                Ok(())
            })?
        });
        f.add_field_method_get("width", |lua, this| line_mut(lua, this.id, |s| s.width));
        f.add_field_method_set("width", |lua, this, Num(v): Num| {
            let v = non_negative(v, "line.width")?;
            line_mut(lua, this.id, |s| s.width = v)
        });
        f.add_field_method_get("color", |lua, this| line_mut(lua, this.id, |s| LuaColor(s.color)));
        f.add_field_method_set("color", |lua, this, v: Value| {
            let color = to_color(&v, "line.color")?;
            line_mut(lua, this.id, |s| s.color = color)
        });
        f.add_field_method_get("loop", |lua, this| line_mut(lua, this.id, |s| s.closed));
        f.add_field_method_set("loop", |lua, this, on: bool| {
            line_mut(lua, this.id, |s| {
                check_line_points(s.points.len(), on, "line.loop")?;
                s.closed = on;
                Ok(())
            })?
        });
        f.add_field_method_get("camera_facing", |lua, this| line_mut(lua, this.id, |s| s.camera_facing));
        f.add_field_method_set("camera_facing", |lua, this, on: bool| line_mut(lua, this.id, |s| s.camera_facing = on));
        f.add_field_method_get("texture", |lua, this| line_mut(lua, this.id, |s| s.texture.map(LuaTexture)));
        f.add_field_method_set("texture", |lua, this, v: Value| {
            let texture: Option<TextureId> =
                with(lua, |w| if v.is_nil() { Ok(None) } else { crate::draw::texture_of(w, &v, "line.texture").map(Some) })?;
            line_mut(lua, this.id, |s| s.texture = texture)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_points", |lua, this, values: Vec<Value>| {
            let points = points(&values, "line:set_points")?;
            line_mut(lua, this.id, |s| {
                check_line_points(points.len(), s.closed, "line:set_points")?;
                s.points = points;
                Ok(())
            })?
        });
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(trail::remove_line(w, this.id))));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Line".to_string()));
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    // `obj:trail({ ... })` gives the object a trail (one per object; the old one is replaced).
    // `obj:trail()` returns the trail the object already has, which is what a saved one is.
    m.add_method("trail", |lua: &Lua, this, t: Option<Table>| {
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            match t {
                Some(t) => {
                    let spec = parse_trail(w, &t, "trail")?;
                    trail::attach(w, this.0, spec);
                    Ok(LuaTrail { id: this.0 })
                }
                None => {
                    let spec = w.scene[this.0].trail.ok_or_else(stale)?;
                    trail::ensure(w, this.0, spec);
                    Ok(LuaTrail { id: this.0 })
                }
            }
        })
    });
}

/// Registers the `trail` and `line` tables.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let trail = lua.create_table()?;
    trail.set("attach", lua.create_function(trail_attach)?)?;
    trail.set("of", lua.create_function(trail_of)?)?;
    g.set("trail", trail)?;

    let line = lua.create_table()?;
    line.set("create", lua.create_function(create_line)?)?;
    g.set("line", line)?;
    Ok(())
}
