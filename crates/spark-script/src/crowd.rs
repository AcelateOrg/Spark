//! `crowd.create(model, { ... })`: thousands of people in a few draw calls (see `spark_core::crowd`).
//!
//! ```lua
//! local people = crowd.create("man.glb", { idle = "idle", walk = "walk" })
//! local one = people:add(vec3(3, 0, 5), { color = "#c96" })
//! people:walk(one, { vec3(10, 0, 5), vec3(10, 0, 20) })
//! ```

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::crowd::{Crowd, CrowdOptions, Person};
use spark_core::{ObjectId, Vec3, World};

use crate::convert::*;
use crate::types::Obj;

const KEYS: &[&str] =
    &["clips", "idle", "walk", "walk_speed", "radius", "terrain", "front", "distance", "thin_from", "shadow_distance", "cell"];
const ADD_KEYS: &[&str] = &["rotation", "scale", "color"];
/// People one `add` call may bring.
const MAX_ADD: usize = 200_000;

struct LuaCrowd(ObjectId);

impl LuaCrowd {
    fn crowd<'w>(&self, w: &'w mut World) -> LuaResult<&'w mut Crowd> {
        w.crowds.get_mut(self.0).filter(|_| w.scene.contains(self.0)).ok_or_else(|| rt("the crowd was destroyed"))
    }

    /// A point of the world as the crowd counts it.
    fn local(&self, w: &World, at: &Value, what: &str) -> LuaResult<Vec3> {
        let at = finite_vec(to_vec3(at, what)?, what)?;
        if !w.scene.contains(self.0) {
            return Err(rt("the crowd was destroyed"));
        }
        Ok(w.scene.world_matrix(self.0).inverse().transform_point3(at))
    }

    /// The people a call is about: one number, a list of them, or nil for everybody. Numbers count from 1.
    fn ids(&self, w: &mut World, who: &Value, what: &str) -> LuaResult<Vec<u32>> {
        let crowd = self.crowd(w)?;
        let one = |v: &Value| -> LuaResult<u32> {
            let n = to_num(v, what)?;
            let id = (n >= 1.0 && n.fract() == 0.0).then(|| n as u32 - 1);
            id.filter(|&id| crowd.person(id).is_some()).ok_or_else(|| rt(format!("{what}: nobody has the number {n}")))
        };
        match who {
            Value::Nil => Ok(crowd.people().map(|p| p.0).collect()),
            Value::Table(t) => t.sequence_values::<Value>().map(|v| one(&v?)).collect(),
            v => Ok(vec![one(v)?]),
        }
    }
}

fn person(lua: &LuaCrowd, w: &World, at: &Value, opts: Option<&Table>, what: &str) -> LuaResult<Person> {
    let mut p = Person::new(lua.local(w, at, what)?);
    let Some(t) = opts else { return Ok(p) };
    check_table_keys(t, what, ADD_KEYS)?;
    let get = |key: &str| -> LuaResult<Option<Value>> { Ok(Some(t.get::<Value>(key)?).filter(|v| !v.is_nil())) };
    if let Some(v) = get("rotation")? {
        p.yaw = to_num(&v, &format!("{what}.rotation"))?;
    }
    if let Some(v) = get("scale")? {
        p.scale = positive(to_num(&v, &format!("{what}.scale"))?, &format!("{what}.scale"))?;
    }
    if let Some(v) = get("color")? {
        p.color = to_color(&v, &format!("{what}.color"))?;
    }
    Ok(p)
}

