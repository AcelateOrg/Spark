//! Point and spot lights: `light({...})`, `spawn(..., { light = {...} })`, `obj.light.intensity = ...`.

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::{Color, Light, LightKind, ObjectId, World};

use crate::convert::*;
use crate::types::{Obj, apply_props, to_normal_map};

/// Smallest light range, as declared in the registry.
const MIN_RANGE: f32 = 0.01;

/// Light-spec keys read by `to_light`; the rest of `LightSpec` (`position`, `rotation`, `parent`, `name`) are ordinary
/// object properties handled by `apply_props`. The list is the same as the light component's fields.
pub(crate) const LIGHT_KEYS: &[&str] =
    &["type", "color", "intensity", "range", "shadows", "layers", "cookie", "profile", "baked", "angle", "softness", "width", "height"];

fn default_light(kind: &str, what: &str) -> LuaResult<Light> {
    match kind {
        "point" | "omni" => Ok(Light::point(Color::WHITE, 1.0, 10.0)),
        "spot" | "cone" | "flashlight" => Ok(Light::spot(Color::WHITE, 1.0, 15.0, 45f32.to_radians(), 0.3)),
        "rect" | "area" => Ok(Light::rect(Color::WHITE, 5.0, 10.0, 1.0, 1.0)),
        other => Err(rt(format!("{what}: unknown light type '{other}' (use \"point\", \"spot\" or \"rect\")"))),
    }
}

fn is_light_key(k: &str) -> bool {
    LIGHT_KEYS.contains(&k)
}

/// `cookie` and `profile` may load a file, which needs the world; the other keys do not.
fn set_light_texture(w: &mut World, l: &mut Light, k: &str, v: &Value, what: &str) -> LuaResult<()> {
    let texture = to_normal_map(w, v, &format!("{what}.{k}"))?;
    if k == "cookie" {
        l.cookie = texture
    } else {
        l.profile = texture
    }
    Ok(())
}

fn is_texture_key(k: &str) -> bool {
    matches!(k, "cookie" | "profile")
}

/// Assignment to one member of the live handle.
pub(crate) fn assign_light_key(lua: &Lua, id: ObjectId, k: &str, v: &Value) -> LuaResult<()> {
    if !is_texture_key(k) {
        return with_light(lua, id, |l| set_light_key(l, k, v, "light"));
    }
    with(lua, |w| {
        let mut light = w.scene.get(id).ok_or_else(dead)?.light.ok_or_else(|| rt("light was removed from this object"))?;
        set_light_texture(w, &mut light, k, v, "light")?;
        w.scene.get_mut(id).ok_or_else(dead)?.light = Some(light);
        Ok(())
    })
}

fn set_light_key(l: &mut Light, k: &str, v: &Value, what: &str) -> LuaResult<()> {
    let w = format!("{what}.{k}");
    match k {
        "type" => {
            let mut fresh = default_light(&to_str(v, &w)?, what)?;
            fresh.color = l.color;
            fresh.intensity = l.intensity;
            fresh.shadows = l.shadows;
            fresh.layers = l.layers;
            fresh.cookie = l.cookie;
            fresh.profile = l.profile;
            fresh.baked = l.baked;
            *l = fresh;
        }
        "color" => l.color = to_color(v, &w)?,
        "intensity" => l.intensity = non_negative(to_num(v, &w)?, &w)?,
        "range" => {
            let r = positive(to_num(v, &w)?, &w)?;
            if r < MIN_RANGE {
                return Err(rt(format!("{w}: must be {MIN_RANGE} or more (metres), got {r}")));
            }
            l.range = r;
        }
        "shadows" => l.shadows = to_bool(v, &w)?,
        "layers" => l.layers = to_layers(v, &w)?,
        "baked" => l.baked = to_bool(v, &w)?,
        "width" | "height" => {
            let n = in_range(to_num(v, &w)?, 0.01, 1000.0, &w, " metres")?;
            let LightKind::Rect { width, height } = &mut l.kind else {
                return Err(rt(format!("{w}: only rectangle lights have '{k}' (set type = \"rect\")")));
            };
            *(if k == "width" { width } else { height }) = n;
        }
        "angle" | "softness" => {
            let n = to_num(v, &w)?;
            let LightKind::Spot { angle, softness } = &mut l.kind else {
                return Err(rt(format!("{w}: only spot lights have '{k}' (set type = \"spot\")")));
            };
            if k == "angle" {
                // Degrees, like camera.fov (the cone a designer sees); radians given by mistake are below 1.
                *angle = in_range(n, 1.0, 179.0, &w, " degrees (the full cone of the spot)")?.to_radians();
            } else {
                *softness = in_range(n, 0.0, 1.0, &w, "")?;
            }
        }
        _ => return Err(rt(format!("{what}: unknown field '{k}' (allowed: {})", LIGHT_KEYS.join(", ")))),
    }
    Ok(())
}

