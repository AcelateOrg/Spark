//! `Shader` (custom WGSL) and `graphics` (resolution, sampling, shaders, post passes) globals.

use mlua::{IntoLua, Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value, Vector};
use spark_core::quality::Quality;
use spark_core::{ParamType, PassSize, PostPass, ShaderId, ShaderKind, TextureId, World};

use crate::convert::*;
use crate::types::{LuaColor, LuaTexture};

#[derive(Clone, Copy)]
pub struct LuaShader(pub ShaderId);

pub(crate) fn to_shader(v: &Value, what: &str) -> LuaResult<Option<ShaderId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::UserData(ud) => Ok(Some(ud.borrow::<LuaShader>().map_err(|_| rt(format!("{what}: expected a Shader or nil")))?.0)),
        _ => Err(rt(format!("{what}: expected a Shader (Shader.load(\"shaders/x.wgsl\")) or nil, got {}", v.type_name()))),
    }
}

fn kind_name(k: ShaderKind) -> &'static str {
    match k {
        ShaderKind::Surface => "surface",
        ShaderKind::Post => "post",
        ShaderKind::Compute => "compute",
    }
}

/// Numbers for a param of type `ty`: number, bool, vector, Color (-> linear), {x, y, z, w} / {1, 2, 3, 4}.
fn to_param(v: &Value, ty: ParamType, what: &str) -> LuaResult<Vec<f32>> {
    let n = ty.len();
    let out = match v {
        Value::Boolean(b) => vec![if *b { 1.0 } else { 0.0 }],
        Value::Number(_) | Value::Integer(_) => vec![to_num(v, what)?],
        Value::Vector(x) => vec![x.x(), x.y(), x.z()],
        Value::UserData(ud) if ud.is::<LuaColor>() => ud.borrow::<LuaColor>()?.0.to_linear().to_vec(),
        Value::String(_) => to_color(v, what)?.to_linear().to_vec(),
        Value::Table(t) => {
            let mut o = Vec::new();
            for (i, k) in ["x", "y", "z", "w"].iter().enumerate() {
                let a: Value = t.get(*k)?;
                let a = if a.is_nil() { t.get(i as i64 + 1)? } else { a };
                if a.is_nil() {
                    break;
                }
                o.push(to_num(&a, what)?);
            }
            o
        }
        _ => return Err(rt(format!("{what}: expected a number, vector, color or table, got {}", v.type_name()))),
    };
    Ok(match (n, out.len()) {
        (1, _) if out.len() == 1 => out,
        (2, 3) => out[..2].to_vec(),
        (4, 3) => vec![out[0], out[1], out[2], 1.0],
        _ => out,
    })
}

fn texture_arg(lua: &Lua, v: &Value, what: &str) -> LuaResult<Option<TextureId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::String(s) => {
            let p = s.to_string_lossy();
            Ok(Some(with(lua, |w| crate::pinned_texture(w, &p, what).map_err(rt))?))
        }
        Value::UserData(ud) => {
            Ok(Some(ud.borrow::<LuaTexture>().map_err(|_| rt(format!("{what}: expected a Texture, an image path or nil")))?.0))
        }
        _ => Err(rt(format!("{what}: expected a Texture, an image path or nil, got {}", v.type_name()))),
    }
}

/// `buffer1` -> 0.
fn buffer_slot(key: &str) -> Option<usize> {
    let n: usize = key.strip_prefix("buffer")?.parse().ok()?;
    (1..=spark_core::compute::SLOTS).contains(&n).then(|| n - 1)
}

fn get_field(lua: &Lua, id: ShaderId, key: &str) -> LuaResult<Value> {
    let data = with(lua, |w| Ok(w.assets.shader(id).cloned()))?.ok_or_else(|| rt("shader was unloaded"))?;
    match key {
        "name" => return Ok(Value::String(lua.create_string(&data.name)?)),
        "kind" => return Ok(Value::String(lua.create_string(kind_name(data.kind))?)),
        "vertex" if data.find_param("vertex").is_none() => return Ok(Value::Boolean(data.vertex)),
        "params" => {
            let t = lua.create_table()?;
            for (i, p) in data.params.iter().enumerate() {
                t.set(i + 1, p.name.as_str())?;
            }
            return Ok(Value::Table(t));
        }
        "texture1" | "texture2" => {
            let t = data.textures[if key == "texture1" { 0 } else { 1 }];
            return match t {
                Some(t) => Ok(Value::UserData(lua.create_userdata(LuaTexture(t))?)),
                None => Ok(Value::Nil),
            };
        }
        "output" => return data.output.map(LuaTexture).into_lua(lua),
        _ => {}
    }
    if let Some(slot) = buffer_slot(key) {
        return data.buffers[slot].map(crate::compute::LuaGpuBuffer).into_lua(lua);
    }
    let Some(p) = data.find_param(key) else {
        let names: Vec<&str> = data.params.iter().map(|p| p.name.as_str()).collect();
        return Err(rt(format!(
            "{}: no param or field '{key}' (params: {}; fields: name, kind, params, vertex, texture1, texture2, buffer1..buffer4, output)",
            data.name,
            if names.is_empty() { "none - declare `struct Params { ... }` in the shader".to_string() } else { names.join(", ") }
        )));
    };
    let Some(v) = data.param(key) else {
        return Ok(Value::Nil);
    };
    Ok(match p.ty {
        ParamType::F32 | ParamType::I32 | ParamType::U32 => Value::Number(v[0] as f64),
        ParamType::Vec2 => Value::Vector(Vector::new(v[0], v[1], 0.0)),
        ParamType::Vec3 => Value::Vector(Vector::new(v[0], v[1], v[2])),
        ParamType::Vec4 => {
            let t = lua.create_table()?;
            for (k, x) in ["x", "y", "z", "w"].iter().zip(v) {
                t.set(*k, x)?;
            }
            Value::Table(t)
        }
    })
}

