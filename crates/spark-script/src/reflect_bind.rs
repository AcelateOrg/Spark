//! Luau field accessors of `Object` generated from the component registry (ADR 0004, steps C-7 to C-9).
//!
//! The list of fields (which names exist, on which component) comes from the registry: every field with a `lua` name of
//! the node (`name`, `visible`) and of the components whose names are flat on the object (`transform`, `material`,
//! `body`: `position`, `color`, `velocity`, ...) gets a getter and a setter on `Obj`; the `lua` names of the `light`
//! component become the members of the `obj.light` handle. The accessors themselves are small typed functions looked
//! up by the field's registry path (`"material.metallic"`): scripts read and write these on thousands of objects per
//! frame, so they touch the typed `Object` fields directly instead of going through `spark_reflect::Value`.
//!
//! The argument forms and error messages are the ones the hand-written closures had (`to_vec3`, `to_color`, Luau
//! truthiness for flags, `Num` arguments reporting as `bad argument #2 to Obj.metallic`, ...); `tests/bind_errors.rs`
//! is the snapshot. Side effects stay in the accessors: `metallic` / `roughness` turn `pbr` on (`with_metallic`),
//! `blend` accepts the `"transparent"` / `"add"` aliases (`BlendMode::parse`), rotation stays radians in Luau.
//!
//! Spawn tables (`spawn(mesh, mat, { color = ... })`) use the same accessors through [`prop_accessor`]: only the
//! argument checks differ (`property 'color'` in messages, flags must be booleans).
//!
//! Hand-written adapters (handles and values that are not plain fields): `material`, `shader`, `normal_map`, `orm_map`,
//! `mesh`, `lod`, `body`, `light`, `parent`, the `angle` / `softness` members of a spot light, and the `x` / `y` / `z`
//! shortcuts.

use std::sync::{Arc, OnceLock};

use mlua::{IntoLua, Lua, UserDataFields, Value};
use spark_core::material::BlendMode;
use spark_core::registry::{LuaScope, registry};
use spark_core::{Body, BodyKind, Color, Light, LightKind, Object, Quat, Transform, Vec3};

use crate::convert::*;
use crate::light::{LightRef, assign_light_key, with_light};
use crate::types::{LuaColor, LuaTexture, Obj, data_table, read, to_blend, to_data};

/// How an argument is checked: the Luau name of the field, the word that starts its error messages, and whether the
/// value comes from a spawn table (`property 'x'` messages, flags must be booleans) or from a field assignment.
pub(crate) struct Ctx<'a> {
    pub what: &'a str,
    pub name: &'a str,
    pub spawn: bool,
}

/// Keep the same conversion and assignment for spawn tables and live objects. The
/// latter can borrow only the pose rather than marking every component as replaceable.
enum TransformEdit {
    Position(Vec3),
    Rotation(Quat),
    Scale(Vec3),
}

impl TransformEdit {
    fn apply(self, target: &mut Transform) {
        match self {
            Self::Position(p) => target.position = p,
            Self::Rotation(q) => target.rotation = q,
            Self::Scale(s) => target.scale = s,
        }
    }
}

/// A converted argument, ready to be stored (conversion happens before the world is touched, as it always did).
enum Staged {
    Vec3(Vec3),
    Transform(TransformEdit),
    Str(String),
    Bool(bool),
    Color(Color),
    Num(f32),
    OptNum(Option<f32>),
    Blend(BlendMode),
    Data([f32; 4]),
    Layers(u32),
    Pair(f32, f32),
    Billboard(spark_core::material::Billboard),
}

/// How one registry field is read and written from Luau.
pub(crate) struct Accessor {
    /// Registry path of the field: `"name"`, `"visible"`, `"transform.position"`, `"material.metallic"`.
    path: &'static str,
    get: fn(&Lua, &Object) -> LuaResult<Value>,
    /// Converts the Luau value.
    stage: fn(&Value, &Ctx) -> LuaResult<Staged>,
    /// Stores it; `what` is the field's name in messages (for the error of a missing body).
    set: fn(&mut Object, Staged, &str) -> LuaResult<()>,
}

impl Accessor {
    /// Converts and stores a value of a spawn table (`what` = `property 'color'`).
    pub(crate) fn apply_prop(&self, o: &mut Object, v: &Value, name: &str, what: &str) -> LuaResult<()> {
        let staged = (self.stage)(v, &Ctx { what, name, spawn: true })?;
        (self.set)(o, staged, what)
    }
}

