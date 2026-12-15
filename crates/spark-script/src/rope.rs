//! `physics.rope(a, b, { ... })`: a physical rope between two objects or world points.
//!
//! The simulation is a chain of capsule bodies in `spark_core::rope`; this module parses the options and exposes the
//! live handle. `length` is writable (a winch), `tension` is read-only in newtons, and `cut` / `remove` destroy parts
//! of it. Every rejection is a plain Lua error.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::World;
use spark_core::rope::{MAX_SEGMENTS, MIN_SEGMENTS, RopeEnd, RopeOptions};

use crate::convert::*;
use crate::names;
use crate::types::Obj;

/// Every key `physics.rope` accepts.
const ROPE_KEYS: &[&str] =
    &["segments", "radius", "length", "layer", "friction", "bounciness", "density", "stiffness", "anchor_a", "anchor_b"];

fn gone() -> mlua::Error {
    rt("rope is gone (it was removed or cut at 0)")
}

/// One end as the script wrote it: the body of an object, or a world point.
fn end(v: &Value, w: &World, what: &str) -> LuaResult<RopeEnd> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        if !w.scene.contains(o.0) {
            return Err(dead());
        }
        return Ok(RopeEnd::Object(o.0));
    }
    Ok(RopeEnd::Point(to_vec3(v, what)?))
}

fn whole(v: &Value, what: &str, lo: u32, hi: u32) -> LuaResult<u32> {
    let n = to_num(v, what)?;
    if n.fract() != 0.0 {
        return Err(rt(format!("{what}: expected a whole number, got {n}")));
    }
    whole_in_range(n as u32, lo, hi, what)
}

fn parse(t: &Table, what: &str) -> LuaResult<RopeOptions> {
    let mut options = RopeOptions::default();
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "segments" => options.segments = whole(&value, &at, MIN_SEGMENTS, MAX_SEGMENTS)?,
            "radius" => options.radius = positive(to_num(&value, &at)?, &at)?,
            "length" => options.length = Some(positive(to_num(&value, &at)?, &at)?),
            "layer" => options.layer = to_str(&value, &at)?,
            "friction" => options.friction = non_negative(to_num(&value, &at)?, &at)?,
            "bounciness" => options.bounciness = in_range(to_num(&value, &at)?, 0.0, 1.0, &at, "")?,
            "density" => options.density = positive(to_num(&value, &at)?, &at)?,
            "stiffness" => {
                let stiffness = to_num(&value, &at)?;
                if !(0.0..=1.0).contains(&stiffness) {
                    return Err(rt(format!("{at}: expected a number from 0 (springy) to 1 (rigid)")));
                }
                options.stiffness = stiffness;
            }
            "anchor_a" => options.anchor_a = Some(to_vec3(&value, &at)?),
            "anchor_b" => options.anchor_b = Some(to_vec3(&value, &at)?),
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, ROPE_KEYS.iter().copied()),
                    ROPE_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(options)
}

/// `physics.rope(a, b, { ... })`: builds a rope and returns its handle.
pub(crate) fn rope(lua: &Lua, (a, b, opts): (Value, Value, Option<Table>)) -> LuaResult<LuaRope> {
    let options = match &opts {
        Some(t) => parse(t, "physics.rope")?,
        None => RopeOptions::default(),
    };
    let id = with(lua, |w| {
        let a = end(&a, w, "physics.rope: first end")?;
        let b = end(&b, w, "physics.rope: second end")?;
        spark_core::rope::spawn(w, a, b, &options).map_err(rt)
    })?;
    Ok(LuaRope(id))
}

/// Handle of a live rope.
#[derive(Clone, Copy)]
pub(crate) struct LuaRope(u64);

impl UserData for LuaRope {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // Rest length in metres; writing to it winches the rope in or lets it out.
        f.add_field_method_get("length", |lua, this| with(lua, |w| w.physics().rope(this.0).map(|r| r.length).ok_or_else(gone)));
        f.add_field_method_set("length", |lua, this, v: Value| {
            let length = positive(to_num(&v, "rope.length")?, "rope.length")?;
            with(lua, |w| spark_core::rope::set_length(w, this.0, length).map_err(rt))
        });
        // Force the chain transmitted in the last fixed step, in newtons.
        f.add_field_method_get("tension", |lua, this| with(lua, |w| w.physics().rope(this.0).map(|r| r.tension).ok_or_else(gone)));
        f.add_field_method_get("alive", |lua, this| with(lua, |w| Ok(w.physics().rope(this.0).is_some())));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // `rope:cut(index?)`: severs the chain at a joint, everything past it falls. Default: drop the load.
        m.add_method("cut", |lua, this, index: Option<i64>| {
            let index = index.map(|i| u32::try_from(i).map_err(|_| rt("rope:cut: index must be 0 or more"))).transpose()?;
            with(lua, |w| {
                let index = match index {
                    Some(index) => index,
                    None => w.physics().rope(this.0).map(|r| r.segments().len() as u32).ok_or_else(gone)?,
                };
                spark_core::rope::cut(w, this.0, index).map_err(rt)
            })
        });
        // `rope:remove()`: destroys the whole rope; false when the handle is already gone.
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(spark_core::rope::remove(w, this.0))));
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| match w.physics().rope(this.0) {
                Some(r) if r.attached() => Ok(format!("Rope({:.2} m, {:.0} N)", r.length, r.tension)),
                Some(r) => Ok(format!("Rope({:.2} m, cut)", r.length)),
                None => Ok("Rope(gone)".to_string()),
            })
        });
    }
}