fn set_field(lua: &Lua, id: ShaderId, key: &str, v: Value) -> LuaResult<()> {
    if key == "texture1" || key == "texture2" {
        let t = texture_arg(lua, &v, key)?;
        return with(lua, |w| {
            let s = w.assets.shader_mut(id).ok_or_else(|| rt("shader was unloaded"))?;
            s.textures[if key == "texture1" { 0 } else { 1 }] = t;
            Ok(())
        });
    }
    if let Some(slot) = buffer_slot(key) {
        let buffer = crate::compute::to_buffer(&v, key)?;
        return with(lua, |w| {
            let s = w.assets.shader_mut(id).ok_or_else(|| rt("shader was unloaded"))?;
            if s.kind != ShaderKind::Compute && slot >= spark_core::compute::DRAWN_SLOTS {
                return Err(rt(format!("{}.{key}: a {} shader reads buffer1 and buffer2", s.name, kind_name(s.kind))));
            }
            s.buffers[slot] = buffer;
            Ok(())
        });
    }
    if key == "output" {
        let t = texture_arg(lua, &v, key)?;
        return with(lua, |w| {
            if t.is_some_and(|t| !w.assets.is_storage_texture(t)) {
                return Err(rt("output: a compute shader writes a texture made with Texture.compute(width, height)"));
            }
            let s = w.assets.shader_mut(id).ok_or_else(|| rt("shader was unloaded"))?;
            if s.kind != ShaderKind::Compute {
                return Err(rt(format!("{}.output: only a compute shader has one", s.name)));
            }
            s.output = t;
            Ok(())
        });
    }
    with(lua, |w| {
        let s = w.assets.shader_mut(id).ok_or_else(|| rt("shader was unloaded"))?;
        if key == "vertex" && s.find_param(key).is_none() {
            let Value::Boolean(on) = v else {
                return Err(rt(format!("{}.vertex: expected a boolean", s.name)));
            };
            s.set_vertex(on);
            return Ok(());
        }
        let Some(ty) = s.find_param(key).map(|p| p.ty) else {
            return Err(rt(s.set_param(key, &[]).unwrap_err()));
        };
        let what = format!("{}.{key}", s.name);
        let values = to_param(&v, ty, &what)?;
        s.set_param(key, &values).map_err(rt)
    })
}

impl UserData for LuaShader {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set", |lua, this, t: Table| {
            for pair in t.pairs::<String, Value>() {
                let (k, v) = pair?;
                set_field(lua, this.0, &k, v)?;
            }
            Ok(())
        });
        m.add_method("run", |lua, this, (x, y, z): (Option<u32>, Option<u32>, Option<u32>)| crate::compute::run(lua, this.0, [x, y, z]));
        m.add_meta_method(MetaMethod::Index, |lua, this, key: String| get_field(lua, this.0, &key));
        m.add_meta_method(MetaMethod::NewIndex, |lua, this, (key, v): (String, Value)| set_field(lua, this.0, &key, v));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaShader>| Ok(this.0 == other.0));
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| {
                Ok(match w.assets.shader(this.0) {
                    Some(s) => format!("Shader({}, {})", s.name, kind_name(s.kind)),
                    None => "Shader(unloaded)".into(),
                })
            })
        });
    }
}

/// The `graphics` global.
struct LuaRender;

fn filter_name(f: spark_core::TextureFilter) -> &'static str {
    match f {
        spark_core::TextureFilter::Nearest => "nearest",
        spark_core::TextureFilter::Linear => "linear",
    }
}

fn to_post(w: &World, v: &Value) -> LuaResult<Vec<PostPass>> {
    let one = |v: &Value, what: &str| -> LuaResult<PostPass> {
        let (shader, size) = match v {
            Value::Table(t) => {
                let mut size = PassSize::Screen;
                for pair in t.pairs::<String, Value>() {
                    let (k, x) = pair?;
                    match k.as_str() {
                        "shader" => {}
                        "size" => {
                            size = match to_str(&x, &format!("{what}.size"))?.as_str() {
                                "screen" => PassSize::Screen,
                                "scene" => PassSize::Scene,
                                s => return Err(rt(format!("{what}.size: unknown '{s}' (use \"screen\" or \"scene\")"))),
                            }
                        }
                        _ => return Err(rt(format!("{what}: unknown field '{k}' (allowed: shader, size)"))),
                    }
                }
                (to_shader(&t.get::<Value>("shader")?, &format!("{what}.shader"))?, size)
            }
            other => (to_shader(other, what)?, PassSize::Screen),
        };
        let shader = shader.ok_or_else(|| rt(format!("{what}: expected a post Shader")))?;
        match w.assets.shader(shader) {
            Some(s) if s.kind == ShaderKind::Post => Ok(PostPass { shader, size }),
            Some(s) => Err(rt(format!("{what}: {} is not a post shader; post passes need `fn post(p: PostInput) -> vec4<f32>`", s.name))),
            None => Err(rt(format!("{what}: shader was unloaded"))),
        }
    };
    match v {
        Value::Nil | Value::Boolean(false) => Ok(Vec::new()),
        Value::UserData(_) => Ok(vec![one(v, "graphics.post")?]),
        Value::Table(t) if t.contains_key("shader")? => Ok(vec![one(v, "graphics.post")?]),
        Value::Table(t) => {
            let mut out = Vec::new();
            for (i, x) in t.sequence_values::<Value>().enumerate() {
                out.push(one(&x?, &format!("graphics.post[{}]", i + 1))?);
            }
            Ok(out)
        }
        _ => Err(rt(format!("graphics.post: expected a Shader, a list of shaders or nil, got {}", v.type_name()))),
    }
}

/// Every field `graphics` accepts, for the error a typo gets (it is the settings surface, not a small table).
const RENDER_KEYS: &[&str] = &[
    "height",
    "scale",
    "render_scale",
    "upscale",
    "sharpness",
    "msaa",
    "meshlet_lod",
    "virtual_geometry",
    "virtual_error",
    "virtual_memory",
    "shadows",
    "shadow_distance",
    "shadow_cascades",
    "shadow_size",
    "light_shadows",
    "volumetric_light",
    "ssr",
    "ssgi",
    "ssgi_distance",
    "ray_tracing",
    "rt_reflections",
    "rt_shadows",
    "rt_ao",
    "rt_ao_distance",
    "rt_gi",
    "rt_distance",
    "rt_sun_size",
    "rt_light_size",
    "rt_half_resolution",
    "gi_probes",
    "clouds",
    "hdr",
    "gi_volumes",
    "gi_bake",
    "lightmap",
    "gi_stream",
    "gi_stream_status",
    "virtual_stats",
    "contact_shadows",
    "contact_shadow_length",
    "fog_falloff",
    "fog_height",
    "wind",
    "lod_fade",
    "quality",
    "texture_budget",
    "animation_lod",
    "transparent_layers",
    "mirrors",
    "mirror_resolution",
    "ssr_distance",
    "light_shadow_soft",
    "light_shadow_size",
    "light_shadow_updates",
    "filter",
    "shader",
    "post",
    "scene_width",
    "scene_height",
    "tonemap",
    "debug_view",
    "taa",
    "dither",
    "fxaa",
    "bloom",
    "auto_exposure",
    "ssao",
    "motion_blur",
    "dof",
    "color_grading",
    "vignette",
    "film_grain",
    "chromatic_aberration",
    "lut",
    "lens_flare",
    "dynamic_resolution",
];

