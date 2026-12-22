//! `post_zones.add({...})` and `fog_zones.add({...})`: places with a look of their own (see `spark_core::zones`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use spark_core::World;
use spark_core::zones::{FogZone, MAX_FOG_ZONES, PostZone, Zones};

use crate::convert::*;
use crate::shader::{ZONE_EFFECTS, zone_effect};
use crate::types::LuaColor;

/// A kind of zone scripts can add, read and change.
pub(crate) trait Zone: Default + Clone + 'static {
    /// The global table.
    const TABLE: &'static str;
    fn keys() -> String;
    fn list(world: &mut World) -> &mut Zones<Self>;
    /// `false` for an unknown key.
    fn set(&mut self, lua: &Lua, key: &str, v: &Value, what: &str) -> LuaResult<bool>;
    fn get(&self, lua: &Lua, key: &str) -> LuaResult<Option<Value>>;
    /// Fields that must agree with each other.
    fn check(&self) -> LuaResult<()> {
        Ok(())
    }
    /// Methods of the handle besides `remove`.
    fn methods<M: UserDataMethods<Handle<Self>>>(_: &mut M) {}
}

pub(crate) fn number(v: f32) -> LuaResult<Option<Value>> {
    Ok(Some(Value::Number(f64::from(v))))
}

pub(crate) fn vector(v: spark_core::Vec3) -> LuaResult<Option<Value>> {
    Ok(Some(Value::Vector(vv(v))))
}

impl Zone for PostZone {
    const TABLE: &'static str = "post_zones";

    fn keys() -> String {
        format!("position, rotation, size, blend, priority, weight, {ZONE_EFFECTS}")
    }

    fn list(world: &mut World) -> &mut Zones<Self> {
        &mut world.post_zones
    }

    fn set(&mut self, lua: &Lua, key: &str, v: &Value, what: &str) -> LuaResult<bool> {
        match key {
            "position" => self.position = to_vec3(v, what)?,
            "rotation" => self.rotation = to_rotation(v, what)?,
            "size" => self.size = if v.is_nil() { None } else { Some(to_size(v, what)?) },
            "blend" => self.blend = non_negative(to_num(v, what)?, what)?,
            "priority" => self.priority = to_num(v, what)?,
            "weight" => self.weight = to_num(v, what)?.clamp(0.0, 1.0),
            _ => return zone_effect(lua, &mut self.effects, key, v),
        }
        Ok(true)
    }

    fn get(&self, _: &Lua, key: &str) -> LuaResult<Option<Value>> {
        match key {
            "position" => vector(self.position),
            "rotation" => vector(euler(self.rotation)),
            "size" => self.size.map_or(Ok(Some(Value::Nil)), vector),
            "blend" => number(self.blend),
            "priority" => number(self.priority),
            "weight" => number(self.weight),
            _ => Ok(None),
        }
    }
}

impl Zone for FogZone {
    const TABLE: &'static str = "fog_zones";

    fn keys() -> String {
        "position, rotation, size, shape, color, density, softness, falloff".into()
    }

    fn list(world: &mut World) -> &mut Zones<Self> {
        &mut world.fog_zones
    }

