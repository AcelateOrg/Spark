//! Lua userdata types: Object, Mesh, Texture, Color, Material, camera, time.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, UserDataRef, Value};
use spark_core::{Color, Material, MeshId, Object, ObjectId, TextureId, Vec3, World};

use crate::convert::*;

/// Handle to a scene object.
#[derive(Clone, Copy)]
pub struct Obj(pub ObjectId);

pub(crate) fn read<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&World, &Object) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let w: &World = w;
        let o = w.scene.get(id).ok_or_else(dead)?;
        Ok(f(w, o))
    })
}

pub(crate) fn write(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Object)) -> LuaResult<()> {
    with(lua, |w| {
        f(w.scene.get_mut(id).ok_or_else(dead)?);
        Ok(())
    })
}

pub(crate) fn to_parent(v: &Value, what: &str) -> LuaResult<Option<ObjectId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::UserData(ud) => Ok(Some(ud.borrow::<Obj>().map_err(|_| rt(format!("{what}: expected an object or nil")))?.0)),
        _ => Err(rt(format!("{what}: expected an object or nil, got {}", v.type_name()))),
    }
}

pub(crate) fn set_parent(w: &mut World, id: ObjectId, parent: Option<ObjectId>) -> LuaResult<()> {
    w.scene.set_parent(id, parent).map_err(rt)
}

/// `nil` / `false` -> none, else a Texture or an image path.
pub(crate) fn to_normal_map(w: &mut World, v: &Value, what: &str) -> LuaResult<Option<TextureId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        _ => crate::draw::texture_of(w, v, what).map(Some),
    }
}

/// `{ {distance, mesh}, ... }` -> LOD levels.
fn to_lod(v: &Value, what: &str) -> LuaResult<Vec<(f32, MeshId)>> {
    let bad = || rt(format!("{what}: expected a list of {{distance, Mesh}} pairs, e.g. {{ {{20, mid}}, {{60, low}} }}"));
    let t = match v {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        _ => return Err(bad()),
    };
    let mut out = Vec::new();
    for level in t.sequence_values::<Value>() {
        let Value::Table(pair) = level? else { return Err(bad()) };
        let d: Value = pair.get(1)?;
        let m: Value = pair.get(2)?;
        let d = to_num(&d, what)?;
        let Value::UserData(ud) = m else { return Err(bad()) };
        let mesh = ud.borrow::<LuaMesh>().map_err(|_| bad())?.0;
        if d < 0.0 {
            return Err(rt(format!("{what}: distances must be 0 or more, got {d}")));
        }
        out.push((d, mesh));
    }
    Ok(out)
}

