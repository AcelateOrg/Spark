//! `Spline.new(points, { ... })`, `path.follow(obj, spline, { ... })` and the spline handle.
//!
//! A spline is plain data (points, `closed`, `kind`), so the handle owns its copy: editing it never depends on the
//! scene. A follower takes a copy too, which means changing a spline does not move a path already running.

use std::cell::RefCell;

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, UserDataRef, Value};
use spark_core::spline::{Closest, MAX_PROFILE_POINTS, MIN_POINTS, PathFollow, Spline, SplineKind};
use spark_core::{Vec2, Vec3};

use crate::convert::*;
use crate::names;
use crate::types::Obj;

/// Every key `Spline.new` accepts.
const SPLINE_KEYS: &[&str] = &["closed", "kind"];
/// Every key `path.follow` accepts.
const FOLLOW_KEYS: &[&str] = &["speed", "loop", "orient"];
/// Speed of a follower that did not give one, in m/s. A walking pace is the least surprising default.
const DEFAULT_SPEED: f32 = 1.0;
/// A curve with more points than this makes every closest-point query slow and is almost certainly a mistake.
const MAX_SPLINE_POINTS: usize = 4096;

fn points(v: &Value, what: &str) -> LuaResult<Vec<Vec3>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected a dense array of points starting at index 1, got {}", v.type_name())));
    };
    let len = t.raw_len();
    if len > MAX_SPLINE_POINTS {
        return Err(rt(format!("{what}: at most {MAX_SPLINE_POINTS} points, got {len}")));
    }
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let value = t.get::<Value>(i)?;
        out.push(to_vec3(&value, &format!("{what}[{i}]"))?);
    }
    if t.pairs::<Value, Value>().count() != len {
        return Err(rt(format!("{what}: expected a dense array of points starting at index 1")));
    }
    Ok(out)
}

fn kind(v: &Value, what: &str) -> LuaResult<SplineKind> {
    let name = to_str(v, what)?;
    SplineKind::parse(&name).ok_or_else(|| rt(format!("{what}: unknown kind '{name}' (use \"catmull\" or \"bezier\")")))
}

fn new(_: &Lua, (points_arg, opts): (Value, Option<Table>)) -> LuaResult<LuaSpline> {
    let points = points(&points_arg, "Spline.new")?;
    if points.len() < MIN_POINTS {
        return Err(rt(format!("Spline.new: a spline needs at least {MIN_POINTS} points, got {}", points.len())));
    }
    let (mut closed, mut spline_kind) = (false, SplineKind::Catmull);
    if let Some(t) = opts {
        for pair in t.pairs::<String, Value>() {
            let (key, value) = pair?;
            let at = format!("Spline.new.{key}");
            match key.as_str() {
                "closed" => closed = to_bool(&value, &at)?,
                "kind" => spline_kind = kind(&value, &at)?,
                _ => {
                    return Err(rt(format!(
                        "Spline.new: unknown key '{key}'{} (allowed: {})",
                        names::suggestion(&key, SPLINE_KEYS.iter().copied()),
                        SPLINE_KEYS.join(", ")
                    )));
                }
            }
        }
    }
    Ok(LuaSpline::new(Spline::new(points, closed, spline_kind)))
}

fn default_speed() -> f32 {
    DEFAULT_SPEED
}

/// `Spline.of(obj)`: the spline component of an object in world space (its transform applied), including one authored
/// as `[node.spline]`, so `path.follow` and `Mesh.extrude` use the coordinates the object was placed at.
fn spline_of(lua: &Lua, obj: Value) -> LuaResult<LuaSpline> {
    let id = crate::trail::object(&obj, "Spline.of")?;
    with(lua, |w| {
        let spline = w.scene.get(id).ok_or_else(dead)?.spline.clone();
        let world = w.scene.world_matrix(id);
        spline
            .map(|mut spline| {
                for point in &mut spline.points {
                    *point = world.transform_point3(*point);
                }
                LuaSpline::new(spline)
            })
            .ok_or_else(|| rt("Spline.of: the object has no spline"))
    })
}

