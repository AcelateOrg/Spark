//! `hair.grow(obj, { ... })`, `hair.fur`, `hair.strands`: hair and fur on a mesh (see `spark_core::hair`). The handle
//! reads and changes the `hair` component of the object, so a saved scene keeps the look.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::hair::{Hair, HairComponent};
use spark_core::{ObjectId, Vec3, World};
use spark_reflect::{FieldType, Reflect};

use crate::convert::*;
use crate::trail::object;
use crate::types::LuaColor;

type Data = spark_reflect::Value;

fn fields() -> impl Iterator<Item = &'static spark_reflect::FieldInfo> {
    HairComponent::type_info().fields.iter()
}

fn to_field(v: &Value, ty: FieldType, what: &str) -> LuaResult<Data> {
    Ok(match ty {
        FieldType::Color => {
            let c = to_color(v, what)?;
            Data::Color([c.r, c.g, c.b, c.a])
        }
        FieldType::Vec3 => Data::Vec3(to_vec3(v, what)?.to_array()),
        _ => crate::object_scripts::lua_to_prop(v, what, 0)?,
    })
}

/// Changes `spec` by a table of options. Returns the colliders in it.
fn parse(w: &World, spec: &mut HairComponent, t: &Table, what: &str) -> LuaResult<Option<Vec<spark_core::cloth::ClothCollider>>> {
    let allowed: Vec<&str> = fields().map(|f| f.name).chain(["colliders"]).collect();
    check_table_keys(t, what, &allowed)?;
    for f in fields() {
        let v = t.get::<Value>(f.name)?;
        if !v.is_nil() {
            let at = format!("{what}.{}", f.name);
            spec.set(f.name, to_field(&v, f.ty, &at)?).map_err(|e| rt(format!("{what}: {e}")))?;
        }
    }
    let v = t.get::<Value>("colliders")?;
    if v.is_nil() { Ok(None) } else { crate::cloth::collider_list(w, &v, what).map(Some) }
}

fn put(
    lua: &Lua,
    obj: &Value,
    (mut spec, curves): (HairComponent, Option<Vec<Vec<Vec3>>>),
    opts: Option<Table>,
    what: &str,
) -> LuaResult<LuaHair> {
    let id = object(obj, what)?;
    with(lua, |w| {
        if !w.scene.contains(id) {
            return Err(dead());
        }
        let colliders = opts.map(|t| parse(w, &mut spec, &t, what)).transpose()?.flatten();
        w.hairs.set_curves(id, curves);
        w.hairs.set_colliders(id, colliders.unwrap_or_default());
        w.scene.get_mut(id).ok_or_else(dead)?.hair = Some(Box::new(spec));
        Ok(LuaHair(id))
    })
}

fn grow(lua: &Lua, (obj, opts): (Value, Option<Table>)) -> LuaResult<LuaHair> {
    put(lua, &obj, (HairComponent::default(), None), opts, "hair.grow")
}

fn fur(lua: &Lua, (obj, opts): (Value, Option<Table>)) -> LuaResult<LuaHair> {
    put(lua, &obj, (HairComponent::fur(), None), opts, "hair.fur")
}

fn strands(lua: &Lua, (obj, list, opts): (Value, Vec<Table>, Option<Table>)) -> LuaResult<LuaHair> {
    let what = "hair.strands";
    let mut curves = Vec::with_capacity(list.len());
    for (i, strand) in list.iter().enumerate() {
        let at = format!("{what}: strand {}", i + 1);
        let points = strand.sequence_values::<Value>().map(|p| to_vec3(&p?, &at)).collect::<LuaResult<Vec<Vec3>>>()?;
        if points.len() < 2 {
            return Err(rt(format!("{at}: expected at least 2 points, got {}", points.len())));
        }
        curves.push(points);
    }
    if curves.is_empty() {
        return Err(rt(format!("{what}: expected a list of strands, each a list of points from its root to its tip")));
    }
    // As many as were given, unless the options ask for more between them.
    put(lua, &obj, (HairComponent { count: 0, ..HairComponent::default() }, Some(curves)), opts, what)
}