impl UserData for LuaRender {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // A mistyped field is a fall-back after mlua's regular setters, so this only sees unknown names.
        m.add_meta_method(MetaMethod::NewIndex, |_, _, (key, _): (Value, Value)| -> LuaResult<()> {
            let name = match key {
                Value::String(s) => s.to_string_lossy(),
                other => other.type_name().to_string(),
            };
            if name == "gi_stream_status" || name == "virtual_stats" {
                return Err(rt(format!("graphics.{name} is read-only")));
            }
            if name == "ray_tracing" {
                return Err(rt("graphics.ray_tracing is read-only: it tells whether the device can trace rays (turn on graphics.rt_reflections, rt_shadows, rt_ao or rt_gi)"));
            }
            Err(rt(format!("graphics: unknown field '{name}' (allowed: {})", RENDER_KEYS.join(", "))))
        });
    }

    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("height", |lua, _| with(lua, |w| Ok(w.render.height)));
        f.add_field_method_set("height", |lua, _, v: Value| {
            let h = match v {
                Value::Nil | Value::Boolean(false) => None,
                _ => Some(to_num(&v, "graphics.height")?.max(1.0) as u32),
            };
            with(lua, |w| {
                w.render.height = h;
                Ok(())
            })
        });
        f.add_field_method_get("scale", |lua, _| with(lua, |w| Ok(w.render.scale)));
        f.add_field_method_set("scale", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.scale = v.clamp(0.05, 2.0);
                Ok(())
            })
        });
        f.add_field_method_get("render_scale", |lua, _| with(lua, |w| Ok(w.render.render_scale())));
        f.add_field_method_set("render_scale", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.set_render_scale(v);
                Ok(())
            })
        });
        f.add_field_method_get("upscale", |lua, _| with(lua, |w| Ok(w.render.upscale.name())));
        f.add_field_method_set("upscale", |lua, _, v: Value| {
            let name = to_str(&v, "graphics.upscale")?.to_ascii_lowercase();
            let Some(f) = spark_core::render::Upscale::from_name(&name) else {
                return Err(rt(format!("graphics.upscale: unknown mode '{name}' (use \"linear\", \"nearest\" or \"fsr\")")));
            };
            with(lua, |w| {
                w.render.upscale = f;
                Ok(())
            })
        });
        f.add_field_method_get("sharpness", |lua, _| with(lua, |w| Ok(w.render.sharpness)));
        f.add_field_method_set("sharpness", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.sharpness = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("msaa", |lua, _| with(lua, |w| Ok(w.render.msaa)));
        f.add_field_method_set("msaa", |lua, _, v: Value| {
            let n = match v {
                Value::Boolean(b) => {
                    if b {
                        4
                    } else {
                        1
                    }
                }
                _ => to_num(&v, "graphics.msaa")?.clamp(1.0, 8.0) as u32,
            };
            with(lua, |w| {
                w.render.msaa = n;
                Ok(())
            })
        });
        f.add_field_method_get("meshlet_lod", |lua, _| with(lua, |w| Ok(w.render.meshlet_lod)));
        f.add_field_method_set("meshlet_lod", |lua, _, value: bool| {
            with(lua, |w| {
                w.render.meshlet_lod = value;
                Ok(())
            })
        });
        f.add_field_method_get("virtual_geometry", |lua, _| with(lua, |w| Ok(w.render.virtual_geometry)));
        f.add_field_method_set("virtual_geometry", |lua, _, on: bool| {
            with(lua, |w| {
                w.render.virtual_geometry = on;
                Ok(())
            })
        });
        f.add_field_method_get("virtual_error", |lua, _| with(lua, |w| Ok(w.render.virtual_error)));
        f.add_field_method_set("virtual_error", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.virtual_error = if v.is_finite() { v.clamp(0.1, 64.0) } else { 1.0 };
                Ok(())
            })
        });
        f.add_field_method_get("virtual_memory", |lua, _| with(lua, |w| Ok(w.render.virtual_memory)));
        f.add_field_method_set("virtual_memory", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.virtual_memory = v.clamp(1.0, 65536.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("shadows", |lua, _| with(lua, |w| Ok(w.render.shadows)));
        f.add_field_method_set("shadows", |lua, _, v: bool| {
            with(lua, |w| {
                w.render.shadows = v;
                Ok(())
            })
        });
        f.add_field_method_get("shadow_distance", |lua, _| with(lua, |w| Ok(w.render.shadow_distance)));
        f.add_field_method_set("shadow_distance", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.shadow_distance = v.max(1.0);
                Ok(())
            })
        });
        f.add_field_method_get("shadow_cascades", |lua, _| with(lua, |w| Ok(w.render.shadow_cascades)));
        f.add_field_method_set("shadow_cascades", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.shadow_cascades = v.clamp(1.0, 4.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("shadow_size", |lua, _| with(lua, |w| Ok(w.render.shadow_size)));
        f.add_field_method_set("shadow_size", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.shadow_size = v.clamp(256.0, 8192.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("light_shadows", |lua, _| with(lua, |w| Ok(w.render.light_shadows)));
        f.add_field_method_set("light_shadows", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.light_shadows = v.clamp(0.0, spark_core::Light::MAX_SHADOWED as f32) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("volumetric_light", |lua, _| with(lua, |w| Ok(w.render.volumetric_light)));
        f.add_field_method_set("volumetric_light", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.volumetric_light = v.clamp(0.0, 16.0);
                Ok(())
            })
        });
        f.add_field_method_get("ssr", |lua, _| with(lua, |w| Ok(w.render.ssr)));
        f.add_field_method_set("ssr", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.ssr = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("ssgi", |lua, _| with(lua, |w| Ok(w.render.ssgi)));
        f.add_field_method_set("ssgi", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.ssgi = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("ssgi_distance", |lua, _| with(lua, |w| Ok(w.render.ssgi_distance)));
        f.add_field_method_set("ssgi_distance", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.ssgi_distance = v.clamp(0.1, 100.0);
                Ok(())
            })
        });
        f.add_field_method_get("ray_tracing", |lua, _| with(lua, |w| Ok(w.ray_tracing)));
        f.add_field_method_get("rt_reflections", |lua, _| with(lua, |w| Ok(w.render.rt_reflections)));
        f.add_field_method_set("rt_reflections", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_reflections = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_shadows", |lua, _| with(lua, |w| Ok(w.render.rt_shadows)));
        f.add_field_method_set("rt_shadows", |lua, _, v: bool| {
            with(lua, |w| {
                w.render.rt_shadows = v;
                Ok(())
            })
        });
        f.add_field_method_get("rt_ao", |lua, _| with(lua, |w| Ok(w.render.rt_ao)));
        f.add_field_method_set("rt_ao", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_ao = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_ao_distance", |lua, _| with(lua, |w| Ok(w.render.rt_ao_distance)));
        f.add_field_method_set("rt_ao_distance", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_ao_distance = v.clamp(0.05, 20.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_gi", |lua, _| with(lua, |w| Ok(w.render.rt_gi)));
        f.add_field_method_set("rt_gi", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_gi = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_distance", |lua, _| with(lua, |w| Ok(w.render.rt_distance)));
        f.add_field_method_set("rt_distance", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_distance = v.clamp(1.0, 2000.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_sun_size", |lua, _| with(lua, |w| Ok(w.render.rt_sun_size)));
        f.add_field_method_set("rt_sun_size", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_sun_size = v.clamp(0.0, 45.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_light_size", |lua, _| with(lua, |w| Ok(w.render.rt_light_size)));
        f.add_field_method_set("rt_light_size", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.rt_light_size = v.clamp(0.0, 5.0);
                Ok(())
            })
        });
        f.add_field_method_get("rt_half_resolution", |lua, _| with(lua, |w| Ok(w.render.rt_half_resolution)));
        f.add_field_method_set("rt_half_resolution", |lua, _, v: bool| {
            with(lua, |w| {
                w.render.rt_half_resolution = v;
                Ok(())
            })
        });
        f.add_field_method_get("gi_probes", |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.gi_probes)));
        f.add_field_method_set("gi_probes", |lua, _, v: Value| {
            let settings: Option<GiProbes> = fx_from_lua(&v)?;
            if let Some(g) = settings
                && !g.auto
                && (g.min.x >= g.max.x || g.min.y >= g.max.y || g.min.z >= g.max.z)
            {
                return Err(rt("graphics.gi_probes: min must be below max on every axis (or set auto = true)"));
            }
            with(lua, |w| {
                w.render.gi_probes = settings;
                Ok(())
            })
        });
        f.add_field_method_get("hdr", |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.hdr)));
        f.add_field_method_set("hdr", |lua, _, v: Value| {
            let settings = fx_from_lua(&v)?;
            with(lua, |w| {
                w.render.hdr = settings;
                Ok(())
            })
        });
        f.add_field_method_get("clouds", |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.clouds)));
        f.add_field_method_set("clouds", |lua, _, v: Value| {
            let settings: Option<Clouds> = fx_from_lua(&v)?;
            if settings.is_some_and(|c| c.top <= c.bottom) {
                return Err(rt("graphics.clouds: top must be above bottom"));
            }
            with(lua, |w| {
                w.render.clouds = settings;
                Ok(())
            })
        });
        f.add_field_method_get("gi_volumes", |lua, _| {
            with(lua, |w| {
                let boxes = w.render.gi_volumes.as_slice();
                if boxes.is_empty() {
                    return Ok(Value::Nil);
                }
                let list = lua.create_table_with_capacity(boxes.len(), 0)?;
                for (i, b) in boxes.iter().enumerate() {
                    let t = lua.create_table()?;
                    b.write(lua, &t)?;
                    t.raw_set("auto", Value::Nil)?;
                    list.raw_set(i + 1, t)?;
                }
                Ok(Value::Table(list))
            })
        });
        f.add_field_method_set("gi_volumes", |lua, _, value: Value| {
            let layout = gi_volumes(value)?;
            with(lua, |w| {
                w.render.gi_volumes = layout;
                Ok(())
            })
        });
        f.add_field_method_get("gi_bake", |lua, _| with(lua, |w| Ok(w.render.gi_bake.as_ref().map(|b| b.name().to_owned()))));
        f.add_field_method_set("gi_bake", |lua, _, value: Value| {
            let path = if value.is_nil() { None } else { Some(to_str(&value, "graphics.gi_bake")?) };
            with(lua, |w| {
                let bake = if let Some(path) = path {
                    crate::untimed(|| spark_core::gi_bake::GiBake::load(&w.assets.root, &path))
                        .map_err(|e| rt(format!("graphics.gi_bake: {e}")))?
                } else {
                    None
                };
                w.render.gi_bake = bake;
                Ok(())
            })
        });
        f.add_field_method_get("lightmap", |lua, _| with(lua, |w| Ok(w.render.lightmap.as_ref().map(|m| m.name.clone()))));
        f.add_field_method_set("lightmap", |lua, _, value: Value| {
            let path = if value.is_nil() { None } else { Some(to_str(&value, "graphics.lightmap")?) };
            with(lua, |w| {
                w.render.lightmap = match path {
                    Some(path) => crate::untimed(|| spark_core::lightmap::load(&w.assets.root, &path))
                        .map_err(|e| rt(format!("graphics.lightmap: {e}")))?
                        .map(std::sync::Arc::new),
                    None => None,
                };
                Ok(())
            })
        });
        f.add_field_method_get("gi_stream", |lua, _| {
            with(lua, |w| {
                w.render.gi_stream.as_ref().map(|plan| lua.create_sequence_from(plan.paths().iter().map(String::as_str))).transpose()
            })
        });
        f.add_field_method_set("gi_stream", |lua, _, value: Value| {
            let mut paths = Vec::new();
            if let Some(list) = gi_list(value, "gi_stream", "paths")? {
                for i in 1..=list.raw_len() {
                    paths.push(to_str(&list.raw_get::<Value>(i)?, &format!("graphics.gi_stream[{i}]"))?);
                }
            }
            with(lua, |w| {
                w.render.gi_stream = if paths.is_empty() {
                    None
                } else {
                    Some(spark_core::gi_bake::GiStream::new(&w.assets.root, &paths).map_err(|e| rt(format!("graphics.gi_stream: {e}")))?)
                };
                Ok(())
            })
        });
        f.add_field_method_get("virtual_stats", |lua, _| {
            let v = with(lua, |w| Ok(w.virtual_stats))?;
            let t = lua.create_table()?;
            for (name, value) in [
                ("meshes", f64::from(v.meshes)),
                ("objects", f64::from(v.objects)),
                ("full_triangles", v.full_triangles as f64),
                ("clusters", f64::from(v.clusters)),
                ("triangles", f64::from(v.triangles)),
                ("shadow_clusters", f64::from(v.shadow_clusters)),
                ("shadow_triangles", f64::from(v.shadow_triangles)),
                ("pages", f64::from(v.pages)),
                ("resident_pages", f64::from(v.resident_pages)),
                ("wanted_pages", f64::from(v.wanted_pages)),
                ("missing_pages", f64::from(v.missing_pages)),
                ("memory", v.page_bytes as f64),
                ("budget", v.budget_bytes as f64),
                ("pixel_error", f64::from(v.pixel_error)),
            ] {
                t.set(name, value)?;
            }
            Ok(t)
        });
        f.add_field_method_get("gi_stream_status", |lua, _| {
            with(lua, |w| w.render.gi_stream.as_ref().map(|plan| lua.create_sequence_from(plan.statuses())).transpose())
        });
        f.add_field_method_get("contact_shadows", |lua, _| with(lua, |w| Ok(w.render.contact_shadows)));
        f.add_field_method_set("contact_shadows", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.contact_shadows = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("contact_shadow_length", |lua, _| with(lua, |w| Ok(w.render.contact_shadow_length)));
        f.add_field_method_set("contact_shadow_length", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.contact_shadow_length = v.clamp(0.01, 10.0);
                Ok(())
            })
        });
        f.add_field_method_get("fog_falloff", |lua, _| with(lua, |w| Ok(w.render.fog_falloff)));
        f.add_field_method_set("fog_falloff", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.fog_falloff = v.clamp(0.0, 10.0);
                Ok(())
            })
        });
        f.add_field_method_get("wind", |lua, _| with(lua, |w| Ok(mlua::Vector::new(w.render.wind.x, 0.0, w.render.wind.y))));
        f.add_field_method_set("wind", |lua, _, v: Value| {
            let v = to_vec3(&v, "graphics.wind")?;
            with(lua, |w| {
                let v = spark_core::Vec2::new(v.x, v.z);
                w.render.wind = if v.is_finite() { v.clamp_length_max(2.0) } else { spark_core::Vec2::ZERO };
                Ok(())
            })
        });
        f.add_field_method_get("quality", |lua, _| with(lua, |w| Ok(w.render.quality().name())));
        f.add_field_method_set("quality", |lua, _, name: String| {
            let level = Quality::from_name(&name)
                .ok_or_else(|| rt(format!("graphics.quality: unknown level '{name}' ({})", Quality::NAMES.join(", "))))?;
            with(lua, |w| {
                w.render.set_quality(level);
                Ok(())
            })
        });
        f.add_field_method_get("lod_fade", |lua, _| with(lua, |w| Ok(w.render.lod_fade)));
        f.add_field_method_set("lod_fade", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.lod_fade = v.clamp(0.0, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("animation_lod", |lua, _| with(lua, |w| Ok(w.render.animation_lod)));
        f.add_field_method_set("animation_lod", |lua, _, on: bool| {
            with(lua, |w| {
                w.render.animation_lod = on;
                Ok(())
            })
        });
        f.add_field_method_get("transparent_layers", |lua, _| with(lua, |w| Ok(w.render.transparent_layers)));
        f.add_field_method_set("transparent_layers", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.transparent_layers = v.clamp(0.0, 16.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("mirrors", |lua, _| with(lua, |w| Ok(w.render.mirrors)));
        f.add_field_method_set("mirrors", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.mirrors = v.clamp(0.0, 4.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("mirror_resolution", |lua, _| with(lua, |w| Ok(w.render.mirror_resolution)));
        f.add_field_method_set("mirror_resolution", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.mirror_resolution = v.clamp(0.1, 1.0);
                Ok(())
            })
        });
        f.add_field_method_get("texture_budget", |lua, _| with(lua, |w| Ok(w.render.texture_budget)));
        f.add_field_method_set("texture_budget", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.texture_budget = v.clamp(0.0, 65536.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("fog_height", |lua, _| with(lua, |w| Ok(w.render.fog_height)));
        f.add_field_method_set("fog_height", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.fog_height = v;
                Ok(())
            })
        });
        f.add_field_method_get("ssr_distance", |lua, _| with(lua, |w| Ok(w.render.ssr_distance)));
        f.add_field_method_set("ssr_distance", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.ssr_distance = v.clamp(0.1, 1000.0);
                Ok(())
            })
        });
        f.add_field_method_get("light_shadow_soft", |lua, _| with(lua, |w| Ok(w.render.light_shadow_soft)));
        f.add_field_method_set("light_shadow_soft", |lua, _, v: bool| {
            with(lua, |w| {
                w.render.light_shadow_soft = v;
                Ok(())
            })
        });
        f.add_field_method_get("light_shadow_size", |lua, _| with(lua, |w| Ok(w.render.light_shadow_size)));
        f.add_field_method_set("light_shadow_size", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.light_shadow_size = v.clamp(64.0, 2048.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("light_shadow_updates", |lua, _| with(lua, |w| Ok(w.render.light_shadow_updates)));
        f.add_field_method_set("light_shadow_updates", |lua, _, Num(v): Num| {
            with(lua, |w| {
                w.render.light_shadow_updates = v.max(0.0) as u32;
                Ok(())
            })
        });
        f.add_field_method_get("filter", |lua, _| with(lua, |w| Ok(filter_name(w.render.filter))));
        f.add_field_method_set("filter", |lua, _, v: Value| {
            let f = to_filter(&v, "graphics.filter")?;
            with(lua, |w| {
                w.render.filter = f;
                Ok(())
            })
        });
        f.add_field_method_get("shader", |lua, _| with(lua, |w| Ok(w.render.shader.map(LuaShader))));
        f.add_field_method_set("shader", |lua, _, v: Value| {
            let s = to_shader(&v, "graphics.shader")?;
            with(lua, |w| {
                if let Some(d) = s.and_then(|s| w.assets.shader(s))
                    && d.kind != ShaderKind::Surface
                {
                    return Err(rt(format!("graphics.shader: {} is a post shader; use graphics.post = {{ shader }}", d.name)));
                }
                w.render.shader = s;
                Ok(())
            })
        });
        f.add_field_method_get("post", |lua, _| {
            let post = with(lua, |w| Ok(w.render.post.clone()))?;
            let t = lua.create_table()?;
            // A pass at the scene size reads back as `{ shader = s, size = "scene" }`, so writing it back keeps it.
            for (i, p) in post.iter().enumerate() {
                match p.size {
                    PassSize::Screen => t.set(i + 1, LuaShader(p.shader))?,
                    PassSize::Scene => {
                        let pass = lua.create_table()?;
                        pass.set("shader", LuaShader(p.shader))?;
                        pass.set("size", "scene")?;
                        t.set(i + 1, pass)?;
                    }
                }
            }
            Ok(t)
        });
        f.add_field_method_set("post", |lua, _, v: Value| {
            with(lua, |w| {
                let p = to_post(w, &v)?;
                w.render.post = p;
                Ok(())
            })
        });
        f.add_field_method_get("scene_width", |lua, _| {
            with(lua, |w| {
                let (ow, oh) = w.canvas.output_size();
                Ok(w.render.internal_size(ow, oh).0)
            })
        });
        f.add_field_method_get("scene_height", |lua, _| {
            with(lua, |w| {
                let (ow, oh) = w.canvas.output_size();
                Ok(w.render.internal_size(ow, oh).1)
            })
        });

        // ── Built-in post-processing effects ───────────────────────────
        // Each effect: nil / false = off, true = default settings, table = settings (missing keys
        // keep their defaults, unknown keys and wrong types are errors). Reading gives the table.
        use spark_core::render::*;

        f.add_field_method_get("tonemap", |lua, _| {
            with(lua, |w| {
                Ok(match w.render.postfx.tonemap {
                    Tonemap::Off => "off",
                    Tonemap::Aces => "aces",
                    Tonemap::Reinhard => "reinhard",
                    Tonemap::Hejl => "hejl",
                })
            })
        });
        f.add_field_method_set("tonemap", |lua, _, v: String| {
            let t = match v.as_str() {
                "off" => Tonemap::Off,
                "aces" => Tonemap::Aces,
                "reinhard" => Tonemap::Reinhard,
                "hejl" => Tonemap::Hejl,
                s => return Err(rt(format!("graphics.tonemap: unknown '{s}' (use \"off\", \"aces\", \"reinhard\", \"hejl\")"))),
            };
            with(lua, |w| {
                w.render.postfx.tonemap = t;
                Ok(())
            })
        });
        f.add_field_method_get("debug_view", |lua, _| with(lua, |w| Ok(w.render.debug_view.name())));
        f.add_field_method_set("debug_view", |lua, _, v: String| {
            let Some(view) = DebugView::parse(&v) else {
                let names: Vec<&str> = DebugView::ALL.iter().map(|(_, n)| *n).collect();
                return Err(rt(format!("graphics.debug_view: unknown '{v}' (use {})", names.join(", "))));
            };
            with(lua, |w| {
                w.render.debug_view = view;
                Ok(())
            })
        });
        f.add_field_method_get("taa", |lua, _| with(lua, |w| Ok(w.render.postfx.taa)));
        f.add_field_method_set("taa", |lua, _, v: Value| {
            let on = to_bool(&v, "graphics.taa")?;
            with(lua, |w| {
                w.render.postfx.taa = on;
                Ok(())
            })
        });
        f.add_field_method_get("dither", |lua, _| with(lua, |w| Ok(w.render.postfx.dither)));
        f.add_field_method_set("dither", |lua, _, v: Value| {
            let on = to_bool(&v, "graphics.dither")?;
            with(lua, |w| {
                w.render.postfx.dither = on;
                Ok(())
            })
        });
        f.add_field_method_get("fxaa", |lua, _| with(lua, |w| Ok(w.render.postfx.fxaa)));
        f.add_field_method_set("fxaa", |lua, _, v: Value| {
            let on = to_bool(&v, "graphics.fxaa")?;
            with(lua, |w| {
                w.render.postfx.fxaa = on;
                Ok(())
            })
        });

        macro_rules! fx_field {
            ($name:literal, $field:ident) => {
                f.add_field_method_get($name, |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.postfx.$field)));
                f.add_field_method_set($name, |lua, _, v: Value| {
                    let settings = fx_from_lua(&v)?;
                    with(lua, |w| Ok(w.render.postfx.$field = settings))
                });
            };
        }
        fx_field!("bloom", bloom);
        fx_field!("auto_exposure", auto_exposure);
        fx_field!("ssao", ssao);
        fx_field!("motion_blur", motion_blur);
        fx_field!("dof", dof);
        fx_field!("color_grading", color_grading);
        fx_field!("vignette", vignette);
        fx_field!("film_grain", film_grain);
        fx_field!("chromatic_aberration", chromatic_aberration);
        fx_field!("lens_flare", lens_flare);
        f.add_field_method_get("lut", |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.postfx.lut)));
        f.add_field_method_set("lut", |lua, _, v: Value| {
            let lut = lut_from_lua(lua, &v, "graphics.lut")?;
            with(lua, |w| {
                w.render.postfx.lut = lut;
                Ok(())
            })
        });
        f.add_field_method_get("dynamic_resolution", |lua, _| with(lua, |w| fx_to_lua(lua, &w.render.dynamic_resolution)));
        f.add_field_method_set("dynamic_resolution", |lua, _, v: Value| {
            let settings = fx_from_lua(&v)?;
            with(lua, |w| {
                w.render.dynamic_resolution = settings;
                Ok(())
            })
        });
    }
}

