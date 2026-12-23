//! `soft.attach(obj, { ... })`: jelly, rubber and balloons (see `spark_core::soft`). The handle reads and changes the
//! object's `soft_body` component; pushes and pins reach the body at the next fixed step.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::soft::{self, SoftBody, SoftCommand};
use spark_core::{ObjectId, World};
use spark_reflect::Reflect;

use crate::convert::*;
use crate::types::Obj;

/// Around a point that is named without a radius.
const RADIUS: f32 = 0.25;

fn object(v: &Value, what: &str) -> LuaResult<ObjectId> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        return Ok(o.0);
    }
    Err(rt(format!("{what}: expected an object, got {}", v.type_name())))
}

fn attach(lua: &Lua, (obj, spec): (Value, Option<Table>)) -> LuaResult<LuaSoft> {
    let id = object(&obj, "soft.attach")?;
    let spec = match spec {
        Some(t) => {
            let value = crate::object_scripts::lua_to_prop(&Value::Table(t), "soft.attach", 0)?;
            SoftBody::from_value(&value).map_err(|e| rt(format!("soft.attach: {e}")))?
        }
        None => SoftBody::default(),
    };
    with(lua, |w| soft::attach(w, id, spec).map_err(rt))?;
    Ok(LuaSoft(id))
}

fn of(lua: &Lua, obj: Value) -> LuaResult<LuaSoft> {
    let id = object(&obj, "soft.of")?;
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        if o.soft_body.is_none() {
            let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
            return Err(rt(format!("soft.of: '{name}' is not soft; use soft.attach(obj, {{ ... }}) or a [node.soft_body] table")));
        }
        Ok(LuaSoft(id))
    })
}

/// Handle of a soft body.
struct LuaSoft(ObjectId);

impl LuaSoft {
    fn read<R>(&self, lua: &Lua, f: impl FnOnce(&World, &SoftBody) -> R) -> LuaResult<R> {
        with(lua, |w| {
            let o = w.scene.get(self.0).ok_or_else(dead)?;
            let body = o.soft_body.as_ref().ok_or_else(|| rt("the object is not soft any more (call soft.attach again)"))?;
            Ok(f(w, body))
        })
    }

    fn command(&self, lua: &Lua, command: SoftCommand) -> LuaResult<()> {
        self.read(lua, |_, _| ())?;
        with(lua, |w| {
            w.physics_mut().soft.command(self.0, command);
            Ok(())
        })
    }
}

impl UserData for LuaSoft {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        for name in ["stiffness", "damping", "pressure", "plastic", "friction", "bounciness"] {
            f.add_field_method_get(name, move |lua, this| {
                let value = this.read(lua, |_, b| b.get(name))?.map_err(|e| rt(e.to_string()))?;
                crate::object_scripts::prop_to_lua(lua, &value)
            });
            f.add_field_method_set(name, move |lua, this, v: Value| {
                let what = format!("soft.{name}");
                let value = crate::object_scripts::lua_to_prop(&v, &what, 0)?;
                this.read(lua, |_, _| ())?;
                with(lua, |w| match w.scene.get_mut(this.0).and_then(|o| o.soft_body.as_mut()) {
                    Some(b) => b.set(name, value).map_err(|e| rt(format!("{what}: {e}"))),
                    None => Err(dead()),
                })
            });
        }
        f.add_field_method_get("volume", |lua, this| this.read(lua, |w, _| w.physics().soft.state(this.0).volume));
        f.add_field_method_get("resting", |lua, this| this.read(lua, |w, _| w.physics().soft.state(this.0).resting));
        f.add_field_method_get("velocity", |lua, this| this.read(lua, |w, _| vv(w.physics().soft.state(this.0).velocity)));
        f.add_field_method_set("velocity", |lua, this, v: Value| {
            let v = to_vec3(&v, "soft.velocity")?;
            this.command(lua, SoftCommand::Velocity(v))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaSoft>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("SoftBody"));
        m.add_method("push", |lua, this, (impulse, point, radius): (Value, Option<Value>, Option<f32>)| {
            let impulse = to_vec3(&impulse, "soft:push impulse")?;
            let radius = positive(radius.unwrap_or(RADIUS), "soft:push radius")?;
            let at = point.map(|p| to_vec3(&p, "soft:push point")).transpose()?.map(|p| (p, radius));
            this.command(lua, SoftCommand::Push { impulse, at })
        });
        m.add_method("pin", |lua, this, (point, radius, to): (Value, Option<f32>, Option<Value>)| {
            let point = to_vec3(&point, "soft:pin point")?;
            let radius = non_negative(radius.unwrap_or(RADIUS), "soft:pin radius")?;
            let to = to.map(|t| object(&t, "soft:pin object")).transpose()?;
            this.command(lua, SoftCommand::Pin { point, radius, to })
        });
        m.add_method("unpin", |lua, this, ()| this.command(lua, SoftCommand::Unpin));
        m.add_method("reset", |lua, this, ()| this.command(lua, SoftCommand::Reset));
        m.add_method("detach", |lua, this, ()| {
            with(lua, |w| {
                w.scene.get_mut(this.0).ok_or_else(dead)?.soft_body = None;
                Ok(())
            })
        });
    }
}

/// Registers the `soft` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let soft = lua.create_table()?;
    soft.set("attach", lua.create_function(attach)?)?;
    soft.set("of", lua.create_function(of)?)?;
    g.set("soft", soft)
}