fn follow(lua: &Lua, (object, spline, opts): (Value, UserDataRef<LuaSpline>, Option<Table>)) -> LuaResult<LuaPathFollow> {
    let id = if let Value::UserData(ud) = &object
        && let Ok(o) = ud.borrow::<Obj>()
    {
        o.0
    } else {
        return Err(rt(format!("path.follow: expected an object, got {}", object.type_name())));
    };
    let (mut speed, mut looped, mut orient) = (default_speed(), false, true);
    if let Some(t) = opts {
        for pair in t.pairs::<String, Value>() {
            let (key, value) = pair?;
            let at = format!("path.follow.{key}");
            match key.as_str() {
                "speed" => speed = non_negative(to_num(&value, &at)?, &at)?,
                "loop" => looped = to_bool(&value, &at)?,
                "orient" => orient = to_bool(&value, &at)?,
                _ => {
                    return Err(rt(format!(
                        "path.follow: unknown key '{key}'{} (allowed: {})",
                        names::suggestion(&key, FOLLOW_KEYS.iter().copied()),
                        FOLLOW_KEYS.join(", ")
                    )));
                }
            }
        }
    }
    let spline = spline.get();
    if spline.points.len() < MIN_POINTS {
        return Err(rt("path.follow: the spline needs at least 2 points"));
    }
    with(lua, |w| {
        if !w.scene.contains(id) {
            return Err(dead());
        }
        let id = w.path_followers.add(PathFollow { object: id, spline, speed, looped, orient, distance: 0.0, finished: false });
        Ok(LuaPathFollow { id })
    })
}

/// Handle of a follower. Fields read and write the live follower; `remove` stops it.
pub(crate) struct LuaPathFollow {
    id: u64,
}

fn follow_mut<R>(lua: &Lua, id: u64, f: impl FnOnce(&mut PathFollow) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let follow = w.path_followers.get_mut(id).ok_or_else(|| rt("path follower is stopped (call path.follow again)"))?;
        Ok(f(follow))
    })
}

impl UserData for LuaPathFollow {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("distance", |lua, this| {
            with(lua, |w| {
                w.path_followers.get(this.id).map(|f| f.distance).ok_or_else(|| rt("path follower is stopped (call path.follow again)"))
            })
        });
        f.add_field_method_set("distance", |lua, this, Num(v): Num| {
            let v = non_negative(v, "path.distance")?;
            follow_mut(lua, this.id, |f| {
                f.distance = v;
                f.finished = false;
            })
        });
        f.add_field_method_get("speed", |lua, this| follow_mut(lua, this.id, |f| f.speed));
        f.add_field_method_set("speed", |lua, this, Num(v): Num| {
            let v = non_negative(v, "path.speed")?;
            follow_mut(lua, this.id, |f| f.speed = v)
        });
        f.add_field_method_get("finished", |lua, this| follow_mut(lua, this.id, |f| f.finished));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.path_followers.remove(this.id))));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("PathFollow".to_string()));
    }
}

/// Handle of a spline. The handle owns its copy; `Spline.new` is the way to make one.
pub(crate) struct LuaSpline {
    inner: RefCell<Spline>,
}

impl LuaSpline {
    fn new(spline: Spline) -> Self {
        Self { inner: RefCell::new(spline) }
    }

    /// A copy for `path.follow` and `Mesh.extrude`.
    pub(crate) fn get(&self) -> Spline {
        self.inner.borrow().clone()
    }
}