fn stale() -> mlua::Error {
    rt("the object has no hair (grow some with hair.grow(obj, { ... }) or give it a [node.hair] table)")
}

fn of(lua: &Lua, obj: Value) -> LuaResult<LuaHair> {
    let id = object(&obj, "hair.of")?;
    with(lua, |w| w.scene.get(id).ok_or_else(dead)?.hair.as_ref().map(|_| LuaHair(id)).ok_or_else(stale))
}

/// Handle of the hair of an object.
struct LuaHair(ObjectId);

impl LuaHair {
    fn read<R>(&self, lua: &Lua, f: impl FnOnce(&HairComponent) -> R) -> LuaResult<R> {
        with(lua, |w| Ok(f(w.scene.get(self.0).ok_or_else(dead)?.hair.as_deref().ok_or_else(stale)?)))
    }

    /// What it grew into; nothing before the first frame.
    fn grown<R>(&self, lua: &Lua, f: impl FnOnce(&World, &Hair) -> R) -> LuaResult<Option<R>> {
        self.read(lua, |_| ())?;
        with(lua, |w| Ok(w.hairs.get(self.0).map(|h| f(w, h))))
    }
}

impl UserData for LuaHair {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        for info in fields() {
            f.add_field_method_get(info.name, move |lua, this| {
                let value = this.read(lua, |s| s.get(info.name))?.map_err(|e| rt(e.to_string()))?;
                match value {
                    Data::Color([r, g, b, a]) => lua.create_userdata(LuaColor(spark_core::Color::rgba(r, g, b, a))).map(Value::UserData),
                    other => crate::object_scripts::prop_to_lua(lua, &other),
                }
            });
            f.add_field_method_set(info.name, move |lua, this, v: Value| {
                let what = format!("hair.{}", info.name);
                let value = to_field(&v, info.ty, &what)?;
                with(lua, |w| {
                    let spec = w.scene.get_mut(this.0).ok_or_else(dead)?.hair.as_deref_mut().ok_or_else(stale)?;
                    spec.set(info.name, value).map_err(|e| rt(format!("{what}: {e}")))
                })
            });
        }
        f.add_field_method_get("strands", |lua, this| Ok(this.grown(lua, |_, h| h.groom.roots.len())?.unwrap_or(0)));
        f.add_field_method_get("points", |lua, this| {
            let points = this.grown(lua, |w, h| {
                let place = w.scene.world_matrix(h.target);
                h.guide_points().map(|p| vv(place.transform_point3(p))).collect::<Vec<_>>()
            })?;
            lua.create_sequence_from(points.unwrap_or_default())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("collide_with", |lua, this, list: Value| {
            this.read(lua, |_| ())?;
            with(lua, |w| {
                let list = crate::cloth::collider_list(w, &list, "hair:collide_with")?;
                w.hairs.set_colliders(this.0, list);
                Ok(())
            })
        });
        m.add_method("reset", |lua, this, ()| {
            this.read(lua, |_| ())?;
            with(lua, |w| {
                if let Some(h) = w.hairs.get_mut(this.0) {
                    h.reset();
                }
                Ok(())
            })
        });
        m.add_method("remove", |lua, this, ()| {
            with(lua, |w| {
                let gone = w.scene.get_mut(this.0).ok_or_else(dead)?.hair.take().is_some();
                w.hairs.set_curves(this.0, None);
                w.hairs.set_colliders(this.0, Vec::new());
                Ok(gone)
            })
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaHair>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Hair"));
    }
}

/// Registers the `hair` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let hair = lua.create_table()?;
    hair.set("grow", lua.create_function(grow)?)?;
    hair.set("fur", lua.create_function(fur)?)?;
    hair.set("strands", lua.create_function(strands)?)?;
    hair.set("of", lua.create_function(of)?)?;
    g.set("hair", hair)
}