    fn set(&mut self, _: &Lua, key: &str, v: &Value, what: &str) -> LuaResult<bool> {
        match key {
            "position" => self.position = to_vec3(v, what)?,
            "rotation" => self.rotation = to_rotation(v, what)?,
            "size" => self.size = to_size(v, what)?,
            "shape" => {
                self.round = match to_str(v, what)?.as_str() {
                    "box" => false,
                    "sphere" => true,
                    other => return Err(rt(format!("{what}: unknown '{other}' (use \"box\" or \"sphere\")"))),
                }
            }
            "color" => self.color = to_color(v, what)?,
            "density" => self.density = non_negative(to_num(v, what)?, what)?,
            "softness" => self.softness = to_num(v, what)?.clamp(0.0, 1.0),
            "falloff" => self.falloff = non_negative(to_num(v, what)?, what)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn get(&self, lua: &Lua, key: &str) -> LuaResult<Option<Value>> {
        match key {
            "position" => vector(self.position),
            "rotation" => vector(euler(self.rotation)),
            "size" => vector(self.size),
            "shape" => Ok(Some(Value::String(lua.create_string(if self.round { "sphere" } else { "box" })?))),
            "color" => Ok(Some(Value::UserData(lua.create_userdata(LuaColor(self.color))?))),
            "density" => number(self.density),
            "softness" => number(self.softness),
            "falloff" => number(self.falloff),
            _ => Ok(None),
        }
    }
}

/// A side length for all axes or a `vec3`.
fn to_size(v: &Value, what: &str) -> LuaResult<spark_core::Vec3> {
    match v {
        Value::Number(_) | Value::Integer(_) => Ok(spark_core::Vec3::splat(to_num(v, what)?.abs())),
        v => Ok(to_vec3(v, what)?.abs()),
    }
}

/// Euler angles in radians, like `object.rotation`.
pub(crate) fn to_rotation(v: &Value, what: &str) -> LuaResult<spark_core::Quat> {
    Ok(from_euler(to_vec3(v, what)?))
}

/// A zone in the world; a removed one reads `alive = false`.
pub(crate) struct Handle<T> {
    pub(crate) id: u64,
    kind: std::marker::PhantomData<fn() -> T>,
}

fn assign<T: Zone>(lua: &Lua, zone: &mut T, key: &str, v: &Value) -> LuaResult<()> {
    if zone.set(lua, key, v, &format!("{}.{key}", T::TABLE))? {
        return Ok(());
    }
    Err(rt(format!("{}: unknown field '{key}' (valid: {})", T::TABLE, T::keys())))
}

impl<T: Zone> UserData for Handle<T> {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        T::methods(m);
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(T::list(w).remove(this.id))));
        m.add_meta_method(MetaMethod::Index, |lua, this, key: String| {
            let zone = with(lua, |w| Ok(T::list(w).get(this.id).cloned()))?;
            if key == "alive" {
                return Ok(Value::Boolean(zone.is_some()));
            }
            let Some(zone) = zone else { return Ok(Value::Nil) };
            zone.get(lua, &key)?.ok_or_else(|| rt(format!("{}: no readable field '{key}'", T::TABLE)))
        });
        m.add_meta_method(MetaMethod::NewIndex, |lua, this, (key, v): (String, Value)| {
            let Some(mut zone) = with(lua, |w| Ok(T::list(w).get(this.id).cloned()))? else { return Ok(()) };
            assign(lua, &mut zone, &key, &v)?;
            zone.check()?;
            with(lua, |w| {
                if let Some(slot) = T::list(w).get_mut(this.id) {
                    *slot = zone;
                }
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("{}({})", T::TABLE, this.id)));
    }
}

fn table<T: Zone>(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set(
        "add",
        lua.create_function(|lua, opts: Table| {
            let mut zone = T::default();
            for pair in opts.pairs::<String, Value>() {
                let (key, v) = pair?;
                assign(lua, &mut zone, &key, &v)?;
            }
            zone.check()?;
            let id = with(lua, |w| Ok(T::list(w).add(zone)))?;
            Ok(Handle::<T> { id, kind: std::marker::PhantomData })
        })?,
    )?;
    t.set(
        "clear",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                T::list(w).clear();
                Ok(())
            })
        })?,
    )?;
    t.set("count", lua.create_function(|lua, ()| with(lua, |w| Ok(T::list(w).len())))?)?;
    g.set(T::TABLE, t)
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    table::<PostZone>(lua, g)?;
    table::<FogZone>(lua, g)?;
    table::<spark_core::view::CameraView>(lua, g)?;
    g.get::<Table>(FogZone::TABLE)?.set("max", MAX_FOG_ZONES)
}