/// `true`, `"point"`, `"spot"`, `"rect"` or a table with the keys of [`LIGHT_KEYS`].
pub(crate) fn to_light(w: &mut World, v: &Value, what: &str) -> LuaResult<Light> {
    match v {
        Value::Boolean(true) => default_light("point", what),
        Value::String(s) => default_light(&s.to_string_lossy(), what),
        Value::Table(t) => {
            let kind: Option<String> = t.get("type")?;
            let mut l = default_light(kind.as_deref().unwrap_or("point"), what)?;
            for pair in t.pairs::<String, Value>() {
                let (k, v) = pair?;
                if is_texture_key(&k) {
                    set_light_texture(w, &mut l, &k, &v, what)?;
                } else if k != "type" {
                    set_light_key(&mut l, &k, &v, what)?;
                }
            }
            Ok(l)
        }
        _ => Err(rt(format!(
            "{what}: expected \"point\", \"spot\", \"rect\" or a table {{ type, color, range, ... }}, got {}",
            v.type_name()
        ))),
    }
}

/// `obj.light`: live view of an object's light.
pub struct LightRef(pub(crate) ObjectId);

pub(crate) fn with_light<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Light) -> LuaResult<R>) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get_mut(id).ok_or_else(dead)?;
        let l = o.light.as_mut().ok_or_else(|| rt("light was removed from this object"))?;
        f(l)
    })
}

impl UserData for LightRef {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // type, color, intensity, range, shadows, layers, cookie, profile: generated from the registry. `angle`,
        // `softness`, `width` and `height` belong to one variant of the kind, so they stay hand-written.
        crate::reflect_bind::add_light_fields(f);
        f.add_field_method_get("angle", |lua, this| {
            with_light(lua, this.0, |l| {
                Ok(match l.kind {
                    LightKind::Spot { angle, .. } => Some(angle.to_degrees()),
                    _ => None,
                })
            })
        });
        f.add_field_method_get("softness", |lua, this| {
            with_light(lua, this.0, |l| {
                Ok(match l.kind {
                    LightKind::Spot { softness, .. } => Some(softness),
                    _ => None,
                })
            })
        });
        f.add_field_method_get("width", |lua, this| {
            with_light(lua, this.0, |l| Ok(if let LightKind::Rect { width, .. } = l.kind { Some(width) } else { None }))
        });
        f.add_field_method_get("height", |lua, this| {
            with_light(lua, this.0, |l| Ok(if let LightKind::Rect { height, .. } = l.kind { Some(height) } else { None }))
        });
        for key in ["angle", "softness", "width", "height"] {
            f.add_field_method_set(key, move |lua, this, v: Value| with_light(lua, this.0, |l| set_light_key(l, key, &v, "light")));
        }
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(mlua::MetaMethod::ToString, |lua, this, ()| {
            with_light(lua, this.0, |l| {
                Ok(format!("Light({:?}, range {:.1}, intensity {:.2}, shadows {})", l.kind, l.range, l.intensity, l.shadows))
            })
        });
    }
}

pub(crate) fn add_object_fields<F: UserDataFields<Obj>>(f: &mut F) {
    f.add_field_method_get("light", |lua, this| {
        with(lua, |w| Ok(w.scene.get(this.0).ok_or_else(dead)?.light.is_some().then_some(LightRef(this.0))))
    });
    f.add_field_method_set("light", |lua, this, v: Value| {
        with(lua, |w| {
            let light = if v.is_nil() || v == Value::Boolean(false) { None } else { Some(to_light(w, &v, "obj.light")?) };
            w.scene.get_mut(this.0).ok_or_else(dead)?.light = light;
            Ok(())
        })
    });
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "light",
        lua.create_function(|lua, props: Option<Table>| {
            let rest = lua.create_table()?;
            let spec = lua.create_table()?;
            if let Some(p) = &props {
                for pair in p.pairs::<String, Value>() {
                    let (k, v) = pair?;
                    if is_light_key(&k) { spec.set(k, v)? } else { rest.set(k, v)? }
                }
            }
            with(lua, |w| {
                let light = to_light(w, &Value::Table(spec), "light")?;
                let id = w.spawn_empty();
                w.scene.get_mut(id).ok_or_else(dead)?.light = Some(light);
                if let Err(e) = apply_props(w, id, Some(rest)) {
                    w.destroy_object(id);
                    return Err(e);
                }
                Ok(Obj(id))
            })
        })?,
    )?;
    Ok(())
}