impl UserData for LuaSpline {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("points", |lua, this| {
            let points = this.inner.borrow().points.clone();
            lua.create_sequence_from(points.into_iter().map(vv))
        });
        f.add_field_method_set("points", |_, this, v: Value| {
            let points = points(&v, "Spline.points")?;
            if points.len() < MIN_POINTS {
                return Err(rt(format!("Spline.points: a spline needs at least {MIN_POINTS} points, got {}", points.len())));
            }
            crate::convert::try_mut(&this.inner, "spline")?.points = points;
            Ok(())
        });
        f.add_field_method_get("closed", |_, this| Ok(this.inner.borrow().closed));
        f.add_field_method_set("closed", |_, this, on: bool| {
            crate::convert::try_mut(&this.inner, "spline")?.closed = on;
            Ok(())
        });
        f.add_field_method_get("kind", |_, this| Ok(this.inner.borrow().kind.name()));
        f.add_field_method_set("kind", |_, this, v: Value| {
            let kind = kind(&v, "Spline.kind")?;
            crate::convert::try_mut(&this.inner, "spline")?.kind = kind;
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("point", |_, this, Num(t): Num| Ok(vv(this.inner.borrow().point(t))));
        m.add_method("tangent", |_, this, Num(t): Num| Ok(vv(this.inner.borrow().tangent(t))));
        m.add_method("length", |_, this, ()| Ok(this.inner.borrow().length()));
        m.add_method("at_distance", |_, this, Num(d): Num| Ok(vv(this.inner.borrow().at_distance(d))));
        m.add_method("closest", |lua, this, v: Value| {
            let query = to_vec3(&v, "Spline.closest")?;
            let Closest { t, point, distance } = this.inner.borrow().closest(query);
            let out = lua.create_table()?;
            out.set("t", t)?;
            out.set("point", vv(point))?;
            out.set("distance", distance)?;
            Ok(out)
        });
        m.add_method("set_points", |_, this, v: Value| {
            let points = points(&v, "Spline:set_points")?;
            if points.len() < MIN_POINTS {
                return Err(rt(format!("Spline:set_points: a spline needs at least {MIN_POINTS} points, got {}", points.len())));
            }
            crate::convert::try_mut(&this.inner, "spline")?.points = points;
            Ok(())
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            let s = this.inner.borrow();
            Ok(format!("Spline({} points, {})", s.points.len(), s.kind.name()))
        });
    }
}

/// Registers `Spline` and `path`.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let spline = lua.create_table()?;
    spline.set("new", lua.create_function(new)?)?;
    spline.set("of", lua.create_function(spline_of)?)?;
    g.set("Spline", spline)?;

    let path = lua.create_table()?;
    path.set("follow", lua.create_function(follow)?)?;
    g.set("path", path)?;
    Ok(())
}

/// `Mesh.extrude(spline, profile)`: a mesh swept along a spline. Two profile points make a strip, three or more a
/// closed cross-section.
pub(crate) fn extrude(lua: &Lua, (spline, profile): (UserDataRef<LuaSpline>, Vec<Value>)) -> LuaResult<crate::types::LuaMesh> {
    if profile.len() < 2 {
        return Err(rt(format!("Mesh.extrude: the profile needs at least 2 points, got {}", profile.len())));
    }
    if profile.len() > MAX_PROFILE_POINTS {
        return Err(rt(format!("Mesh.extrude: at most {MAX_PROFILE_POINTS} profile points, got {}", profile.len())));
    }
    let profile = profile.iter().map(|p| to_vec2(p, "Mesh.extrude")).collect::<LuaResult<Vec<Vec2>>>()?;
    let mesh = spline.get().extrude(&profile);
    if mesh.vertices.is_empty() {
        return Err(rt("Mesh.extrude: the spline needs at least 2 points"));
    }
    with(lua, |w| Ok(crate::types::LuaMesh::new(w.assets.add_mesh(mesh))))
}

// Keep the accepted keys next to the parser so the docs cannot drift silently.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_keys_are_the_documented_set() {
        assert_eq!(SPLINE_KEYS, &["closed", "kind"]);
        assert_eq!(FOLLOW_KEYS, &["speed", "loop", "orient"]);
    }

    fn read(src: &str) -> LuaResult<Vec<Vec3>> {
        let lua = Lua::new();
        let t: Table = lua.load(src).eval()?;
        points(&Value::Table(t), "test")
    }

    #[test]
    fn points_must_be_a_dense_array() {
        assert_eq!(read("{ { x = 0, y = 0, z = 0 }, { x = 1, y = 0, z = 0 } }").unwrap().len(), 2);
        assert!(read("{ { x = 0, y = 0, z = 0 }, nil, { x = 1, y = 0, z = 0 } }").is_err(), "a hole is not silently skipped");
        assert!(read("{ x = 1 }").is_err());
    }
}