/// Settings struct of one built-in effect, readable from / writable to a Luau table.
trait FxSettings: Default {
    const NAME: &'static str;
    const KEYS: &'static [&'static str];
    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()>;
    fn write(&self, lua: &Lua, t: &Table) -> LuaResult<()>;
}

/// Value kinds of effect settings: `read` converts with a clear error, `write` back to Luau.
mod fx_kind {
    use super::*;
    pub mod num {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<f32> {
            to_num(v, what)
        }
        pub fn write(_: &Lua, x: &f32) -> LuaResult<Value> {
            Ok(Value::Number(f64::from(*x)))
        }
    }
    /// Sample counts: rounded and clamped to 1..=64.
    pub mod count {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<u32> {
            Ok(to_num(v, what)?.round().clamp(1.0, 64.0) as u32)
        }
        pub fn write(_: &Lua, x: &u32) -> LuaResult<Value> {
            Ok(Value::Integer(*x as mlua::Integer))
        }
    }
    pub mod flag {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<bool> {
            to_bool(v, what)
        }
        pub fn write(_: &Lua, x: &bool) -> LuaResult<Value> {
            Ok(Value::Boolean(*x))
        }
    }
    /// Per-channel numbers: `vec3(r, g, b)` or `{r, g, b}`.
    pub mod vec3 {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<[f32; 3]> {
            Ok(to_vec3(v, what)?.to_array())
        }
        pub fn write(_: &Lua, x: &[f32; 3]) -> LuaResult<Value> {
            Ok(Value::Vector(Vector::new(x[0], x[1], x[2])))
        }
    }
    /// A world position: `vec3(...)` or `{x, y, z}`.
    pub mod point {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<spark_core::Vec3> {
            to_vec3(v, what)
        }
        pub fn write(_: &Lua, x: &spark_core::Vec3) -> LuaResult<Value> {
            Ok(Value::Vector(Vector::new(x.x, x.y, x.z)))
        }
    }
    pub mod color {
        use super::*;
        pub fn read(v: &Value, what: &str) -> LuaResult<spark_core::Color> {
            to_color(v, what)
        }
        pub fn write(lua: &Lua, x: &spark_core::Color) -> LuaResult<Value> {
            lua.create_userdata(LuaColor(*x)).map(Value::UserData)
        }
    }
}