/// `Num` arguments (`Num(v): Num` in the old closures) failed inside mlua's argument conversion: `bad argument #2 to
/// Obj.metallic: ...`. Spawn tables report the plain message.
// `mlua::Error::BadArgument` holds its cause in an `Arc` (mlua is built without the `send` feature).
#[allow(clippy::arc_with_non_send_sync)]
fn number(v: &Value, c: &Ctx) -> LuaResult<f32> {
    if c.spawn {
        return to_num(v, c.what);
    }
    to_num(v, "argument").map_err(|e| mlua::Error::BadArgument {
        to: Some(format!("Obj.{}", c.name)),
        pos: 2,
        name: None,
        cause: Arc::new(e),
    })
}

/// Flags: Luau truthiness for assignments (`v: bool` of the old closures), booleans only in spawn tables.
fn flag(v: &Value, c: &Ctx) -> LuaResult<bool> {
    if c.spawn { to_bool(v, c.what) } else { Ok(!matches!(v, Value::Nil | Value::Boolean(false))) }
}

fn body_of<'a>(o: &'a mut Object, what: &str) -> LuaResult<&'a mut Body> {
    o.body.as_mut().ok_or_else(|| crate::physics::no_body(what))
}

/// Stores `$staged` when it is the expected variant (the conversion of the same accessor made it).
macro_rules! store {
    ($o:ident, $pat:pat => $body:expr) => {
        |$o: &mut Object, s: Staged, _: &str| -> LuaResult<()> {
            if let $pat = s {
                $body;
            }
            Ok(())
        }
    };
}

fn color_value(lua: &Lua, c: Color) -> LuaResult<Value> {
    LuaColor(c).into_lua(lua)
}

fn set_transform(o: &mut Object, value: Staged, _: &str) -> LuaResult<()> {
    if let Staged::Transform(edit) = value {
        edit.apply(&mut o.transform);
    }
    Ok(())
}

