//! `decals.add({...})`: images projected onto surfaces (see `spark_core::decal`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::decal::{DEFAULT_DEPTH_RATIO, Decal, MAX_DECALS};
use spark_core::{Color, Vec3};

use crate::convert::*;

/// Every key `decals.add` accepts.
const KEYS: &str = "texture, position, normal, size, rotation, color, layers";

/// A decal in the world. Fields read the current values; a removed (or pushed out) decal reads `alive = false`.
pub(crate) struct LuaDecal(u64);

fn spec(lua: &Lua, opts: &Table) -> LuaResult<Decal> {
    for pair in opts.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let ok = matches!(&k, Value::String(s) if KEYS.split(", ").any(|key| s.to_string_lossy() == key));
        if !ok {
            return Err(rt(format!("decals.add: unknown option {} (valid: {KEYS})", show(&k))));
        }
    }
    let what = "decals.add";
    let position: Value = opts.get("position")?;
    if position.is_nil() {
        return Err(rt("decals.add: `position` is required (the point on the surface)"));
    }
    let position = to_vec3(&position, "decals.add position")?;
    let normal: Value = opts.get("normal")?;
    let normal = if normal.is_nil() { Vec3::Y } else { to_vec3(&normal, "decals.add normal")? };
    let normal = normal.try_normalize().ok_or_else(|| rt("decals.add: `normal` must not be zero"))?;
    let size = match opts.get::<Value>("size")? {
        Value::Nil => Vec3::new(1.0, 1.0, DEFAULT_DEPTH_RATIO),
        v @ (Value::Number(_) | Value::Integer(_)) => {
            let s = to_num(&v, "decals.add size")?.abs();
            Vec3::new(s, s, s * DEFAULT_DEPTH_RATIO)
        }
        v => to_vec3(&v, "decals.add size")?.abs(),
    };
    let rotation = match opts.get::<Value>("rotation")? {
        Value::Nil => 0.0,
        v => to_num(&v, "decals.add rotation")?.to_radians(),
    };
    let color = match opts.get::<Value>("color")? {
        Value::Nil => Color::WHITE,
        v => to_color(&v, "decals.add color")?,
    };
    let texture = match opts.get::<Value>("texture")? {
        Value::Nil | Value::Boolean(false) => None,
        v => Some(with(lua, |w| crate::draw::texture_of(w, &v, what))?),
    };
    let layers = match opts.get::<Value>("layers")? {
        Value::Nil => spark_core::material::ALL_LAYERS,
        v => to_layers(&v, "decals.add layers")?,
    };
    Ok(Decal { texture, position, normal, rotation, size, color, layers })
}

fn show(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s.to_string_lossy()),
        other => other.type_name().to_string(),
    }
}

impl UserData for LuaDecal {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("alive", |lua, this| with(lua, |w| Ok(w.decals.get(this.0).is_some())));
        f.add_field_method_get("position", |lua, this| {
            with(lua, |w| Ok(w.decals.get(this.0).map(|d| Value::Vector(vv(d.position))).unwrap_or(Value::Nil)))
        });
        f.add_field_method_set("position", |lua, this, value: Value| {
            let position = to_vec3(&value, "decal.position")?;
            with(lua, |w| {
                if let Some(decal) = w.decals.get_mut(this.0) {
                    decal.position = position;
                }
                Ok(())
            })
        });
        f.add_field_method_get("layers", |lua, this| {
            let layers = with(lua, |w| Ok(w.decals.get(this.0).map(|d| d.layers)))?;
            layers.map_or(Ok(Value::Nil), |mask| layers_table(lua, mask))
        });
        f.add_field_method_set("layers", |lua, this, v: Value| {
            let layers = to_layers(&v, "decal.layers")?;
            with(lua, |w| {
                if let Some(d) = w.decals.get_mut(this.0) {
                    d.layers = layers;
                }
                Ok(())
            })
        });
        f.add_field_method_set("color", |lua, this, v: Value| {
            let c = to_color(&v, "decal.color")?;
            with(lua, |w| {
                if let Some(d) = w.decals.get_mut(this.0) {
                    d.color = c;
                }
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.decals.remove(this.0))));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Decal({})", this.0)));
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "add",
        lua.create_function(|lua, opts: Table| {
            let decal = spec(lua, &opts)?;
            with(lua, |w| Ok(LuaDecal(w.decals.add(decal))))
        })?,
    )?;
    t.set(
        "clear",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.decals.clear();
                Ok(())
            })
        })?,
    )?;
    t.set("count", lua.create_function(|lua, ()| with(lua, |w| Ok(w.decals.len())))?)?;
    t.set("max", MAX_DECALS)?;
    g.set("decals", t)?;
    Ok(())
}