macro_rules! fx_settings {
    ($ty:ty, $name:literal, { $($field:ident : $kind:ident),* $(,)? }) => {
        impl FxSettings for $ty {
            const NAME: &'static str = $name;
            const KEYS: &'static [&'static str] = &[$(stringify!($field)),*];
            fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()> {
                match key {
                    $(stringify!($field) => self.$field = fx_kind::$kind::read(v, what)?,)*
                    _ => unreachable!("key checked against KEYS"),
                }
                Ok(())
            }
            fn write(&self, lua: &Lua, t: &Table) -> LuaResult<()> {
                $(t.set(stringify!($field), fx_kind::$kind::write(lua, &self.$field)?)?;)*
                Ok(())
            }
        }
    };
}

use spark_core::render::{
    AutoExposure, Bloom, ChromaticAberration, Clouds, ColorGrading, DepthOfField, DynamicResolution, FilmGrain, GiProbes, GiVolumes, Hdr,
    LensFlare, Lut, MotionBlur, PostProcessing, Ssao, Vignette,
};
fx_settings!(Bloom, "bloom", { threshold: num, knee: num, strength: num, radius: num });
fx_settings!(AutoExposure, "auto_exposure", {
    min_ev: num, max_ev: num, speed_up: num, speed_down: num, compensation: num,
});
fx_settings!(Ssao, "ssao", { radius: num, samples: count, strength: num, bias: num });
fx_settings!(MotionBlur, "motion_blur", { strength: num, samples: count });
fx_settings!(DepthOfField, "dof", { focus: num, aperture: num, focal_range: num, samples: count });
fx_settings!(ColorGrading, "color_grading", {
    exposure: num, contrast: num, saturation: num, temperature: num, tint: num, lift: vec3, gamma: vec3, gain: vec3,
});
fx_settings!(Vignette, "vignette", { strength: num, inner: num, outer: num, color: color });
fx_settings!(FilmGrain, "film_grain", { strength: num, size: num });
fx_settings!(ChromaticAberration, "chromatic_aberration", { amount: num, radial: flag });

