//! Luau: `Solid` makes and reshapes forms of flat faces, `obj:solid()` is the component that shows one.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, UserDataRef, Value};
use spark_core::solid::{self, Face, Solid, SolidShape};
use spark_core::{Mat4, MeshData, ObjectId, Quat, Vec2, Vec3, World};
use spark_reflect::Reflect;

use crate::convert::*;
use crate::types::{LuaMesh, Obj};

/// A form a script works on. It is not on screen until an object gets it.
#[derive(Clone)]
struct LuaShape(SolidShape);

/// The component of an object.
#[derive(Clone, Copy)]
struct LuaSolid(ObjectId);

fn none() -> mlua::Error {
    rt("solid: the object is none (obj:solid({ shape = Solid.box(vec3(1, 1, 1)) }) makes it one)")
}

fn say<R>(what: &str, r: Result<R, String>) -> LuaResult<R> {
    r.map_err(|e| rt(format!("{what}: {e}")))
}

fn read<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&World, &Solid) -> LuaResult<R>) -> LuaResult<R> {
    with(lua, |w| f(w, w.scene.get(id).ok_or_else(dead)?.solid.as_ref().ok_or_else(none)?))
}

fn edit<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Solid) -> LuaResult<R>) -> LuaResult<R> {
    with(lua, |w| f(w.scene.get_mut(id).ok_or_else(dead)?.solid.as_mut().ok_or_else(none)?))
}

/// A number of a face from Luau, counted from 1.
fn to_face(shape: &SolidShape, v: f32, what: &str) -> LuaResult<usize> {
    let count = shape.faces.len();
    if v.fract() == 0.0 && v >= 1.0 && v <= count as f32 {
        return Ok(v as usize - 1);
    }
    Err(rt(format!("{what}: a face is a whole number from 1 to {count}, got {v}")))
}

/// One face or a list of them.
fn to_faces(shape: &SolidShape, v: &Value, what: &str) -> LuaResult<Vec<usize>> {
    match v {
        Value::Table(t) => t.sequence_values::<Value>().map(|v| to_face(shape, to_num(&v?, what)?, what)).collect(),
        Value::Nil => Err(rt(format!("{what}: expected a face or a list of faces"))),
        v => Ok(vec![to_face(shape, to_num(v, what)?, what)?]),
    }
}

fn to_points(v: &Table, what: &str) -> LuaResult<Vec<Vec3>> {
    v.sequence_values::<Value>().map(|p| to_vec3(&p?, what)).collect()
}

fn to_sides(v: Option<f32>, what: &str) -> LuaResult<u32> {
    match v {
        None => Ok(16),
        Some(n) if n.fract() == 0.0 && (3.0..=solid::MAX_CORNERS as f32).contains(&n) => Ok(n as u32),
        Some(n) => Err(rt(format!("{what}: expected a whole number from 3 to {}, got {n}", solid::MAX_CORNERS))),
    }
}

fn place(position: &Value, rotation: &Value, scale: &Value, what: &str) -> LuaResult<Mat4> {
    let or = |v: &Value, other: Vec3| if v.is_nil() { Ok(other) } else { to_vec3(v, what) };
    let scale = match scale {
        Value::Nil => Vec3::ONE,
        Value::Vector(_) => to_vec3(scale, what)?,
        v => Vec3::splat(to_num(v, what)?),
    };
    if scale.abs().min_element() < 1e-6 {
        return Err(rt(format!("{what}: the scale is zero")));
    }
    let turn = if rotation.is_nil() { Quat::IDENTITY } else { from_euler(to_vec3(rotation, what)?) };
    Ok(Mat4::from_scale_rotation_translation(scale, turn, or(position, Vec3::ZERO)?))
}