/// `nil` -> no tags, a list of strings -> tags.
fn to_tags(v: &Value) -> LuaResult<Vec<String>> {
    let bad = || rt("tags: expected a list of strings like { \"enemy\", \"flying\" } or nil");
    let t = match v {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        _ => return Err(bad()),
    };
    let mut out = Vec::new();
    for item in t.sequence_values::<Value>() {
        match item? {
            Value::String(s) => out.push(s.to_string_lossy().to_string()),
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

fn lod_table(lua: &Lua, lod: Vec<(f32, LuaMesh)>) -> LuaResult<Table> {
    let t = lua.create_table()?;
    for (d, m) in lod {
        let pair = lua.create_table()?;
        pair.push(d)?;
        pair.push(m)?;
        t.push(pair)?;
    }
    Ok(t)
}

/// `material.data`: up to 4 numbers, a vector or {x, y, z, w}.
pub(crate) fn to_data(args: &[Value], what: &str) -> LuaResult<[f32; 4]> {
    let mut out = [0.0; 4];
    let mut n = 0;
    let mut push = |x: f32| -> LuaResult<()> {
        if n >= 4 {
            return Err(rt(format!("{what}: at most 4 numbers")));
        }
        out[n] = x;
        n += 1;
        Ok(())
    };
    for a in args {
        match a {
            Value::Vector(v) => {
                push(v.x())?;
                push(v.y())?;
                push(v.z())?;
            }
            Value::Table(t) => {
                for (i, k) in ["x", "y", "z", "w"].iter().enumerate() {
                    let v: Value = t.get(*k)?;
                    let v = if v.is_nil() { t.get(i as i64 + 1)? } else { v };
                    if !v.is_nil() {
                        push(to_num(&v, what)?)?;
                    }
                }
            }
            Value::Nil => {}
            other => push(to_num(other, what)?)?,
        }
    }
    Ok(out)
}

pub(crate) fn data_table(lua: &mlua::Lua, d: [f32; 4]) -> LuaResult<Table> {
    let t = lua.create_table()?;
    for (k, x) in ["x", "y", "z", "w"].iter().zip(d) {
        t.set(*k, x)?;
    }
    Ok(t)
}

/// Error for a key of a spawn table that is not a property: suggests the closest accepted key (`colour` -> `color`).
fn unknown_property(key: &str) -> mlua::Error {
    let names = crate::reflect_bind::prop_names();
    let hint = match crate::names::suggest(key, names.iter().copied()) {
        Some(s) => format!(" (did you mean '{s}'?)"),
        None => String::new(),
    };
    rt(format!("unknown property '{key}'{hint} (allowed: {})", names.join(", ")))
}

/// `spawn(mesh, mat, { position = ..., ... })` property table.
pub(crate) fn apply_props(w: &mut World, id: ObjectId, props: Option<Table>) -> LuaResult<()> {
    let Some(t) = props else { return Ok(()) };
    // Setting metallic or roughness turns PBR on. An explicit flag in the same table wins regardless of pairs() order.
    let mut explicit_pbr = None;
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let what = format!("property '{k}'");
        match k.as_str() {
            // set_parent needs &mut World, so handle it before borrowing the object.
            "parent" => set_parent(w, id, to_parent(&v, &what)?)?,
            // may load a texture: needs the whole world too
            "normal_map" | "orm_map" | "emissive_map" | "height_map" | "detail_map" | "detail_normal_map" => {
                let t = to_normal_map(w, &v, &what)?;
                if let Some(slot) = w.scene.get_mut(id).ok_or_else(dead)?.material.texture_slot_mut(&k) {
                    *slot = t;
                }
            }
            "light" => {
                let light = crate::light::to_light(w, &v, &what)?;
                w.scene.get_mut(id).ok_or_else(dead)?.light = Some(light);
            }
            "body" => {
                let body = crate::physics::to_body(&v, &what)?;
                crate::physics::place_body(w, id, Some(body), &what)?;
            }
            "body2d" => {
                let body = crate::physics2d::to_body(&v, &what)?;
                crate::physics2d::place_body(w, id, Some(body), &what)?;
            }
            _ => {
                let o = w.scene.get_mut(id).ok_or_else(dead)?;
                // name, position, rotation, scale, visible and the material fields: the registry accessors.
                if let Some(acc) = crate::reflect_bind::prop_accessor(&k) {
                    acc.apply_prop(o, &v, &k, &what)?;
                    if k == "pbr" {
                        explicit_pbr = Some(o.material.pbr);
                    }
                    continue;
                }
                match k.as_str() {
                    "shader" => o.material.shader = crate::shader::to_shader(&v, &what)?,
                    "lod" => o.lod = to_lod(&v, &what)?,
                    _ => return Err(unknown_property(&k)),
                }
            }
        }
    }
    if let Some(enabled) = explicit_pbr {
        w.scene.get_mut(id).ok_or_else(dead)?.material.pbr = enabled;
    }
    Ok(())
}

/// Object members that are not registry fields: the id, the `x`/`y`/`z` shortcuts, the component handles and the hierarchy.
const OBJ_EXTRA_FIELDS: &[&str] = &[
    "id",
    "x",
    "y",
    "z",
    "material",
    "parent",
    "body",
    "body2d",
    "velocity2d",
    "angular_velocity2d",
    "light",
    "script",
    "tags",
    "bones",
    "text",
];

/// Methods of an object (suggestions for "unknown field"; the real lookup is mlua's).
const OBJ_METHODS: &[&str] = &[
    "set_label",
    "on",
    "once",
    "emit",
    "emit_later",
    "after",
    "every",
    "exists",
    "destroy",
    "rotate_x",
    "rotate_y",
    "rotate_z",
    "translate",
    "look_at",
    "place_on",
    "set_parent",
    "children",
    "world_position",
    "forward",
    "right",
    "up",
    "bounds",
    "size",
    "distance_to",
    "add_body",
    "remove_body",
    "impulse",
    "force",
    "torque",
    "add_body2d",
    "remove_body2d",
    "impulse2d",
    "force2d",
    "torque2d",
    "move2d",
    "play",
    "play_layer",
    "stop_layer",
    "morph_weights",
    "lips",
    "mouth",
    "stop",
    "is_playing",
    "animation",
    "animation_time",
    "set_animation_speed",
    "animate",
    "animation_state",
    "constrain_bones",
    "in_animation_state",
    "spring_bones",
    "animations",
    "ik",
    "full_body_ik",
    "foot_ik",
    "motion_matching",
    "motion_target",
    "particles",
    "sequence",
    "attach_skeleton2d",
    "play_skeleton2d",
    "stop_skeleton2d",
    "detach_skeleton2d",
    "bone",
    "root_motion",
    "root_motion_delta",
    "motion_warp",
    "set_param",
    "trigger",
    "find",
    "paint",
    "move",
    "attach_script",
    "detach_script",
    "has_tag",
    "add_tag",
    "remove_tag",
    "destructible",
    "shatter",
];

/// Every name that can follow `obj.`: the fields of the component registry that live flat on the object (`lua` names
/// of `LuaScope::Object` components and of the node), a few extra fields and the methods. Suggestion candidates for
/// "unknown field"; the lookup itself is mlua's.
#[doc(hidden)]
pub fn object_member_names() -> Vec<&'static str> {
    let reg = spark_core::registry::registry();
    let mut names: Vec<&'static str> = reg.node_info().fields.iter().filter_map(|f| f.lua).collect();
    for c in reg.components.iter().filter(|c| c.lua == spark_core::registry::LuaScope::Object) {
        names.extend(c.info().fields.iter().filter_map(|f| f.lua));
    }
    names.extend(OBJ_EXTRA_FIELDS);
    names.extend(OBJ_METHODS);
    names
}
impl UserData for Obj {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("id", |_, this| Ok(this.0.index()));
        // name, visible, position, rotation, scale, color, blend, double_sided, cast_shadow, pbr, metallic, roughness, emissive,\n        // data: generated from the component registry.
        crate::reflect_bind::add_fields(f);
        f.add_field_method_get("x", |lua, this| read(lua, this.0, |_, o| o.transform.position.x));
        f.add_field_method_get("y", |lua, this| read(lua, this.0, |_, o| o.transform.position.y));
        f.add_field_method_get("z", |lua, this| read(lua, this.0, |_, o| o.transform.position.z));
        for (axis, name) in ["x", "y", "z"].into_iter().enumerate() {
            f.add_field_method_set(name, move |lua, this, Num(v): Num| {
                with(lua, |w| {
                    w.scene.transform_mut(this.0).ok_or_else(dead)?.position[axis] = v;
                    Ok(())
                })
            });
        }
        f.add_field_method_get("quat", |lua, this| read(lua, this.0, |_, o| crate::values::LuaQuat(o.transform.rotation)));
        f.add_field_method_set("quat", |lua, this, v: Value| {
            let q = crate::values::to_quat(&v, "quat")?;
            with(lua, |w| {
                w.scene.transform_mut(this.0).ok_or_else(dead)?.rotation = q;
                Ok(())
            })
        });
        f.add_field_method_get("material", |lua, this| read(lua, this.0, |_, o| LuaMaterial(o.material)));
        // The world-space bones of the attached 2D skeleton (empty when the object has none).
        f.add_field_method_get("bones", |lua, this| crate::skeleton2d::bones_of(lua, this.0));
        for field in ["normal_map", "orm_map", "emissive_map", "height_map", "detail_map", "detail_normal_map"] {
            f.add_field_method_get(field, move |lua, this| read(lua, this.0, |_, o| o.material.texture_slot(field).map(LuaTexture)));
            f.add_field_method_set(field, move |lua, this, v: Value| {
                let id = this.0;
                with(lua, |w| {
                    let t = to_normal_map(w, &v, field)?;
                    if let Some(slot) = w.scene.get_mut(id).ok_or_else(dead)?.material.texture_slot_mut(field) {
                        *slot = t;
                    }
                    Ok(())
                })
            });
        }
        f.add_field_method_get("lod", |lua, this| {
            let lod = read(lua, this.0, |w, o| o.lod.iter().map(|&(d, m)| (d, LuaMesh::retained(w, m))).collect())?;
            lod_table(lua, lod)
        });
        f.add_field_method_set("lod", |lua, this, v: Value| {
            let lod = to_lod(&v, "lod")?;
            write(lua, this.0, |o| o.lod = lod)
        });
        f.add_field_method_get("shader", |lua, this| read(lua, this.0, |_, o| o.material.shader.map(crate::shader::LuaShader)));
        f.add_field_method_set("shader", |lua, this, v: Value| {
            let s = crate::shader::to_shader(&v, "shader")?;
            write(lua, this.0, |o| o.material.shader = s)
        });
        f.add_field_method_set("material", |lua, this, v: Value| {
            let m = to_material(&v, "material")?;
            write(lua, this.0, |o| o.material = m)
        });
        f.add_field_method_get("mesh", |lua, this| read(lua, this.0, |w, o| o.mesh.map(|id| LuaMesh::retained(w, id))));
        f.add_field_method_set("mesh", |lua, this, v: Value| {
            let id = this.0;
            match v {
                Value::Nil => write(lua, id, |o| o.mesh = None),
                Value::UserData(ud) => {
                    let m = ud.borrow::<LuaMesh>().map_err(|_| rt("mesh: expected a Mesh or nil"))?.0;
                    with(lua, |w| {
                        if !w.scene.contains(id) {
                            return Err(dead());
                        }
                        w.set_mesh(id, m);
                        Ok(())
                    })
                }
                _ => Err(rt("mesh: expected a Mesh or nil")),
            }
        });
        f.add_field_method_get("parent", |lua, this| read(lua, this.0, |_, o| o.parent().map(Obj)));
        f.add_field_method_set("parent", |lua, this, v: Value| {
            let p = to_parent(&v, "parent")?;
            crate::object_scripts::reparent(lua, this.0, p)
        });
        crate::physics::add_object_fields(f);
        crate::physics2d::add_object_fields(f);
        crate::light::add_object_fields(f);
        // Tags (ADR 0005): reading gives a new list, assigning replaces them (nil = none).
        // Text of a label, nil for other objects.
        f.add_field_method_get("text", |lua, this| with(lua, |w| Ok(w.labels.get(this.0).map(|(text, _)| text.to_string()))));
        f.add_field_method_set("text", |lua, this, v: Value| crate::label::set_text(lua, *this, &v));
        f.add_field_method_get("tags", |lua, this| {
            let tags = read(lua, this.0, |_, o| o.tags().to_vec())?;
            lua.create_sequence_from(tags)
        });
        f.add_field_method_set("tags", |lua, this, v: Value| {
            let tags = to_tags(&v)?;
            with(lua, |w| w.scene.get_mut(this.0).ok_or_else(dead)?.set_tags(&tags).map_err(|m| rt(format!("tags: {m}"))))
        });
        // The path of the attached script (nil = none); assigning a path attaches it, nil detaches (ADR 0005, section 4).
        f.add_field_method_get("script", |lua, this| crate::object_scripts::script_path(lua, this.0));
        f.add_field_method_set("script", |lua, this, v: Value| match v {
            Value::Nil | Value::Boolean(false) => crate::object_scripts::detach_script(lua, this.0),
            Value::String(s) => crate::object_scripts::attach_script(lua, this.0, s.to_string_lossy(), None),
            other => Err(rt(format!("script: expected a script path like \"src/door.luau\" or nil, got {}", other.type_name()))),
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        crate::flow::add_object_methods(m);
        crate::physics::add_object_methods(m);
        crate::physics2d::add_object_methods(m);
        crate::destruction::add_object_methods(m);
        crate::model::add_object_methods(m);
        crate::particles::add_object_methods(m);
        crate::sequence::add_object_methods(m);
        crate::music::add_object_methods(m);
        crate::blocks::add_object_methods(m);
        crate::solid::add_object_methods(m);
        crate::trail::add_object_methods(m);
        crate::skeleton2d::add_object_methods(m);
        m.add_method("exists", |lua, this, ()| with(lua, |w| Ok(w.scene.contains(this.0))));
        m.add_method("has_tag", |lua, this, tag: String| read(lua, this.0, |_, o| o.has_tag(&tag)));
        m.add_method("add_tag", |lua, this, tag: String| {
            with(lua, |w| w.scene.get_mut(this.0).ok_or_else(dead)?.add_tag(&tag).map_err(|m| rt(format!("add_tag: {m}"))))
        });
        m.add_method("remove_tag", |lua, this, tag: String| with(lua, |w| Ok(w.scene.get_mut(this.0).ok_or_else(dead)?.remove_tag(&tag))));
        m.add_method("destroy", |lua, this, ()| {
            crate::object_scripts::before_destroy(lua, this.0)?;
            with(lua, |w| Ok(w.destroy_object(this.0)))
        });
        m.add_method("attach_script", |lua, this, (path, props): (String, Option<Table>)| {
            crate::object_scripts::attach_script(lua, this.0, path, props)
        });
        m.add_method("detach_script", |lua, this, ()| crate::object_scripts::detach_script(lua, this.0));
        m.add_method("rotate_x", |lua, this, Num(a): Num| write(lua, this.0, |o| o.rotate_x(a)));
        m.add_method("rotate_y", |lua, this, Num(a): Num| write(lua, this.0, |o| o.rotate_y(a)));
        m.add_method("rotate_z", |lua, this, Num(a): Num| write(lua, this.0, |o| o.rotate_z(a)));
        m.add_method("translate", |lua, this, v: Value| {
            let d = to_vec3(&v, "translate")?;
            write(lua, this.0, |o| o.translate(d))
        });
        m.add_method("look_at", |lua, this, target: Value| {
            with(lua, |w| {
                let t = to_point(w, &target, "look_at")?;
                let parent = w.scene.get(this.0).ok_or_else(dead)?.parent();
                let local = match parent {
                    Some(p) => w.scene.world_matrix(p).inverse().transform_point3(t),
                    None => t,
                };
                w.scene.get_mut(this.0).ok_or_else(dead)?.look_at(local);
                Ok(())
            })
        });
        m.add_method("set_label", |lua, this, opts: Table| crate::label::restyle(lua, *this, opts));
        m.add_method("place_on", |lua, this, other: UserDataRef<Obj>| with(lua, |w| w.scene.place_on(this.0, other.0).map_err(rt)));
        m.add_method("set_parent", |lua, this, v: Value| {
            let p = to_parent(&v, "set_parent")?;
            crate::object_scripts::reparent(lua, this.0, p)
        });
        m.add_method("children", |lua, this, ()| {
            must_exist(lua, this.0)?;
            with(lua, |w| Ok(w.scene.children(this.0).into_iter().filter(|&id| !w.scene[id].is_transient()).map(Obj).collect::<Vec<_>>()))
        });
        m.add_method("world_position", |lua, this, ()| read(lua, this.0, |w, _| vv(w.scene.world_position(this.0))));
        // Axes are world axes, like `world_position` and `bounds`: a script must not mix a world point with a local
        // axis just because the object has a rotated parent.
        m.add_method("forward", |lua, this, ()| read(lua, this.0, |w, _| vv(w.scene.world_parts(this.0).1 * Vec3::NEG_Z)));
        m.add_method("right", |lua, this, ()| read(lua, this.0, |w, _| vv(w.scene.world_parts(this.0).1 * Vec3::X)));
        m.add_method("up", |lua, this, ()| read(lua, this.0, |w, _| vv(w.scene.world_parts(this.0).1 * Vec3::Y)));
        m.add_method("bounds", |lua, this, ()| {
            read(lua, this.0, |w, _| {
                let b = w.scene.world_bounds(this.0);
                if b.is_empty() { (None, None) } else { (Some(vv(b.min)), Some(vv(b.max))) }
            })
        });
        m.add_method("size", |lua, this, ()| {
            read(lua, this.0, |w, _| {
                let b = w.scene.world_bounds(this.0);
                vv(if b.is_empty() { Vec3::ZERO } else { b.size() })
            })
        });
        m.add_method("distance_to", |lua, this, target: Value| {
            with(lua, |w| {
                if !w.scene.contains(this.0) {
                    return Err(dead());
                }
                let t = to_point(w, &target, "distance_to")?;
                Ok(w.scene.world_position(this.0).distance(t))
            })
        });
        // Fallbacks, reached only for names mlua found neither as a field nor as a method: a typo, not a silent nil.
        m.add_meta_method(MetaMethod::Index, |_, _, key: Value| -> LuaResult<Value> {
            Err(rt(crate::names::field_error(false, "Object", &key_name(&key), &object_member_names())))
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, (key, _): (Value, Value)| -> LuaResult<()> {
            Err(rt(crate::names::field_error(true, "Object", &key_name(&key), &object_member_names())))
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(match other {
                Value::UserData(ud) => ud.borrow::<Obj>().map(|o| o.0 == this.0).unwrap_or(false),
                _ => false,
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| {
                Ok(match w.scene.get(this.0) {
                    Some(o) if !o.name.is_empty() => format!("Object(\"{}\" #{})", o.name, this.0.index()),
                    Some(_) => format!("Object(#{})", this.0.index()),
                    None => format!("Object(#{} destroyed)", this.0.index()),
                })
            })
        });
    }
}

fn key_name(key: &Value) -> String {
    match key {
        Value::String(s) => s.to_string_lossy().to_string(),
        other => format!("{other:?}"),
    }
}

#[derive(Clone)]
pub struct LuaMesh(pub MeshId, Option<std::sync::Arc<spark_core::assets::ClothMeshLease>>);

impl LuaMesh {
    /// A primitive, file or custom mesh. The caller, not the cloth collector, owns it.
    pub fn new(id: MeshId) -> Self {
        Self(id, None)
    }

    /// Scene meshes can come from a cloth whose owner will be destroyed before Lua drops the handle.
    fn retained(world: &World, id: MeshId) -> Self {
        Self(id, world.assets.retain_cloth_mesh(id))
    }
}

impl UserData for LuaMesh {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("triangles", |lua, this| with(lua, |w| Ok(w.assets.mesh_triangles(this.0))));
        f.add_field_method_get("virtual_geometry", |lua, this| with(lua, |w| Ok(w.assets.mesh_clusters_state(this.0).1)));
        f.add_field_method_set("virtual_geometry", |lua, this, on: bool| {
            with(lua, |w| {
                if w.assets.use_mesh_clusters(this.0, on) || !on {
                    return Ok(());
                }
                Err(rt("mesh.virtual_geometry: this mesh has no clusters; build them with mesh:virtualize() or import the model with virtual = true"))
            })
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("virtualize", |lua, this, options: Option<Table>| {
            const DEFAULT: usize = 32 * 1024;
            let fallback = match &options {
                Some(t) => {
                    crate::convert::check_table_keys(t, "mesh:virtualize", &["fallback"])?;
                    t.get::<Option<f64>>("fallback")?.map_or(DEFAULT, |n| n.clamp(64.0, 4e6) as usize)
                }
                None => DEFAULT,
            };
            let job = with(lua, |w| w.assets.cluster_job(this.0, fallback).map_err(|e| rt(format!("mesh:virtualize: {e}"))))?;
            crate::loading::virtualize(lua, job, format!("Mesh(#{})", this.0.0))
        });
        m.add_method("free", |lua, this, ()| {
            with(lua, |w| {
                if this.1.is_none() && w.assets.free_mesh(this.0) {
                    return Ok(());
                }
                Err(rt("mesh:free: only meshes made with Mesh.custom can be freed (the others are shared)"))
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Mesh(#{})", this.0.0)));
    }
}

#[derive(Clone, Copy)]
pub struct LuaTexture(pub TextureId);

impl UserData for LuaTexture {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("width", |lua, this| with(lua, |w| Ok(w.assets.texture(this.0).map(|t| t.width).unwrap_or(0))));
        f.add_field_method_get("height", |lua, this| with(lua, |w| Ok(w.assets.texture(this.0).map(|t| t.height).unwrap_or(0))));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("free", |lua, this, ()| {
            crate::api::forget_texture(lua, this.0);
            with(lua, |w| {
                if w.assets.free_texture(this.0) {
                    return Ok(());
                }
                Err(rt("texture:free: this texture is part of a model; free the model (model:free())"))
            })
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Texture(#{})", this.0.0)));
    }
}

#[derive(Clone, Copy)]
pub struct LuaColor(pub Color);

impl UserData for LuaColor {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("r", |_, this| Ok(this.0.r));
        f.add_field_method_get("g", |_, this| Ok(this.0.g));
        f.add_field_method_get("b", |_, this| Ok(this.0.b));
        f.add_field_method_get("a", |_, this| Ok(this.0.a));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("lerp", |_, this, (other, Num(t)): (Value, Num)| Ok(LuaColor(this.0.lerp(to_color(&other, "lerp")?, t))));
        m.add_method("with_alpha", |_, this, Num(a): Num| Ok(LuaColor(this.0.with_alpha(a))));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| Ok(to_color(&other, "==").map(|c| c == this.0).unwrap_or(false)));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            let [r, g, b, a] = this.0.to_rgba8();
            Ok(if a == 255 { format!("#{r:02x}{g:02x}{b:02x}") } else { format!("#{r:02x}{g:02x}{b:02x}{a:02x}") })
        });
    }
}

#[derive(Clone, Copy)]
pub struct LuaMaterial(pub Material);

impl UserData for LuaMaterial {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("color", |_, this| Ok(LuaColor(this.0.color)));
        f.add_field_method_get("unlit", |_, this| Ok(this.0.unlit));
        f.add_field_method_get("texture", |_, this| Ok(this.0.texture.map(LuaTexture)));
        f.add_field_method_get("shader", |_, this| Ok(this.0.shader.map(crate::shader::LuaShader)));
        f.add_field_method_get("data", |lua, this| data_table(lua, this.0.data));
        f.add_field_method_get("blend", |_, this| Ok(this.0.blend.name()));
        f.add_field_method_get("double_sided", |_, this| Ok(this.0.double_sided));
        f.add_field_method_get("cast_shadow", |_, this| Ok(this.0.cast_shadow));
        f.add_field_method_get("pbr", |_, this| Ok(this.0.pbr));
        f.add_field_method_get("metallic", |_, this| Ok(this.0.metallic));
        f.add_field_method_get("roughness", |_, this| Ok(this.0.roughness));
        f.add_field_method_get("emissive", |_, this| Ok(LuaColor(this.0.emissive)));
        f.add_field_method_get("normal_map", |_, this| Ok(this.0.normal_map.map(LuaTexture)));
        f.add_field_method_get("orm_map", |_, this| Ok(this.0.orm_map.map(LuaTexture)));
        f.add_field_method_get("emissive_map", |_, this| Ok(this.0.emissive_map.map(LuaTexture)));
        for field in ["height_map", "detail_map", "detail_normal_map"] {
            f.add_field_method_get(field, move |_, this| Ok(this.0.texture_slot(field).map(LuaTexture)));
        }
        f.add_field_method_get("height_scale", |_, this| Ok(this.0.height_scale));
        f.add_field_method_get("detail_tiling", |_, this| Ok(this.0.detail_tiling));
        f.add_field_method_get("detail_strength", |_, this| Ok(this.0.detail_strength));
        f.add_field_method_get("mirror", |_, this| Ok(this.0.mirror));
        f.add_field_method_get("iridescence", |_, this| Ok(this.0.iridescence));
        f.add_field_method_get("iridescence_thickness", |_, this| Ok(this.0.iridescence_thickness));
        f.add_field_method_get("iridescence_ior", |_, this| Ok(this.0.iridescence_ior));
        f.add_field_method_get("anisotropy", |_, this| Ok(this.0.anisotropy));
        f.add_field_method_get("anisotropy_rotation", |_, this| Ok(this.0.anisotropy_rotation));
        f.add_field_method_get("render_layers", |lua, this| layers_table(lua, this.0.layers));
        f.add_field_method_get("offset", |_, this| Ok(mlua::Vector::new(this.0.offset.x, this.0.offset.y, 0.0)));
        f.add_field_method_get("billboard", |_, this| Ok(this.0.billboard.name()));
        f.add_field_method_get("outline_width", |_, this| Ok(this.0.outline_width));
        f.add_field_method_get("outline_color", |_, this| Ok(LuaColor(this.0.outline_color)));
        f.add_field_method_get("outline_through", |_, this| Ok(this.0.outline_through));
        f.add_field_method_get("wind", |_, this| Ok(this.0.wind));
        f.add_field_method_get("alpha_cutoff", |_, this| Ok(this.0.alpha_cutoff));
        f.add_field_method_get("clearcoat", |_, this| Ok(this.0.clearcoat));
        f.add_field_method_get("clearcoat_roughness", |_, this| Ok(this.0.clearcoat_roughness));
        f.add_field_method_get("sheen", |_, this| Ok(this.0.sheen));
        f.add_field_method_get("sheen_roughness", |_, this| Ok(this.0.sheen_roughness));
        f.add_field_method_get("sheen_color", |_, this| Ok(this.0.sheen_color.map(LuaColor)));
        f.add_field_method_get("sheen_color_map", |_, this| Ok(this.0.sheen_color_map.map(LuaTexture)));
        f.add_field_method_get("sheen_roughness_map", |_, this| Ok(this.0.sheen_roughness_map.map(LuaTexture)));
        f.add_field_method_get("transmission", |_, this| Ok(this.0.transmission));
        f.add_field_method_get("ior", |_, this| Ok(this.0.ior));
        f.add_field_method_get("thickness", |_, this| Ok(this.0.thickness));
        f.add_field_method_get("transmission_tint", |_, this| Ok(LuaColor(this.0.transmission_tint)));
        f.add_field_method_get("subsurface", |_, this| Ok(this.0.subsurface));
        f.add_field_method_get("subsurface_color", |_, this| Ok(LuaColor(this.0.subsurface_color)));
        f.add_field_method_get("subsurface_radius", |_, this| Ok(this.0.subsurface_radius));
        f.add_field_method_get("subsurface_thickness", |_, this| Ok(this.0.subsurface_thickness));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("tiling", |_, this, (Num(x), ONum(y)): (Num, ONum)| Ok(LuaMaterial(this.0.with_tiling(x, y.unwrap_or(x)))));
        m.add_method("with_color", |_, this, c: Value| Ok(LuaMaterial(this.0.with_color(to_color(&c, "with_color")?))));
        m.add_method("with_blend", |_, this, v: Value| Ok(LuaMaterial(this.0.with_blend(to_blend(&v, "with_blend")?))));
        m.add_method("with_double_sided", |_, this, on: Option<bool>| Ok(LuaMaterial(this.0.with_double_sided(on.unwrap_or(true)))));
        m.add_method("with_cast_shadow", |_, this, on: Option<bool>| {
            let mut m = this.0;
            m.cast_shadow = on.unwrap_or(true);
            Ok(LuaMaterial(m))
        });
        m.add_method("with_unlit", |_, this, on: Option<bool>| Ok(LuaMaterial(this.0.with_unlit(on.unwrap_or(true)))));
        m.add_method("with_metallic", |_, this, Num(v): Num| Ok(LuaMaterial(this.0.with_metallic(v))));
        m.add_method("with_roughness", |_, this, Num(v): Num| Ok(LuaMaterial(this.0.with_roughness(v))));
        m.add_method("with_emissive", |_, this, c: Value| Ok(LuaMaterial(this.0.with_emissive(to_color(&c, "with_emissive")?))));
        m.add_method("with_normal_map", |lua, this, v: Value| {
            let t = with(lua, |w| to_normal_map(w, &v, "with_normal_map"))?;
            Ok(LuaMaterial(this.0.with_normal_map(t)))
        });
        m.add_method("with_orm_map", |lua, this, v: Value| {
            let t = with(lua, |w| to_normal_map(w, &v, "with_orm_map"))?;
            Ok(LuaMaterial(this.0.with_orm_map(t)))
        });
        m.add_method("with_emissive_map", |lua, this, v: Value| {
            let t = with(lua, |w| to_normal_map(w, &v, "with_emissive_map"))?;
            Ok(LuaMaterial(this.0.with_emissive_map(t)))
        });
        m.add_method("with_sheen", |_, this, (Num(amount), ONum(rough)): (Num, ONum)| {
            Ok(LuaMaterial(this.0.with_sheen(amount, rough.unwrap_or(0.5))))
        });
        m.add_method("with_sheen_color", |_, this, (color, ONum(rough)): (Value, ONum)| {
            Ok(LuaMaterial(this.0.with_sheen_color(to_color(&color, "with_sheen_color")?, rough.unwrap_or(0.0))))
        });
        m.add_method("with_sheen_maps", |lua, this, (color, roughness): (Value, Value)| {
            with(lua, |w| {
                let tint = to_normal_map(w, &color, "with_sheen_maps color")?;
                let rough = to_normal_map(w, &roughness, "with_sheen_maps roughness")?;
                Ok(LuaMaterial(this.0.with_sheen_maps(tint, rough)))
            })
        });
        m.add_method("with_mirror", |_, this, ()| Ok(LuaMaterial(this.0.with_mirror())));
        m.add_method("with_iridescence", |_, this, (Num(amount), ONum(thickness), ONum(ior)): (Num, ONum, ONum)| {
            Ok(LuaMaterial(this.0.with_iridescence(amount, thickness.unwrap_or(400.0), ior.unwrap_or(1.33))))
        });
        m.add_method("with_anisotropy", |_, this, (Num(amount), ONum(rotation)): (Num, ONum)| {
            Ok(LuaMaterial(this.0.with_anisotropy(amount, rotation.unwrap_or(0.0))))
        });
        m.add_method("with_height_map", |lua, this, (map, ONum(depth)): (Value, ONum)| {
            let t = with(lua, |w| to_normal_map(w, &map, "with_height_map"))?;
            Ok(LuaMaterial(this.0.with_height_map(t, depth.unwrap_or(0.05))))
        });
        m.add_method("with_detail", |lua, this, (color, normal, ONum(tiling)): (Value, Value, ONum)| {
            with(lua, |w| {
                let color = to_normal_map(w, &color, "with_detail color")?;
                let normal = to_normal_map(w, &normal, "with_detail normal")?;
                Ok(LuaMaterial(this.0.with_detail(color, normal, tiling.unwrap_or(8.0))))
            })
        });
        m.add_method("with_offset", |_, this, (Num(x), ONum(y)): (Num, ONum)| {
            let mut m = this.0;
            m.offset = spark_core::Vec2::new(x, y.unwrap_or(0.0));
            Ok(LuaMaterial(m))
        });
        m.add_method("with_frame", |_, this, (columns, rows, frame): (u32, u32, u32)| {
            Ok(LuaMaterial(this.0.with_frame(columns, rows, frame)))
        });
        m.add_method("with_billboard", |_, this, v: Value| {
            let mut m = this.0;
            m.billboard = if v.is_nil() { spark_core::material::Billboard::Full } else { to_billboard(&v, "with_billboard")? };
            Ok(LuaMaterial(m))
        });
        m.add_method("with_outline", |_, this, (color, ONum(width), through): (Value, ONum, Option<bool>)| {
            let color = to_color(&color, "with_outline")?;
            Ok(LuaMaterial(this.0.with_outline(color, width.unwrap_or(3.0), through.unwrap_or(false))))
        });
        m.add_method("with_wind", |_, this, Num(v): Num| Ok(LuaMaterial(this.0.with_wind(v))));
        m.add_method("with_render_layers", |_, this, v: Value| {
            let mut m = this.0;
            m.layers = to_layers(&v, "with_render_layers")?;
            Ok(LuaMaterial(m))
        });
        m.add_method("with_clearcoat", |_, this, (Num(amount), ONum(rough)): (Num, ONum)| {
            Ok(LuaMaterial(this.0.with_clearcoat(amount, rough.unwrap_or(0.05))))
        });
        m.add_method("with_transmission", |_, this, (Num(amount), ONum(ior), ONum(thickness), tint): (Num, ONum, ONum, Option<Value>)| {
            let tint = match tint {
                Some(v) => to_color(&v, "with_transmission")?,
                None => Color::WHITE,
            };
            Ok(LuaMaterial(this.0.with_transmission(amount, ior.unwrap_or(1.5), thickness.unwrap_or(0.05), tint)))
        });
        m.add_method("with_subsurface", |_, this, (Num(amount), color, ONum(radius)): (Num, Value, ONum)| {
            Ok(LuaMaterial(this.0.with_subsurface(
                amount,
                to_color(&color, "with_subsurface")?,
                radius.unwrap_or(spark_core::material::DEFAULT_SUBSURFACE_RADIUS),
            )))
        });
        m.add_method("with_subsurface_thickness", |_, this, Num(thickness): Num| {
            Ok(LuaMaterial(this.0.with_subsurface_thickness(thickness)))
        });
        m.add_method("with_alpha_cutoff", |_, this, Num(v): Num| {
            let mut m = this.0;
            m.alpha_cutoff = v.clamp(0.0, 1.0);
            Ok(LuaMaterial(m))
        });
        m.add_method("with_shader", |_, this, s: Value| Ok(LuaMaterial(this.0.with_shader(crate::shader::to_shader(&s, "with_shader")?))));
        m.add_method("with_data", |_, this, v: mlua::Variadic<Value>| Ok(LuaMaterial(this.0.with_data(to_data(&v, "with_data")?))));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            let [r, g, b, _] = this.0.color.to_rgba8();
            Ok(format!(
                "Material(#{r:02x}{g:02x}{b:02x}{}{})",
                if this.0.texture.is_some() { " textured" } else { "" },
                if this.0.unlit { " unlit" } else { "" }
            ))
        });
    }
}

/// The global `camera`.
pub(crate) struct Cam;

impl UserData for Cam {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // `camera.rig({...})` is a field holding a function: the dot form, not `camera:rig(...)`, is the API.
        f.add_field_method_get("rig", |lua, _| lua.create_function(|lua, opts: Table| crate::camera_rig::create(lua, &opts)));
        f.add_field_method_get("position", |lua, _| with(lua, |w| Ok(vv(w.scene.camera.position))));
        f.add_field_method_set("position", |lua, _, v: Value| {
            let p = to_vec3(&v, "camera.position")?;
            with(lua, |w| {
                w.scene.camera.position = p;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("x", |lua, _| with(lua, |w| Ok(w.scene.camera.position.x)));
        f.add_field_method_get("y", |lua, _| with(lua, |w| Ok(w.scene.camera.position.y)));
        f.add_field_method_get("z", |lua, _| with(lua, |w| Ok(w.scene.camera.position.z)));
        f.add_field_method_set("x", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.scene.camera.position.x = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_set("y", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.scene.camera.position.y = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_set("z", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.scene.camera.position.z = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("rotation", |lua, _| with(lua, |w| Ok(vv(euler(w.scene.camera.rotation)))));
        f.add_field_method_set("rotation", |lua, _, v: Value| {
            let r = from_euler(to_vec3(&v, "camera.rotation")?);
            with(lua, |w| {
                w.scene.camera.rotation = r;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("quat", |lua, _| with(lua, |w| Ok(crate::values::LuaQuat(w.scene.camera.rotation))));
        f.add_field_method_set("quat", |lua, _, v: Value| {
            let r = crate::values::to_quat(&v, "camera.quat")?;
            with(lua, |w| {
                w.scene.camera.rotation = r;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("fov", |lua, _| with(lua, |w| Ok(w.scene.camera.fov)));
        f.add_field_method_set("fov", |lua, _, Num(v): Num| {
            let v = in_range(v, 1.0, 179.0, "camera.fov", " degrees (vertical field of view)")?;
            with(lua, |w| {
                w.scene.camera.fov = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("near", |lua, _| with(lua, |w| Ok(w.scene.camera.near)));
        f.add_field_method_set("near", |lua, _, Num(v): Num| {
            let v = positive(v, "camera.near")?;
            with(lua, |w| {
                if v >= w.scene.camera.far {
                    return Err(rt(format!("camera.near ({v}) must be smaller than camera.far ({})", w.scene.camera.far)));
                }
                w.scene.camera.near = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("far", |lua, _| with(lua, |w| Ok(w.scene.camera.far)));
        f.add_field_method_set("far", |lua, _, Num(v): Num| {
            let v = positive(v, "camera.far")?;
            with(lua, |w| {
                if v <= w.scene.camera.near {
                    return Err(rt(format!("camera.far ({v}) must be greater than camera.near ({})", w.scene.camera.near)));
                }
                w.scene.camera.far = v;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        f.add_field_method_get("rect", |lua, _| {
            let rect = with(lua, |w| Ok(w.render.viewport))?;
            crate::cameras::rect_value(lua, rect)
        });
        f.add_field_method_set("rect", |lua, _, v: Value| {
            let rect = crate::cameras::to_rect(&v, "camera.rect")?;
            with(lua, |w| {
                w.render.viewport = rect;
                Ok(())
            })
        });
        f.add_field_method_get("layers", |lua, _| {
            let mask = with(lua, |w| Ok(w.scene.camera.layers))?;
            layers_table(lua, mask)
        });
        f.add_field_method_set("layers", |lua, _, v: Value| {
            let layers = to_layers(&v, "camera.layers")?;
            with(lua, |w| {
                w.scene.camera.layers = layers;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        // nil / false = perspective, a number = orthographic with that many meters visible vertically.
        f.add_field_method_get("ortho", |lua, _| with(lua, |w| Ok(w.scene.camera.ortho)));
        f.add_field_method_set("ortho", |lua, _, v: Value| {
            let o = match v {
                Value::Nil | Value::Boolean(false) => None,
                _ => Some(to_num(&v, "camera.ortho")?.max(0.001)),
            };
            with(lua, |w| {
                w.scene.camera.ortho = o;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("look_at", |lua, _, target: Value| {
            with(lua, |w| {
                let t = to_point(w, &target, "camera:look_at")?;
                w.scene.camera.look_at(t);
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        m.add_method("translate", |lua, _, v: Value| {
            let d = to_vec3(&v, "camera:translate")?;
            with(lua, |w| {
                w.scene.camera.position += d;
                w.scene.sync_camera_to_node();
                Ok(())
            })
        });
        m.add_method("forward", |lua, _, ()| with(lua, |w| Ok(vv(w.scene.camera.forward()))));
        // World point -> screen pixel (x, y, depth 0..1) or nil when behind the camera.
        m.add_method("world_to_screen", |lua, _, p: Value| {
            with(lua, |w| {
                let p = to_point(w, &p, "camera:world_to_screen")?;
                let (shift, size) = spark_core::view::local(w.render.viewport, spark_core::Vec2::ZERO, w.canvas.output_size());
                Ok(w.scene
                    .camera
                    .world_to_screen(p, size)
                    .map(|(px, d)| mlua::Variadic::from_iter([px.x - shift.x, px.y - shift.y, d]))
                    .unwrap_or_default())
            })
        });
        // Screen pixel (default: the mouse) -> origin, direction of a world ray.
        m.add_method("screen_to_ray", |lua, _, (ONum(x), ONum(y)): (ONum, ONum)| {
            with(lua, |w| {
                let m = w.input.mouse_position;
                let px = spark_core::Vec2::new(x.unwrap_or(m.x), y.unwrap_or(m.y));
                let (px, size) = spark_core::view::local(w.render.viewport, px, w.canvas.output_size());
                let (o, d) = w.scene.camera.screen_to_ray(px, size);
                Ok((vv(o), vv(d)))
            })
        });
        m.add_method("right", |lua, _, ()| with(lua, |w| Ok(vv(w.scene.camera.right()))));
        m.add_method("up", |lua, _, ()| with(lua, |w| Ok(vv(w.scene.camera.up()))));
        m.add_meta_method(MetaMethod::ToString, |lua, _, ()| {
            with(lua, |w| {
                let c = &w.scene.camera;
                Ok(format!("Camera(pos {:.2} {:.2} {:.2}, fov {:.0})", c.position.x, c.position.y, c.position.z, c.fov))
            })
        });
    }
}

/// The global `time`.
pub(crate) struct TimeRef;

impl UserData for TimeRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("dt", |lua, _| with(lua, |w| Ok(w.time.dt)));
        f.add_field_method_get("elapsed", |lua, _| with(lua, |w| Ok(w.time.elapsed)));
        f.add_field_method_get("unscaled_dt", |lua, _| with(lua, |w| Ok(w.time.unscaled_dt)));
        f.add_field_method_get("unscaled_elapsed", |lua, _| with(lua, |w| Ok(w.time.unscaled_elapsed)));
        f.add_field_method_get("scale", |lua, _| with(lua, |w| Ok(w.time.scale)));
        f.add_field_method_set("scale", |lua, _, Num(v): Num| {
            if !(v >= 0.0 && v.is_finite()) {
                return Err(rt("time.scale must be a number >= 0 (0 = paused, 1 = normal)"));
            }
            with(lua, |w| {
                w.time.scale = v;
                Ok(())
            })
        });
        f.add_field_method_get("fixed_dt", |lua, _| with(lua, |w| Ok(w.time.fixed_dt)));
        f.add_field_method_set("fixed_dt", |lua, _, Num(v): Num| {
            if !(0.001..=1.0).contains(&v) {
                return Err(rt("time.fixed_dt must be between 0.001 and 1 seconds (default 1/60)"));
            }
            with(lua, |w| {
                w.time.fixed_dt = v;
                Ok(())
            })
        });
        f.add_field_method_get("frame", |lua, _| with(lua, |w| Ok(w.time.frame)));
        f.add_field_method_get("fps", |lua, _| with(lua, |w| Ok(w.time.fps)));
    }
}

pub(crate) fn to_blend(v: &Value, what: &str) -> LuaResult<spark_core::material::BlendMode> {
    let s = to_str(v, what)?;
    spark_core::material::BlendMode::parse(&s)
        .ok_or_else(|| rt(format!("{what}: unknown blend mode '{s}' (allowed: auto, opaque, alpha, additive)")))
}