fx_settings!(DynamicResolution, "dynamic_resolution", { fps: num, min: num, max: num });
fx_settings!(LensFlare, "lens_flare", {
    strength: num, threshold: num, ghosts: count, spacing: num, halo: num, dispersion: num, tint: color,
});

impl FxSettings for Lut {
    const NAME: &'static str = "lut";
    const KEYS: &'static [&'static str] = &["texture", "strength"];

    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()> {
        match key {
            // `lut_from_lua` reads it: a path needs the world.
            "texture" => {}
            _ => self.strength = to_num(v, what)?.clamp(0.0, 1.0),
        }
        Ok(())
    }

    fn write(&self, lua: &Lua, t: &Table) -> LuaResult<()> {
        t.set("texture", self.texture.map(|id| lua.create_userdata(LuaTexture(id))).transpose()?)?;
        t.set("strength", self.strength)
    }
}

/// A color table: an image or its path, or `{ texture, strength }`.
fn lut_from_lua(lua: &Lua, v: &Value, what: &str) -> LuaResult<Option<Lut>> {
    let (mut lut, texture) = match v {
        Value::Nil | Value::Boolean(false) => return Ok(None),
        Value::Table(t) => (fx_from_lua::<Lut>(v)?.unwrap_or_default(), t.get::<Value>("texture")?),
        other => (Lut::default(), other.clone()),
    };
    let texture = texture_arg(lua, &texture, what)?
        .ok_or_else(|| rt(format!("{what}: expected a color table (a .cube file or a strip of N slices of N x N pixels)")))?;
    with(lua, |w| {
        let Some(image) = w.assets.texture(texture) else { return Err(rt(format!("{what}: the texture was unloaded"))) };
        let n = image.height;
        if n < 2 || image.width != n * n {
            return Err(rt(format!(
                "{what}: a color table is a strip of N slices of N x N pixels (such as 1024x32), got {}x{}",
                image.width, image.height
            )));
        }
        Ok(())
    })?;
    lut.texture = Some(texture);
    Ok(Some(lut))
}

