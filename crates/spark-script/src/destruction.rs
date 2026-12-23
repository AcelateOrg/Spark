//! `obj:destructible({...})` and `obj:shatter(point, force)`: pre-fractured objects that break into debris
//! (see `spark_core::destruction`).

use mlua::{Lua, MultiValue, Table, Value};
use spark_core::destruction::{self, DestructibleOptions, DestructibleShape, MAX_PIECES, MIN_PIECES};
use spark_core::material::Material;

use crate::convert::*;
use crate::names;
use crate::runtime::{self, object_event};
use crate::types::Obj;

/// Every key `obj:destructible` accepts.
pub(crate) const KEYS: &[&str] = &["pieces", "strength", "seed", "debris_life", "impulse_scale", "shape", "inside"];

/// The whole-number seed of the fracture pattern. Luau numbers are doubles: 2^53 is every seed that survives the trip.
const MAX_SEED: f64 = 9_007_199_254_740_992.0;

fn spec(t: &Table) -> LuaResult<(DestructibleOptions, Option<Material>)> {
    let (mut out, mut inside) = (DestructibleOptions::default(), None);
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("destructible.{k}");
        match k.as_str() {
            "pieces" => {
                let n = to_num(&v, &w)?;
                if n.fract() != 0.0 || !(MIN_PIECES as f32..=MAX_PIECES as f32).contains(&n) {
                    return Err(rt(format!("{w}: must be a whole number of {MIN_PIECES} to {MAX_PIECES} chunks, got {n}")));
                }
                out.pieces = n as u32;
            }
            "strength" => out.strength = positive(to_num(&v, &w)?, &w)?,
            "seed" => {
                let n = to_num64(&v, &w)?;
                if n.fract() != 0.0 || !(0.0..=MAX_SEED).contains(&n) {
                    return Err(rt(format!("{w}: must be a whole number from 0 to 9007199254740992, got {n}")));
                }
                out.seed = n as u64;
            }
            "debris_life" => out.debris_life = non_negative(to_num(&v, &w)?, &w)?,
            "impulse_scale" => out.impulse_scale = non_negative(to_num(&v, &w)?, &w)?,
            "shape" => {
                out.shape = match to_str(&v, &w)?.as_str() {
                    "mesh" => DestructibleShape::Mesh,
                    "box" => DestructibleShape::Box,
                    other => return Err(rt(format!("{w}: expected \"mesh\" or \"box\", got \"{other}\""))),
                }
            }
            "inside" => inside = Some(to_material(&v, &w)?),
            _ => {
                return Err(rt(format!(
                    "destructible: unknown option '{k}'{} (allowed: {})",
                    names::suggestion(&k, KEYS.iter().copied()),
                    KEYS.join(", ")
                )));
            }
        }
    }
    Ok((out, inside))
}

/// `obj:destructible(opts)`: fractures the object now, from its current mesh.
fn destructible(lua: &Lua, id: spark_core::ObjectId, opts: Option<Table>) -> LuaResult<()> {
    let (options, inside) = match opts {
        Some(t) => spec(&t)?,
        None => (DestructibleOptions::default(), None),
    };
    with(lua, |w| destruction::make_destructible(w, id, options, inside).map_err(rt))
}

/// `obj:shatter(point, force)` / `obj:shatter(force)`: breaks it when `force` is above its strength.
fn break_object(lua: &Lua, id: spark_core::ObjectId, point: Value, force: Value) -> LuaResult<bool> {
    // One argument is the force: obj:shatter(500) hits the object's own center.
    let (point, force) = if force.is_nil() { (Value::Nil, point) } else { (point, force) };
    let force = to_num(&force, "break force")?;
    let point = if point.is_nil() { None } else { Some(with(lua, |w| to_point(w, &point, "break point"))?) };
    let broke = with(lua, |w| destruction::break_object(w, id, point, force).map_err(rt))?;
    // A break made by a script is delivered now, like obj:emit; contact breaks are delivered by the host.
    if broke {
        dispatch(lua)?;
    }
    Ok(broke)
}

pub(crate) fn add_object_methods<M: mlua::UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("destructible", |lua, this, opts: Option<Table>| {
        must_exist(lua, this.0)?;
        destructible(lua, this.0, opts)
    });
    // `shatter`, not `break`: Luau does not parse a keyword after `:` (`obj:break(...)` is a syntax error).
    m.add_method("shatter", |lua, this, (point, force): (Value, Value)| {
        must_exist(lua, this.0)?;
        break_object(lua, this.0, point, force)
    });
}

/// Delivers the `broken` events of the last physics step (contact breaks) and of `obj:shatter`:
/// `obj:on("broken", fn(info))` and global `on("broken", fn(object, info))`.
pub(crate) fn dispatch(lua: &Lua) -> LuaResult<()> {
    let events = with(lua, |w| Ok(w.destruction.take_events()))?;
    for event in events {
        let info = lua.create_table()?;
        info.set("point", vv(event.point))?;
        info.set("force", event.force)?;
        let name = object_event("broken", event.object);
        runtime::emit(lua, &name, MultiValue::from_vec(vec![Value::Table(info.clone())]))?;
        runtime::emit(
            lua,
            "broken",
            MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(Obj(event.object))?), Value::Table(info)]),
        )?;
    }
    Ok(())
}