impl UserData for LuaShape {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("faces", |_, this| Ok(this.0.faces.len()));
        f.add_field_method_get("closed", |_, this| Ok(this.0.is_closed()));
        f.add_field_method_get("points", |lua, this| lua.create_sequence_from(this.0.points.iter().map(|p| vv(*p))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Eq, |_, this, other: UserDataRef<Self>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("SolidShape({} points, {} faces)", this.0.points.len(), this.0.faces.len()))
        });
        look(m);
        reshape(m);
        texture(m);
        m.add_method("copy", |_, this, ()| Ok(this.clone()));
        m.add_method("to_text", |_, this, ()| Ok(this.0.encode().join("\n")));
        m.add_method("mesh", |lua, this, (ONum(tile), ONum(smooth)): (ONum, ONum)| {
            let tile = positive(tile.unwrap_or(1.0), "shape:mesh tile")?;
            let parts = say("shape:mesh", solid::meshes(&this.0, tile, smooth.unwrap_or(0.0)))?;
            let mut all = MeshData::default();
            for part in parts.into_values() {
                let first = all.vertices.len() as u32;
                all.vertices.extend(part.vertices);
                all.indices.extend(part.indices.iter().map(|i| i + first));
            }
            with(lua, |w| Ok(LuaMesh::new(w.add_mesh(all))))
        });
    }
}

/// What a script can ask about the faces.
fn look<M: UserDataMethods<LuaShape>>(m: &mut M) {
    m.add_method("normal", |_, this, Num(f): Num| Ok(vv(this.0.normal(to_face(&this.0, f, "shape:normal")?))));
    m.add_method("center", |_, this, Num(f): Num| Ok(vv(this.0.center(to_face(&this.0, f, "shape:center")?))));
    m.add_method("corners", |lua, this, Num(f): Num| {
        let f = to_face(&this.0, f, "shape:corners")?;
        lua.create_sequence_from(this.0.faces[f].corners.iter().map(|c| c + 1))
    });
    m.add_method("facing", |lua, this, (dir, ONum(angle)): (Value, ONum)| {
        let dir = to_vec3(&dir, "shape:facing")?.normalize_or_zero();
        if dir == Vec3::ZERO {
            return Err(rt("shape:facing: the direction has no length"));
        }
        let least = angle.unwrap_or(0.1).clamp(0.0, 180.0_f32.to_radians()).cos() - 1e-5;
        lua.create_sequence_from((0..this.0.faces.len()).filter(|f| this.0.normal(*f).dot(dir) >= least).map(|f| f + 1))
    });
    m.add_method("raycast", |_, this, (origin, dir): (Value, Value)| {
        let what = "shape:raycast";
        let hit = this.0.raycast(to_vec3(&origin, what)?, to_vec3(&dir, what)?.normalize_or_zero(), f32::MAX);
        Ok(hit.map_or((None, None), |(f, d)| (Some(f + 1), Some(d))))
    });
    m.add_method("bounds", |_, this, ()| {
        let b = this.0.bounds();
        Ok(if b.is_empty() { (None, None) } else { (Some(vv(b.min)), Some(vv(b.max))) })
    });
}

fn reshape<M: UserDataMethods<LuaShape>>(m: &mut M) {
    type Change = fn(&mut SolidShape, &[usize], f32) -> Result<(), String>;
    let all: [(&'static str, &'static str, Change); 3] = [
        ("push", "shape:push", SolidShape::push),
        ("extrude", "shape:extrude", SolidShape::extrude),
        ("inset", "shape:inset", SolidShape::inset),
    ];
    for (name, what, change) in all {
        m.add_method_mut(name, move |_, this, (faces, Num(by)): (Value, Num)| {
            let faces = to_faces(&this.0, &faces, what)?;
            // A failed change leaves the shape as it was.
            let mut new = this.0.clone();
            say(what, change(&mut new, &faces, by).and_then(|()| new.check()))?;
            this.0 = new;
            Ok(())
        });
    }
    for (name, what, cut) in [("split", "shape:split", false), ("slice", "shape:slice", true)] {
        m.add_method_mut(name, move |_, this, (point, normal): (Value, Value)| {
            let (point, normal) = (to_vec3(&point, what)?, to_vec3(&normal, what)?);
            let mut new = this.0.clone();
            say(what, if cut { new.slice(point, normal) } else { new.split(point, normal) })?;
            this.0 = new;
            Ok(())
        });
    }
    m.add_method_mut("hollow", |_, this, Num(wall): Num| {
        let mut new = this.0.clone();
        say("shape:hollow", new.hollow(wall))?;
        this.0 = new;
        Ok(())
    });
    m.add_method_mut("delete", |_, this, faces: Value| {
        let faces = to_faces(&this.0, &faces, "shape:delete")?;
        say("shape:delete", this.0.delete(&faces))
    });
    m.add_method_mut("fill", |_, this, ()| Ok(this.0.fill()));
    m.add_method_mut("flip", |_, this, ()| {
        this.0.flip();
        Ok(())
    });
    m.add_method_mut("move_point", |_, this, (Num(point), by): (Num, Value)| {
        let (what, count) = ("shape:move_point", this.0.points.len());
        if point.fract() != 0.0 || point < 1.0 || point > count as f32 {
            return Err(rt(format!("{what}: a point is a whole number from 1 to {count}, got {point}")));
        }
        let mut new = this.0.clone();
        new.move_points(&[point as u32 - 1], to_vec3(&by, what)?);
        say(what, new.check())?;
        this.0 = new;
        Ok(())
    });
    m.add_method_mut("transform", |_, this, (position, rotation, scale): (Value, Value, Value)| {
        let what = "shape:transform";
        let mut new = this.0.clone();
        new.transform(&place(&position, &rotation, &scale, what)?);
        say(what, new.check())?;
        this.0 = new;
        Ok(())
    });
    m.add_method_mut("append", |_, this, other: Value| {
        // Appending a shape to itself doubles it.
        let other = match &other {
            Value::UserData(u) => u.borrow::<LuaShape>().map(|s| s.0.clone()).unwrap_or_else(|_| this.0.clone()),
            v => return Err(rt(format!("shape:append: expected a SolidShape, got {}", v.type_name()))),
        };
        let mut new = this.0.clone();
        new.append(&other);
        say("shape:append", new.check())?;
        this.0 = new;
        Ok(())
    });
}