/// The effects of a post zone: the same tables `graphics` takes. `false` when `key` is not one of them.
pub(crate) fn zone_effect(lua: &Lua, fx: &mut PostProcessing, key: &str, v: &Value) -> LuaResult<bool> {
    match key {
        "bloom" => fx.bloom = fx_from_lua(v)?,
        "auto_exposure" => fx.auto_exposure = fx_from_lua(v)?,
        "ssao" => fx.ssao = fx_from_lua(v)?,
        "motion_blur" => fx.motion_blur = fx_from_lua(v)?,
        "dof" => fx.dof = fx_from_lua(v)?,
        "color_grading" => fx.color_grading = fx_from_lua(v)?,
        "vignette" => fx.vignette = fx_from_lua(v)?,
        "film_grain" => fx.film_grain = fx_from_lua(v)?,
        "chromatic_aberration" => fx.chromatic_aberration = fx_from_lua(v)?,
        "lens_flare" => fx.lens_flare = fx_from_lua(v)?,
        "lut" => fx.lut = lut_from_lua(lua, v, "post_zones: lut")?,
        _ => return Ok(false),
    }
    Ok(true)
}

/// Names [`zone_effect`] knows.
pub(crate) const ZONE_EFFECTS: &str =
    "bloom, auto_exposure, ssao, motion_blur, dof, color_grading, vignette, film_grain, chromatic_aberration, lens_flare, lut";

impl FxSettings for GiProbes {
    const NAME: &'static str = "gi_probes";
    const KEYS: &'static [&'static str] = &["min", "max", "spacing", "strength", "auto"];

    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()> {
        match key {
            "min" => self.min = fx_kind::point::read(v, what)?,
            "max" => self.max = fx_kind::point::read(v, what)?,
            "spacing" => {
                let spacing = fx_kind::num::read(v, what)?;
                if !(0.25..=16.0).contains(&spacing) {
                    return Err(rt(format!("{what}: must be 0.25 .. 16 meters, got {spacing}")));
                }
                self.spacing = spacing;
            }
            "strength" => {
                let strength = fx_kind::num::read(v, what)?;
                if !(0.0..=1.0).contains(&strength) {
                    return Err(rt(format!("{what}: must be 0 .. 1, got {strength}")));
                }
                self.strength = strength;
            }
            "auto" => self.auto = fx_kind::flag::read(v, what)?,
            _ => unreachable!("key checked against KEYS"),
        }
        Ok(())
    }

    fn write(&self, lua: &Lua, t: &Table) -> LuaResult<()> {
        t.set("min", fx_kind::point::write(lua, &self.min)?)?;
        t.set("max", fx_kind::point::write(lua, &self.max)?)?;
        t.set("spacing", fx_kind::num::write(lua, &self.spacing)?)?;
        t.set("strength", fx_kind::num::write(lua, &self.strength)?)?;
        t.set("auto", fx_kind::flag::write(lua, &self.auto)?)?;
        Ok(())
    }
}