const ACCESSORS: &[Accessor] = &[
    Accessor {
        path: "name",
        get: |lua, o| Ok(Value::String(lua.create_string(&o.name)?)),
        stage: |v, c| to_str(v, c.what).map(Staged::Str),
        set: store!(o, Staged::Str(n) => o.name = n),
    },
    Accessor {
        path: "visible",
        get: |_, o| Ok(Value::Boolean(o.visible)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.visible = b),
    },
    Accessor {
        path: "transform.position",
        get: |_, o| Ok(Value::Vector(vv(o.transform.position))),
        stage: |v, c| to_vec3(v, c.what).map(|p| Staged::Transform(TransformEdit::Position(p))),
        set: set_transform,
    },
    Accessor {
        path: "transform.rotation",
        get: |_, o| Ok(Value::Vector(vv(euler(o.transform.rotation)))),
        stage: |v, c| to_vec3(v, c.what).map(|e| Staged::Transform(TransformEdit::Rotation(from_euler(e)))),
        set: set_transform,
    },
    Accessor {
        path: "transform.scale",
        get: |_, o| Ok(Value::Vector(vv(o.transform.scale))),
        stage: |v, c| to_scale(v, c.what).map(|p| Staged::Transform(TransformEdit::Scale(p))),
        set: set_transform,
    },
    Accessor {
        path: "material.color",
        get: |lua, o| color_value(lua, o.material.color),
        stage: |v, c| to_color(v, c.what).map(Staged::Color),
        set: store!(o, Staged::Color(x) => o.material.color = x),
    },
    Accessor {
        path: "material.data",
        get: |lua, o| data_table(lua, o.material.data).map(Value::Table),
        stage: |v, c| to_data(std::slice::from_ref(v), c.what).map(Staged::Data),
        set: store!(o, Staged::Data(d) => o.material.data = d),
    },
    Accessor {
        path: "material.blend",
        get: |lua, o| Ok(Value::String(lua.create_string(o.material.blend.name())?)),
        stage: |v, c| to_blend(v, c.what).map(Staged::Blend),
        set: store!(o, Staged::Blend(b) => o.material.blend = b),
    },
    Accessor {
        path: "material.double_sided",
        get: |_, o| Ok(Value::Boolean(o.material.double_sided)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.material.double_sided = b),
    },
    Accessor {
        path: "material.layers",
        get: |lua, o| layers_table(lua, o.material.layers),
        stage: |v, c| to_layers(v, c.what).map(Staged::Layers),
        set: store!(o, Staged::Layers(l) => o.material.layers = l),
    },
    Accessor {
        path: "material.mirror",
        get: |_, o| Ok(Value::Boolean(o.material.mirror)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.material.mirror = b),
    },
    Accessor {
        path: "material.iridescence",
        get: |_, o| Ok(Value::Number(o.material.iridescence as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.iridescence = n.clamp(0.0, 1.0)),
    },
    Accessor {
        path: "material.iridescence_thickness",
        get: |_, o| Ok(Value::Number(o.material.iridescence_thickness as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.iridescence_thickness = n.clamp(0.0, 2000.0)),
    },
    Accessor {
        path: "material.iridescence_ior",
        get: |_, o| Ok(Value::Number(o.material.iridescence_ior as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.iridescence_ior = n.clamp(1.0, 3.0)),
    },
    Accessor {
        path: "material.anisotropy",
        get: |_, o| Ok(Value::Number(o.material.anisotropy as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.anisotropy = n.clamp(-1.0, 1.0)),
    },
    Accessor {
        path: "material.anisotropy_rotation",
        get: |_, o| Ok(Value::Number(o.material.anisotropy_rotation as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.anisotropy_rotation = n),
    },
    Accessor {
        path: "material.height_scale",
        get: |_, o| Ok(Value::Number(o.material.height_scale as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.height_scale = n.clamp(0.0, 0.5)),
    },
    Accessor {
        path: "material.detail_tiling",
        get: |_, o| Ok(Value::Number(o.material.detail_tiling as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.detail_tiling = n.clamp(0.01, 1000.0)),
    },
    Accessor {
        path: "material.detail_strength",
        get: |_, o| Ok(Value::Number(o.material.detail_strength as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.detail_strength = n.clamp(0.0, 1.0)),
    },
    Accessor {
        path: "material.offset",
        get: |_, o| Ok(Value::Vector(mlua::Vector::new(o.material.offset.x, o.material.offset.y, 0.0))),
        stage: |v, c| to_offset(v, c.what).map(|(x, y)| Staged::Pair(x, y)),
        set: store!(o, Staged::Pair(x, y) => o.material.offset = spark_core::Vec2::new(x, y)),
    },
    Accessor {
        path: "material.billboard",
        get: |lua, o| Ok(Value::String(lua.create_string(o.material.billboard.name())?)),
        stage: |v, c| to_billboard(v, c.what).map(Staged::Billboard),
        set: store!(o, Staged::Billboard(b) => o.material.billboard = b),
    },
    Accessor {
        path: "material.outline_width",
        get: |_, o| Ok(Value::Number(o.material.outline_width as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.outline_width = n.clamp(0.0, spark_core::material::MAX_OUTLINE)),
    },
    Accessor {
        path: "material.outline_color",
        get: |lua, o| Ok(Value::UserData(lua.create_userdata(LuaColor(o.material.outline_color))?)),
        stage: |v, c| to_color(v, c.what).map(Staged::Color),
        set: store!(o, Staged::Color(k) => o.material.outline_color = k),
    },
    Accessor {
        path: "material.outline_through",
        get: |_, o| Ok(Value::Boolean(o.material.outline_through)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.material.outline_through = b),
    },
    Accessor {
        path: "material.wind",
        get: |_, o| Ok(Value::Number(o.material.wind as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(n) => o.material.wind = n.clamp(0.0, 4.0)),
    },
    Accessor {
        path: "material.cast_shadow",
        get: |_, o| Ok(Value::Boolean(o.material.cast_shadow)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.material.cast_shadow = b),
    },
    Accessor {
        path: "material.pbr",
        get: |_, o| Ok(Value::Boolean(o.material.pbr)),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: store!(o, Staged::Bool(b) => o.material.pbr = b),
    },
    Accessor {
        path: "material.metallic",
        get: |_, o| Ok(Value::Number(o.material.metallic as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        // Writing `metallic` / `roughness` from a script also turns `pbr` on and clamps to 0..1 (`with_metallic`).
        set: store!(o, Staged::Num(x) => o.material = o.material.with_metallic(x)),
    },
    Accessor {
        path: "material.roughness",
        get: |_, o| Ok(Value::Number(o.material.roughness as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(x) => o.material = o.material.with_roughness(x)),
    },
    Accessor {
        path: "material.alpha_cutoff",
        get: |_, o| Ok(Value::Number(o.material.alpha_cutoff as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: store!(o, Staged::Num(x) => o.material.alpha_cutoff = x.clamp(0.0, 1.0)),
    },
    Accessor {
        path: "material.emissive",
        get: |lua, o| color_value(lua, o.material.emissive),
        stage: |v, c| to_color(v, c.what).map(Staged::Color),
        set: store!(o, Staged::Color(x) => o.material.emissive = x),
    },
    // Body scalars. A body-less object reads as "no velocity, no mass, no sensor"; writing needs a body.
    Accessor {
        path: "body.velocity",
        get: |_, o| Ok(Value::Vector(vv(o.body.as_ref().map(|b| b.velocity).unwrap_or(Vec3::ZERO)))),
        stage: |v, c| to_vec3(v, c.what).map(Staged::Vec3),
        set: |o, s, w| {
            if let Staged::Vec3(x) = s {
                let body = body_of(o, w)?;
                if body.kind == BodyKind::Kinematic {
                    return Err(rt(format!("{w}: kinematic bodies are position-driven; move the object or use a dynamic body")));
                }
                body.velocity = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.angular_velocity",
        get: |_, o| Ok(Value::Vector(vv(o.body.as_ref().map(|b| b.angular_velocity).unwrap_or(Vec3::ZERO)))),
        stage: |v, c| to_vec3(v, c.what).map(Staged::Vec3),
        set: |o, s, w| {
            if let Staged::Vec3(x) = s {
                let body = body_of(o, w)?;
                if body.kind == BodyKind::Kinematic {
                    return Err(rt(format!("{w}: kinematic bodies are position-driven; rotate the object or use a dynamic body")));
                }
                body.angular_velocity = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.mass",
        get: |_, o| Ok(o.body.as_ref().and_then(|b| b.mass).map_or(Value::Nil, |m| Value::Number(m as f64))),
        // `nil` removes the mass (the physics engine derives it from the shape); a number must be greater than 0.
        stage: |v, c| {
            let m = if v.is_nil() { None } else { Some(number(v, c)?) };
            if let Some(m) = m {
                positive(m, c.what)?;
            }
            Ok(Staged::OptNum(m))
        },
        set: |o, s, w| {
            if let Staged::OptNum(m) = s {
                body_of(o, w)?.mass = m;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.gravity_scale",
        get: |_, o| Ok(o.body.as_ref().map_or(Value::Nil, |b| Value::Number(b.gravity_scale as f64))),
        stage: |v, c| number(v, c).map(Staged::Num),
        set: |o, s, w| {
            if let Staged::Num(x) = s {
                body_of(o, w)?.gravity_scale = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.layer",
        get: |lua, o| match o.body.as_ref() {
            Some(b) => Ok(Value::String(lua.create_string(spark_core::layer_name(&b.layer))?)),
            None => Ok(Value::Nil),
        },
        stage: |v, c| to_str(v, c.what).map(Staged::Str),
        set: |o, s, what| {
            if let Staged::Str(layer) = s {
                body_of(o, what)?.layer = layer;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.sensor",
        get: |_, o| Ok(Value::Boolean(o.body.as_ref().is_some_and(|b| b.sensor))),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: |o, s, w| {
            if let Staged::Bool(x) = s {
                body_of(o, w)?.sensor = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.solver_iterations",
        get: |_, o| Ok(o.body.as_ref().map_or(Value::Nil, |b| Value::Number(f64::from(b.solver_iterations)))),
        stage: |v, c| in_range(number(v, c)?, 0.0, 64.0, c.what, "").map(Staged::Num),
        set: |o, s, w| {
            if let Staged::Num(x) = s {
                body_of(o, w)?.solver_iterations = x as u32;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.surface",
        get: |lua, o| match o.body.as_ref() {
            Some(b) => Ok(Value::String(lua.create_string(&b.surface)?)),
            None => Ok(Value::Nil),
        },
        stage: |v, c| to_str(v, c.what).map(Staged::Str),
        set: |o, s, w| {
            if let Staged::Str(x) = s {
                body_of(o, w)?.surface = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.conveyor",
        get: |_, o| Ok(o.body.as_ref().map_or(Value::Nil, |b| Value::Vector(vv(b.conveyor)))),
        stage: |v, c| to_vec3(v, c.what).map(Staged::Vec3),
        set: |o, s, w| {
            if let Staged::Vec3(x) = s {
                body_of(o, w)?.conveyor = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.one_way",
        get: |_, o| Ok(Value::Boolean(o.body.as_ref().is_some_and(|b| b.one_way))),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: |o, s, w| {
            if let Staged::Bool(x) = s {
                body_of(o, w)?.one_way = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.climbable",
        get: |_, o| Ok(Value::Boolean(o.body.as_ref().is_some_and(|b| b.climbable))),
        stage: |v, c| flag(v, c).map(Staged::Bool),
        set: |o, s, w| {
            if let Staged::Bool(x) = s {
                body_of(o, w)?.climbable = x;
            }
            Ok(())
        },
    },
    Accessor {
        path: "body.in_water",
        get: |_, o| Ok(Value::Number(o.body.as_ref().map_or(0.0, |b| b.in_water) as f64)),
        stage: |v, c| number(v, c).map(Staged::Num),
        // The simulation writes this after every step; a script write would only last until the next one.
        set: |_, _, what| Err(rt(format!("{what}: read-only, the physics step writes it"))),
    },
];

/// The fields of the `light` component that are plain members of the handle. `set` is the shared validation of
/// light keys (`assign_light_key`, also used by spawn tables and `light({...})`: types, clamping, `type` resetting the kind).
struct LightAccessor {
    path: &'static str,
    get: fn(&Lua, &Light) -> LuaResult<Value>,
}

const LIGHT_ACCESSORS: &[LightAccessor] = &[
    LightAccessor {
        path: "light.kind",
        get: |lua, l| {
            Ok(Value::String(lua.create_string(match l.kind {
                LightKind::Point => "point",
                LightKind::Spot { .. } => "spot",
                LightKind::Rect { .. } => "rect",
            })?))
        },
    },
    LightAccessor { path: "light.color", get: |lua, l| color_value(lua, l.color) },
    LightAccessor { path: "light.intensity", get: |_, l| Ok(Value::Number(l.intensity as f64)) },
    LightAccessor { path: "light.range", get: |_, l| Ok(Value::Number(l.range as f64)) },
    LightAccessor { path: "light.shadows", get: |_, l| Ok(Value::Boolean(l.shadows)) },
    LightAccessor { path: "light.layers", get: |lua, l| layers_table(lua, l.layers) },
    LightAccessor { path: "light.cookie", get: |lua, l| l.cookie.map(LuaTexture).into_lua(lua) },
    LightAccessor { path: "light.profile", get: |lua, l| l.profile.map(LuaTexture).into_lua(lua) },
    LightAccessor { path: "light.baked", get: |_, l| Ok(Value::Boolean(l.baked)) },
];

/// `(luau name, registry path)` of the fields of the object that are bound from the registry, in registry order:
/// the node, then the components whose names are flat on the object. Fields without an accessor (`mesh`, `shader`,
/// `normal_map`, ...) are hand-written.
pub(crate) fn bound_fields() -> Vec<(&'static str, String)> {
    let reg = registry();
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for f in reg.node_info().fields {
        if let Some(lua) = f.lua {
            out.push((lua, f.name.to_string()));
        }
    }
    for c in reg.components.iter().filter(|c| c.lua == LuaScope::Object) {
        for f in c.info().fields {
            if let Some(lua) = f.lua {
                out.push((lua, format!("{}.{}", c.name, f.name)));
            }
        }
    }
    out.retain(|(_, path)| ACCESSORS.iter().any(|a| a.path == path));
    out
}

/// `(luau name, registry path)` of the members of the `obj.light` handle that are bound from the registry.
pub(crate) fn bound_light_fields() -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(c) = registry().component("light") {
        debug_assert_eq!(c.lua, LuaScope::Handle("light"));
        for f in c.info().fields {
            if let Some(lua) = f.lua {
                out.push((lua, format!("light.{}", f.name)));
            }
        }
    }
    out.retain(|(_, path)| LIGHT_ACCESSORS.iter().any(|a| a.path == path));
    out
}

/// What a name is called in messages: the body fields were `obj.velocity` in their errors, the others plain.
fn what_of(path: &str, lua_name: &str) -> String {
    if path.starts_with("body.") { format!("obj.{lua_name}") } else { lua_name.to_string() }
}

/// Registers the getter and setter of every bound field on `Obj`.
pub(crate) fn add_fields<F: UserDataFields<Obj>>(f: &mut F) {
    for (lua_name, path) in bound_fields() {
        let Some(acc) = ACCESSORS.iter().find(|a| a.path == path) else { continue };
        let (get, stage, set) = (acc.get, acc.stage, acc.set);
        // `obj.layer` is the one bound field that may hand out a collision layer: it goes through the world's
        // authoritative 32-name table like `add_body` / `obj.body = {...}` do.
        let is_layer = path == "body.layer";
        let what = what_of(&path, lua_name);
        f.add_field_method_get(lua_name, move |lua, this| read(lua, this.0, |_, o| get(lua, o))?);
        f.add_field_method_set(lua_name, move |lua, this, v: Value| {
            let staged = stage(&v, &Ctx { what: &what, name: lua_name, spawn: false })?;
            with(lua, |w| {
                if let Staged::Transform(edit) = staged {
                    edit.apply(w.scene.transform_mut(this.0).ok_or_else(dead)?);
                    return Ok(());
                }
                let new_layer = if is_layer {
                    match &staged {
                        Staged::Str(name) => Some(name.clone()),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(name) = &new_layer {
                    let o = w.scene.get(this.0).ok_or_else(dead)?;
                    o.body.as_ref().ok_or_else(|| crate::physics::no_body(&what))?;
                    spark_core::physics::check_new_layer(w, name).map_err(|e| rt(format!("{what}: {e}")))?;
                }
                let o = w.scene.get_mut(this.0).ok_or_else(dead)?;
                set(o, staged, &what)?;
                if let Some(name) = new_layer {
                    w.physics_mut().claim_layers(&[&name]);
                }
                Ok(())
            })
        });
    }
}

/// Registers the bound members of `obj.light` (`type`, `color`, `intensity`, `range`, `shadows`).
pub(crate) fn add_light_fields<F: UserDataFields<LightRef>>(f: &mut F) {
    for (lua_name, path) in bound_light_fields() {
        let Some(acc) = LIGHT_ACCESSORS.iter().find(|a| a.path == path) else { continue };
        let get = acc.get;
        f.add_field_method_get(lua_name, move |lua, this| with_light(lua, this.0, |l| get(lua, l)));
        f.add_field_method_set(lua_name, move |lua, this, v: Value| assign_light_key(lua, this.0, lua_name, &v));
    }
}

/// The accessor of a spawn-table key (`color`, `metallic`, `position`, ...). Body scalars are not spawn keys (`body =
/// { mass = 5 }` is), nor are the hand-written fields.
pub(crate) fn prop_accessor(key: &str) -> Option<&'static Accessor> {
    static PROPS: OnceLock<Vec<(&'static str, &'static Accessor)>> = OnceLock::new();
    let props = PROPS.get_or_init(|| {
        bound_fields()
            .into_iter()
            .filter(|(_, path)| !path.starts_with("body."))
            .filter_map(|(lua, path)| ACCESSORS.iter().find(|a| a.path == path).map(|a| (lua, a)))
            .collect()
    });
    props.iter().find(|(lua, _)| *lua == key).map(|(_, a)| *a)
}

/// Spawn-table keys that are not plain registry fields: handles and values with their own conversion.
pub(crate) const HAND_WRITTEN_PROPS: &[&str] = &[
    "parent",
    "shader",
    "lod",
    "normal_map",
    "orm_map",
    "emissive_map",
    "height_map",
    "detail_map",
    "detail_normal_map",
    "body",
    "body2d",
    "light",
];

/// Every key `spawn(mesh, mat, { ... })` accepts: the bound registry fields, then the hand-written ones.
pub(crate) fn prop_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> =
        bound_fields().into_iter().filter(|(_, path)| !path.starts_with("body.")).map(|(lua, _)| lua).collect();
    names.extend(HAND_WRITTEN_PROPS);
    names
}