fn texture<M: UserDataMethods<LuaShape>>(m: &mut M) {
    m.add_method_mut("paint", |_, this, (faces, Num(paint)): (Value, Num)| {
        let faces = to_faces(&this.0, &faces, "shape:paint")?;
        if paint.fract() != 0.0 || !(0.0..=1000.0).contains(&paint) {
            return Err(rt(format!("shape:paint: expected 0 (the material of the object) or the number of a paint, got {paint}")));
        }
        faces.into_iter().for_each(|f| this.0.faces[f].paint = paint as u32);
        Ok(())
    });
    m.add_method_mut("texture", |_, this, (faces, opts): (Value, Table)| {
        let what = "shape:texture";
        let faces = to_faces(&this.0, &faces, what)?;
        check_table_keys(&opts, what, &["shift", "turn", "scale"])?;
        let pair = |key: &str| opts.get::<Value>(key).and_then(|v| if v.is_nil() { Ok(None) } else { to_vec2(&v, what).map(Some) });
        let (shift, scale) = (pair("shift")?, pair("scale")?);
        let turn = opts.get::<Option<Num>>("turn")?.map(|n| n.0.to_degrees());
        for f in faces {
            let f = &mut this.0.faces[f];
            f.shift = shift.unwrap_or(f.shift);
            f.scale = scale.unwrap_or(f.scale);
            f.turn = turn.unwrap_or(f.turn);
        }
        Ok(())
    });
}

fn prop(v: &Value, what: &str) -> LuaResult<spark_reflect::Value> {
    crate::object_scripts::lua_to_prop(v, what, 0)
}

/// Fields of the component from a table. Colours may be names, as everywhere else.
fn fields(t: &Table, what: &str) -> LuaResult<spark_reflect::Value> {
    use spark_reflect::Value as Prop;
    let mut all = Vec::new();
    for pair in t.pairs::<String, Value>() {
        let (key, v) = pair?;
        match (key.as_str(), &v) {
            ("shape", _) => {}
            ("color" | "emissive", v) => {
                let c = to_color(v, what)?;
                all.push((key, Prop::Color([c.r, c.g, c.b, c.a])));
            }
            ("paints", Value::Table(list)) => {
                let list = list.sequence_values::<Table>().map(|p| fields(&p?, "solid.paints")).collect::<LuaResult<_>>()?;
                all.push((key, Prop::List(list)));
            }
            _ => all.push((key, prop(&v, what)?)),
        }
    }
    Ok(Prop::Map(all))
}