impl FxSettings for Hdr {
    const NAME: &'static str = "hdr";
    const KEYS: &'static [&'static str] = &["white", "peak"];

    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()> {
        let n = fx_kind::num::read(v, what)?;
        if !n.is_finite() {
            return Err(rt(format!("{what}: expected a finite number")));
        }
        match key {
            "white" => self.white = Some(n.clamp(40.0, 1000.0)),
            "peak" => self.peak = Some(n.clamp(80.0, 10_000.0)),
            _ => unreachable!("key checked against KEYS"),
        }
        Ok(())
    }

    fn write(&self, _: &Lua, t: &Table) -> LuaResult<()> {
        t.set("white", self.white)?;
        t.set("peak", self.peak)
    }
}

impl FxSettings for Clouds {
    const NAME: &'static str = "clouds";
    const KEYS: &'static [&'static str] =
        &["coverage", "density", "bottom", "top", "scale", "detail", "wind", "distance", "shadows", "brightness", "steps"];

    fn read(&mut self, key: &str, v: &Value, what: &str) -> LuaResult<()> {
        if key == "wind" {
            let wind = fx_kind::point::read(v, what)?;
            self.wind = spark_core::Vec2::new(wind.x, wind.z);
            return Ok(());
        }
        let n = fx_kind::num::read(v, what)?;
        if !n.is_finite() {
            return Err(rt(format!("{what}: expected a finite number")));
        }
        match key {
            "coverage" => self.coverage = n.clamp(0.0, 1.0),
            "density" => self.density = n.clamp(0.0, 20.0),
            "bottom" => self.bottom = n,
            "top" => self.top = n,
            "scale" => self.scale = n.clamp(100.0, 100_000.0),
            "detail" => self.detail = n.clamp(0.0, 1.0),
            "distance" => self.distance = n.clamp(1000.0, 200_000.0),
            "shadows" => self.shadows = n.clamp(0.0, 1.0),
            "brightness" => self.brightness = n.clamp(0.0, 100.0),
            "steps" => self.steps = n.clamp(8.0, 256.0) as u32,
            _ => unreachable!("key checked against KEYS"),
        }
        Ok(())
    }

    fn write(&self, lua: &Lua, t: &Table) -> LuaResult<()> {
        t.set("coverage", self.coverage)?;
        t.set("density", self.density)?;
        t.set("bottom", self.bottom)?;
        t.set("top", self.top)?;
        t.set("scale", self.scale)?;
        t.set("detail", self.detail)?;
        t.set("wind", fx_kind::point::write(lua, &spark_core::Vec3::new(self.wind.x, 0.0, self.wind.y))?)?;
        t.set("distance", self.distance)?;
        t.set("shadows", self.shadows)?;
        t.set("brightness", self.brightness)?;
        t.set("steps", self.steps)
    }
}

/// A hole, nonnumeric key or oversized layout must not quietly discard later rooms.
fn gi_list(value: Value, field: &str, kind: &str) -> LuaResult<Option<Table>> {
    let list = match value {
        Value::Nil => return Ok(None),
        Value::Table(t) => t,
        _ => return Err(rt(format!("graphics.{field}: expected an array of {kind} or nil"))),
    };
    let len = list.raw_len();
    if len > GiVolumes::MAX_VOLUMES {
        return Err(rt(format!("graphics.{field}: expected at most {} {kind}", GiVolumes::MAX_VOLUMES)));
    }
    for pair in list.pairs::<Value, Value>() {
        if !matches!(pair?.0, Value::Integer(k) if k >= 1 && k as usize <= len) {
            return Err(rt(format!("graphics.{field}: expected a dense array starting at 1")));
        }
    }
    Ok(Some(list))
}

fn gi_volumes(value: Value) -> LuaResult<GiVolumes> {
    let Some(list) = gi_list(value, "gi_volumes", "volume tables")? else { return Ok(GiVolumes::default()) };
    let len = list.raw_len();
    let mut boxes = Vec::with_capacity(len);
    for i in 1..=len {
        let what = format!("graphics.gi_volumes[{i}]");
        let Value::Table(t) = list.raw_get::<Value>(i)? else {
            return Err(rt(format!("{what}: expected a volume table")));
        };
        check_table_keys(&t, &what, &["min", "max", "spacing", "strength"])?;
        let mut settings = GiProbes::default();
        for key in ["min", "max", "spacing", "strength"] {
            let field = t.raw_get::<Value>(key)?;
            if !field.is_nil() || matches!(key, "min" | "max") {
                settings.read(key, &field, &format!("{what}.{key}"))?;
            }
        }
        boxes.push(settings);
    }
    GiVolumes::new(boxes).map_err(|e| rt(format!("graphics.gi_volumes: {e}")))
}

/// `nil` / `false` -> off, `true` -> defaults, table -> defaults overridden by its keys.
fn fx_from_lua<T: FxSettings>(v: &Value) -> LuaResult<Option<T>> {
    let t = match v {
        Value::Nil | Value::Boolean(false) => return Ok(None),
        Value::Boolean(true) => return Ok(Some(T::default())),
        Value::Table(t) => t,
        _ => return Err(rt(format!("graphics.{}: expected a table, true or nil, got {}", T::NAME, v.type_name()))),
    };
    let mut settings = T::default();
    for pair in t.pairs::<Value, Value>() {
        let (k, val) = pair?;
        let key = match &k {
            Value::String(s) => s.to_string_lossy(),
            _ => return Err(rt(format!("graphics.{}: keys must be names, got {}", T::NAME, k.type_name()))),
        };
        if !T::KEYS.contains(&key.as_str()) {
            return Err(rt(format!("graphics.{}: unknown setting '{key}' (allowed: {})", T::NAME, T::KEYS.join(", "))));
        }
        settings.read(&key, &val, &format!("graphics.{}.{key}", T::NAME))?;
    }
    Ok(Some(settings))
}

fn fx_to_lua<T: FxSettings>(lua: &Lua, v: &Option<T>) -> LuaResult<Value> {
    let Some(s) = v else { return Ok(Value::Nil) };
    let t = lua.create_table()?;
    s.write(lua, &t)?;
    Ok(Value::Table(t))
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let shader = lua.create_table()?;
    // Reading and compiling a shader is engine work, not script time (the watchdog).
    shader.set(
        "load",
        lua.create_function(|lua, path: String| with(lua, |w| crate::untimed(|| w.assets.load_shader(&path)).map(LuaShader).map_err(rt)))?,
    )?;
    shader.set(
        "new",
        lua.create_function(|lua, (code, name): (String, Option<String>)| {
            let name = name.unwrap_or_else(|| "shader".into());
            with(lua, |w| crate::untimed(|| w.assets.add_shader(&name, &code)).map(LuaShader).map_err(rt))
        })?,
    )?;
    g.set("Shader", shader)?;
    g.set("graphics", lua.create_userdata(LuaRender)?)?;
    Ok(())
}