impl UserData for LuaCrowd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(this.crowd(w)?.len() as u32)));
        f.add_field_method_get("object", |lua, this| {
            with(lua, |w| {
                this.crowd(w)?;
                Ok(Obj(this.0))
            })
        });
        f.add_field_method_get("clips", |lua, this| {
            with(lua, |w| Ok(this.crowd(w)?.clips().iter().map(|c| c.name.clone()).collect::<Vec<_>>()))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("add", |lua, this, (at, opts): (Value, Option<Table>)| {
            const WHAT: &str = "crowd:add";
            with(lua, |w| {
                if let Value::Table(list) = &at {
                    if list.raw_len() > MAX_ADD {
                        return Err(rt(format!("{WHAT}: at most {MAX_ADD} people at once")));
                    }
                    let people = list
                        .sequence_values::<Value>()
                        .map(|v| person(this, w, &v?, opts.as_ref(), WHAT))
                        .collect::<LuaResult<Vec<_>>>()?;
                    let crowd = this.crowd(w)?;
                    let ids = lua.create_sequence_from(people.into_iter().map(|p| crowd.add(p) + 1))?;
                    return Ok(Value::Table(ids));
                }
                let p = person(this, w, &at, opts.as_ref(), WHAT)?;
                Ok(Value::Number(f64::from(this.crowd(w)?.add(p) + 1)))
            })
        });
        m.add_method("remove", |lua, this, who: Value| {
            with(lua, |w| {
                let ids = this.ids(w, &who, "crowd:remove")?;
                let crowd = this.crowd(w)?;
                ids.into_iter().for_each(|id| {
                    crowd.remove(id);
                });
                Ok(())
            })
        });
        m.add_method("clear", |lua, this, ()| {
            with(lua, |w| {
                this.crowd(w)?.clear();
                Ok(())
            })
        });
        m.add_method("walk", |lua, this, (who, way, opts): (Value, Value, Option<Table>)| {
            const WHAT: &str = "crowd:walk";
            let (mut speed, mut round) = (None, false);
            if let Some(t) = &opts {
                check_table_keys(t, WHAT, &["speed", "loop"])?;
                if let v @ (Value::Integer(_) | Value::Number(_)) = t.get("speed")? {
                    speed = Some(positive(to_num(&v, "crowd:walk.speed")?, "crowd:walk.speed")?);
                }
                round = t.get::<Option<bool>>("loop")?.unwrap_or(false);
            }
            with(lua, |w| {
                let points = match &way {
                    Value::Table(t) => t.sequence_values::<Value>().map(|v| this.local(w, &v?, WHAT)).collect::<LuaResult<Vec<_>>>()?,
                    v => vec![this.local(w, v, WHAT)?],
                };
                let ids = this.ids(w, &who, WHAT)?;
                this.crowd(w)?.walk(&ids, points, speed, round);
                Ok(())
            })
        });
        m.add_method("stop", |lua, this, who: Value| {
            with(lua, |w| {
                let ids = this.ids(w, &who, "crowd:stop")?;
                this.crowd(w)?.stop(&ids);
                Ok(())
            })
        });
        m.add_method("play", |lua, this, (who, clip, opts): (Value, Option<String>, Option<Table>)| {
            const WHAT: &str = "crowd:play";
            let (mut fade, mut speed, mut looping) = (0.25, 1.0, true);
            if let Some(t) = &opts {
                check_table_keys(t, WHAT, &["fade", "speed", "loop"])?;
                if let v @ (Value::Integer(_) | Value::Number(_)) = t.get("fade")? {
                    fade = non_negative(to_num(&v, "crowd:play.fade")?, "crowd:play.fade")?;
                }
                if let v @ (Value::Integer(_) | Value::Number(_)) = t.get("speed")? {
                    speed = non_negative(to_num(&v, "crowd:play.speed")?, "crowd:play.speed")?;
                }
                looping = t.get::<Option<bool>>("loop")?.unwrap_or(true);
            }
            with(lua, |w| {
                let ids = this.ids(w, &who, WHAT)?;
                this.crowd(w)?.play(&ids, clip.as_deref(), fade, speed, looping).map_err(|e| rt(format!("{WHAT}: {e}")))
            })
        });
        m.add_method("place", |lua, this, (who, at, rotation): (Value, Value, Option<Num>)| {
            with(lua, |w| {
                let at = this.local(w, &at, "crowd:place")?;
                for id in this.ids(w, &who, "crowd:place")? {
                    this.crowd(w)?.place(id, at, rotation.as_ref().map(|r| r.0));
                }
                Ok(())
            })
        });
        m.add_method("get", |lua, this, who: Value| {
            with(lua, |w| {
                let ids = this.ids(w, &who, "crowd:get")?;
                let place = w.scene.world_matrix(this.0);
                let crowd = this.crowd(w)?;
                let [id] = ids[..] else { return Err(rt("crowd:get: expected the number of one person")) };
                let Some(p) = crowd.person(id) else { return Ok(None) };
                let t = lua.create_table()?;
                t.set("position", vv(place.transform_point3(p.position)))?;
                t.set("velocity", vv(p.velocity()))?;
                t.set("rotation", p.yaw)?;
                t.set("scale", p.scale)?;
                t.set("color", crate::types::LuaColor(p.color))?;
                t.set("walking", p.is_walking())?;
                t.set("clip", crowd.clips()[p.clip as usize].name.as_str())?;
                Ok(Some(t))
            })
        });
        m.add_method("near", |lua, this, (at, Num(radius)): (Value, Num)| {
            let radius = positive(radius, "crowd:near radius")?;
            with(lua, |w| {
                let at = this.local(w, &at, "crowd:near")?;
                Ok(this.crowd(w)?.near(at, radius).into_iter().map(|id| id + 1).collect::<Vec<_>>())
            })
        });
        m.add_method("avoid", |lua, this, (object, Num(radius)): (mlua::UserDataRef<Obj>, Num)| {
            let radius = non_negative(radius, "crowd:avoid radius")?;
            let object = object.0;
            must_exist(lua, object)?;
            with(lua, |w| {
                this.crowd(w)?.avoid(object, radius);
                Ok(())
            })
        });
        m.add_method("destroy", |lua, this, ()| {
            with(lua, |w| {
                if w.scene.contains(this.0) {
                    w.destroy_object(this.0);
                }
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| Ok(format!("Crowd({})", w.crowds.get(this.0).map_or(0, Crowd::len))))
        });
    }
}

fn create(lua: &Lua, (model, opts): (Value, Option<Table>)) -> LuaResult<LuaCrowd> {
    const WHAT: &str = "crowd.create";
    let mut o = CrowdOptions::default();
    if let Some(t) = &opts {
        check_table_keys(t, WHAT, KEYS)?;
        let get = |key: &str| -> LuaResult<Option<(Value, String)>> {
            let v: Value = t.get(key)?;
            Ok((!v.is_nil()).then(|| (v, format!("{WHAT}.{key}"))))
        };
        if let Some((v, at)) = get("clips")? {
            let Value::Table(list) = &v else { return Err(rt(format!("{at}: expected a list of names, got {}", v.type_name()))) };
            o.clips = list.sequence_values::<Value>().map(|v| to_str(&v?, &at)).collect::<LuaResult<_>>()?;
        }
        for (key, slot) in [("idle", &mut o.idle), ("walk", &mut o.walk)] {
            if let Some((v, at)) = get(key)? {
                *slot = Some(to_str(&v, &at)?);
            }
        }
        for (key, slot) in [("walk_speed", &mut o.walk_speed), ("radius", &mut o.radius), ("distance", &mut o.look.distance)] {
            if let Some((v, at)) = get(key)? {
                *slot = positive(to_num(&v, &at)?, &at)?;
            }
        }
        if let Some((v, at)) = get("terrain")? {
            o.terrain = Some(crate::terrain::to_terrain(&v, &at)?);
        }
        if let Some((v, at)) = get("front")? {
            o.front = to_num(&v, &at)?;
        }
        if let Some((v, at)) = get("thin_from")? {
            o.look.thin_from = in_range(to_num(&v, &at)?, 0.0, 1.0, &at, "")?;
        }
        if let Some((v, at)) = get("shadow_distance")? {
            o.look.shadow_distance = non_negative(to_num(&v, &at)?, &at)?;
        }
        if let Some((v, at)) = get("cell")? {
            o.look.cell = in_range(to_num(&v, &at)?, 4.0, 64.0, &at, " m")?;
        }
    }
    with(lua, |w| {
        let id = crate::model::to_model(w, &model, WHAT)?
            .ok_or_else(|| rt(format!("{WHAT}: expected a Model or the path of one, got {}", model.type_name())))?;
        spark_core::crowd::create(w, id, o).map(LuaCrowd).map_err(|e| rt(format!("{WHAT}: {e}")))
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("create", lua.create_function(create)?)?;
    g.set("crowd", t)?;
    Ok(())
}