impl UserData for LuaSolid {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        for name in ["mode", "tile", "smooth", "paints"] {
            f.add_field_method_get(name, move |lua, this| {
                let value = read(lua, this.0, |_, s| s.get(name).map_err(|e| rt(e.to_string())))?;
                crate::object_scripts::prop_to_lua(lua, &value)
            });
            f.add_field_method_set(name, move |lua, this, v: Value| {
                let what = format!("solid.{name}");
                let value = match (name, &v) {
                    ("paints", Value::Table(_)) => {
                        let t = lua.create_table()?;
                        t.raw_set("paints", v)?;
                        match fields(&t, &what)? {
                            spark_reflect::Value::Map(mut m) => m.remove(0).1,
                            other => other,
                        }
                    }
                    _ => prop(&v, &what)?,
                };
                edit(lua, this.0, |s| s.set(name, value).map_err(|e| rt(format!("{what}: {e}"))))
            });
        }
        f.add_field_method_get("shape", |lua, this| read(lua, this.0, |_, s| Ok(LuaShape(SolidShape::clone(&s.shape)))));
        f.add_field_method_set("shape", |lua, this, shape: UserDataRef<LuaShape>| {
            edit(lua, this.0, |s| {
                s.shape = shape.0.clone().into();
                Ok(())
            })
        });
        f.add_field_method_get("problem", |lua, this| {
            read(lua, this.0, |_, _| Ok(()))?;
            with(lua, |w| {
                solid::sync(w);
                Ok(w.solids.problem(this.0).map(str::to_string))
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Eq, |_, this, other: UserDataRef<Self>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Solid"));
        m.add_method("edit", |lua, this, change: mlua::Function| {
            let shape = lua.create_userdata(read(lua, this.0, |_, s| Ok(LuaShape(SolidShape::clone(&s.shape))))?)?;
            crate::debugger::call::<()>(lua, &change, shape.clone())?;
            let new = shape.borrow::<LuaShape>()?.0.clone();
            edit(lua, this.0, |s| {
                s.shape = new.into();
                Ok(())
            })
        });
        m.add_method("raycast", |lua, this, (origin, dir, ONum(max)): (Value, Value, ONum)| {
            let what = "solid:raycast";
            let (origin, dir) = (to_vec3(&origin, what)?, to_vec3(&dir, what)?.normalize_or_zero());
            let max = positive(max.unwrap_or(1000.0), what)?;
            read(lua, this.0, |_, _| Ok(()))?;
            let found = with(lua, |w| {
                solid::sync(w);
                let m = w.scene.world_matrix(this.0);
                if dir == Vec3::ZERO || m.determinant() == 0.0 {
                    return Ok(None);
                }
                let inverse = m.inverse();
                let hit =
                    w.solids.body(this.0).and_then(|b| b.raycast(inverse.transform_point3(origin), inverse.transform_vector3(dir), max));
                Ok(hit.map(|h| (h, inverse.transpose().transform_vector3(h.normal).normalize_or_zero())))
            })?;
            let Some((hit, normal)) = found else { return Ok(Value::Nil) };
            let t = lua.create_table()?;
            t.raw_set("point", vv(origin + dir * hit.distance))?;
            t.raw_set("normal", vv(normal))?;
            t.raw_set("distance", hit.distance)?;
            t.raw_set("paint", hit.paint)?;
            t.raw_set("face", hit.face.map(|f| f + 1))?;
            Ok(Value::Table(t))
        });
        m.add_method("bake", |lua, this, ()| {
            read(lua, this.0, |_, _| Ok(()))?;
            with(lua, |w| {
                let shape = say("solid:bake", solid::bake(w, this.0))?;
                let parts: Vec<ObjectId> = w.scene.children(this.0).into_iter().filter(|c| solid::is_part(&w.scene, *c)).collect();
                for part in parts {
                    w.destroy_object(part);
                }
                if let Some(s) = w.scene.get_mut(this.0).and_then(|o| o.solid.as_mut()) {
                    s.shape = shape.into();
                }
                Ok(())
            })
        });
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    m.add_method("solid", |lua: &Lua, this, spec: Option<Value>| {
        let made = match spec {
            None | Some(Value::Nil) => None,
            Some(Value::UserData(u)) => {
                let shape = u.borrow::<LuaShape>().map_err(|_| rt("solid: expected a SolidShape or a table"))?;
                Some(Solid { shape: shape.0.clone().into(), ..Solid::default() })
            }
            Some(Value::Table(t)) => {
                let shape: Option<UserDataRef<LuaShape>> = t.get("shape")?;
                let mut made = Solid::from_value(&fields(&t, "solid")?).map_err(|e| rt(format!("solid: {e}")))?;
                if let Some(shape) = shape {
                    made.shape = shape.0.clone().into();
                }
                Some(made)
            }
            Some(v) => return Err(rt(format!("solid: expected a SolidShape or a table, got {}", v.type_name()))),
        };
        with(lua, |w| {
            let o = w.scene.get_mut(this.0).ok_or_else(dead)?;
            match made {
                Some(made) => o.solid = Some(made),
                None if o.solid.is_none() => return Err(none()),
                None => {}
            }
            Ok(LuaSolid(this.0))
        })
    });
}

/// `Solid`: the shapes to start from.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("box", lua.create_function(|_, size: Value| Ok(LuaShape(say("Solid.box", SolidShape::cuboid(to_vec3(&size, "Solid.box")?))?)))?)?;
    type Round = fn(Vec3, u32) -> Result<SolidShape, String>;
    let round: [(&str, &'static str, Round); 3] = [
        ("cylinder", "Solid.cylinder", SolidShape::cylinder),
        ("cone", "Solid.cone", SolidShape::cone),
        ("sphere", "Solid.sphere", SolidShape::sphere),
    ];
    for (name, what, make) in round {
        let f = move |_: &Lua, (size, ONum(sides)): (Value, ONum)| {
            Ok(LuaShape(say(what, make(to_vec3(&size, what)?, to_sides(sides, what)?))?))
        };
        t.set(name, lua.create_function(f)?)?;
    }
    let wedge = |_: &Lua, size: Value| Ok(LuaShape(say("Solid.wedge", SolidShape::wedge(to_vec3(&size, "Solid.wedge")?))?));
    t.set("wedge", lua.create_function(wedge)?)?;
    let stairs = |_: &Lua, (size, steps): (Value, Option<u32>)| {
        let what = "Solid.stairs";
        let size = to_vec3(&size, what)?;
        // A step is about as high as people build them.
        let steps = steps.unwrap_or_else(|| (size.y.abs() / 0.18).round().clamp(1.0, 100.0) as u32);
        Ok(LuaShape(say(what, SolidShape::stairs(size, whole_in_range(steps, 1, 100, what)?))?))
    };
    t.set("stairs", lua.create_function(stairs)?)?;
    let arch = |_: &Lua, (size, ONum(wall), ONum(sides)): (Value, ONum, ONum)| {
        let what = "Solid.arch";
        let size = to_vec3(&size, what)?;
        let wall = positive(wall.unwrap_or(size.x.abs() * 0.15), what)?;
        Ok(LuaShape(say(what, SolidShape::arch(size, wall, to_sides(sides, what)?))?))
    };
    t.set("arch", lua.create_function(arch)?)?;
    let prism = |_: &Lua, (outline, Num(height)): (Table, Num)| {
        let what = "Solid.prism";
        let line: Vec<Vec2> = to_points(&outline, what)?.iter().map(|p| Vec2::new(p.x, p.z)).collect();
        Ok(LuaShape(say(what, SolidShape::prism(&line, height))?))
    };
    t.set("prism", lua.create_function(prism)?)?;
    let custom = |_: &Lua, (points, faces): (Table, Table)| {
        let what = "Solid.custom";
        let mut shape = SolidShape { points: to_points(&points, what)?, faces: Vec::new() };
        let count = shape.points.len();
        for face in faces.sequence_values::<Vec<f32>>() {
            let corner = |c: f32| {
                let ok = c.fract() == 0.0 && c >= 1.0 && c <= count as f32;
                ok.then(|| c as u32 - 1).ok_or_else(|| rt(format!("{what}: a corner is a whole number from 1 to {count}, got {c}")))
            };
            shape.faces.push(Face::new(face?.into_iter().map(corner).collect::<LuaResult<_>>()?));
        }
        say(what, shape.check())?;
        Ok(LuaShape(shape))
    };
    t.set("custom", lua.create_function(custom)?)?;
    let from_text = |_: &Lua, text: String| Ok(LuaShape(say("Solid.from_text", SolidShape::decode(&text.lines().collect::<Vec<_>>()))?));
    t.set("from_text", lua.create_function(from_text)?)?;
    g.set("Solid", t)
}
