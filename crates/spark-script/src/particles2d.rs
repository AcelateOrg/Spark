//! `particles2d.emit({ ... })`: 2D emitters in canvas coordinates (see `spark_core::particles2d`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::particles2d::ParticleSpec2d;
use spark_core::{Layer, Vec2, World};

use crate::convert::*;

const KEYS: &str = "x, y, rate, life, speed, direction, spread, radius, gravity, drag, size, color, max, duration, seed, layer, gpu, texture, blend, angle, spin";

fn pair(v: &Value, what: &str) -> LuaResult<[f32; 2]> {
    match v {
        Value::Table(t) if t.raw_len() == 2 && t.pairs::<Value, Value>().count() == 2 => {
            Ok([to_num(&t.get::<Value>(1)?, what)?, to_num(&t.get::<Value>(2)?, what)?])
        }
        Value::Table(_) => Err(rt(format!("{what}: expected a number or {{ from, to }} (two numbers)"))),
        v => to_num(v, what).map(|n| [n, n]),
    }
}

fn vec2(v: &Value, what: &str) -> LuaResult<Vec2> {
    match v {
        Value::Number(_) | Value::Integer(_) => Ok(Vec2::splat(to_num(v, what)?)),
        _ => Ok(to_vec3(v, what)?.truncate()),
    }
}

fn spec(w: &mut World, t: &Table) -> LuaResult<ParticleSpec2d> {
    let mut s = ParticleSpec2d { gpu: t.get::<Option<bool>>("gpu")?.unwrap_or(false), ..Default::default() };
    let most = if s.gpu { spark_core::particles2d::MAX_GPU_PARTICLES_2D } else { spark_core::MAX_PARTICLES_2D };
    let (mut x, mut y) = (0.0, 0.0);
    for p in t.pairs::<String, Value>() {
        let (k, v) = p?;
        let at = format!("particles2d: {k}");
        if !s.gpu && matches!(k.as_str(), "texture" | "blend" | "angle" | "spin") {
            return Err(rt(format!("{at} needs gpu = true")));
        }
        match k.as_str() {
            "gpu" => {}
            "texture" => s.texture = Some(crate::draw::texture_of(w, &v, &at)?),
            "blend" => {
                s.additive = match to_str(&v, &at)?.as_str() {
                    "alpha" => false,
                    "additive" => true,
                    other => return Err(rt(format!("{at}: unknown blend '{other}' (use \"alpha\" or \"additive\")"))),
                };
            }
            "angle" => s.angle = pair(&v, &at)?,
            "spin" => s.spin = pair(&v, &at)?,
            "x" => x = to_num(&v, &at)?,
            "y" => y = to_num(&v, &at)?,
            "rate" => s.rate = non_negative(to_num(&v, &at)?, &at)?,
            "life" => {
                s.life = pair(&v, &at)?;
                positive(s.life[0].min(s.life[1]), &at)?;
            }
            "speed" => s.speed = pair(&v, &at)?,
            "direction" => {
                s.direction = match &v {
                    // An angle in radians (0 = right, pi/2 = down) or a vector.
                    Value::Number(n) => Vec2::from_angle(to_num(&Value::Number(*n), &at)?),
                    Value::Integer(n) => Vec2::from_angle(to_num(&Value::Integer(*n), &at)?),
                    _ => vec2(&v, &at)?,
                };
            }
            "spread" => s.spread = radians(to_num(&v, &at)?, std::f32::consts::PI, &at)?,
            "radius" => s.radius = non_negative(to_num(&v, &at)?, &at)?,
            "gravity" => s.gravity = vec2(&v, &at)?,
            "drag" => s.drag = non_negative(to_num(&v, &at)?, &at)?,
            "size" => s.size = pair(&v, &at)?,
            "color" => {
                s.color = match &v {
                    Value::Table(t) if t.raw_len() == 2 && t.pairs::<Value, Value>().count() == 2 => {
                        [to_color(&t.get::<Value>(1)?, &at)?, to_color(&t.get::<Value>(2)?, &at)?]
                    }
                    v => [to_color(v, &at).map_err(|e| rt(format!("{e} (a fade is {{ from, to }}: two colors)")))?; 2],
                };
            }
            "max" => s.max = in_range(to_num(&v, &at)?, 1.0, most as f32, &at, "")? as u32,
            "duration" => s.duration = Some(positive(to_num(&v, &at)?, &at)?),
            "seed" => s.seed = in_range(to_num(&v, &at)?, 0.0, u32::MAX as f32, &at, "")? as u32,
            "layer" => {
                let name = to_str(&v, &at)?;
                s.layer = Some(Layer::parse(&name).ok_or_else(|| rt(format!("{at}: unknown layer '{name}' (use \"ui\" or \"scene\")")))?);
            }
            _ => return Err(rt(format!("particles2d: unknown key '{k}' (allowed: {KEYS})"))),
        }
    }
    s.position = Vec2::new(x, y);
    Ok(s)
}

/// Handle of one emitter.
#[derive(Clone, Copy)]
struct LuaEmitter2d(u64);

impl UserData for LuaEmitter2d {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(w.particles2d.get(this.0).map_or(0, |e| e.count()))));
        f.add_field_method_get("emitting", |lua, this| with(lua, |w| Ok(w.particles2d.get(this.0).is_some_and(|e| e.emitting))));
        f.add_field_method_set("emitting", |lua, this, on: bool| {
            with(lua, |w| {
                let e = w.particles2d.get_mut(this.0).ok_or_else(|| rt("particles2d: the emitter is gone"))?;
                e.emitting = on;
                Ok(())
            })
        });
        f.add_field_method_get("x", |lua, this| with(lua, |w| Ok(w.particles2d.get(this.0).map_or(0.0, |e| e.spec.position.x))));
        f.add_field_method_get("y", |lua, this| with(lua, |w| Ok(w.particles2d.get(this.0).map_or(0.0, |e| e.spec.position.y))));
        f.add_field_method_set("x", |lua, this, Num(v): Num| {
            with(lua, |w| {
                w.particles2d.get_mut(this.0).ok_or_else(|| rt("particles2d: the emitter is gone"))?.spec.position.x = v;
                Ok(())
            })
        });
        f.add_field_method_set("y", |lua, this, Num(v): Num| {
            with(lua, |w| {
                w.particles2d.get_mut(this.0).ok_or_else(|| rt("particles2d: the emitter is gone"))?.spec.position.y = v;
                Ok(())
            })
        });
        f.add_field_method_get("rate", |lua, this| with(lua, |w| Ok(w.particles2d.get(this.0).map_or(0.0, |e| e.spec.rate))));
        f.add_field_method_set("rate", |lua, this, Num(v): Num| {
            let v = non_negative(v, "particles2d: rate")?;
            with(lua, |w| {
                w.particles2d.get_mut(this.0).ok_or_else(|| rt("particles2d: the emitter is gone"))?.spec.rate = v;
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("burst", |lua, this, n: usize| {
            with(lua, |w| if w.particles2d.burst(this.0, n) { Ok(()) } else { Err(rt("particles2d: the emitter is gone")) })
        });
        m.add_method("stop", |lua, this, ()| {
            with(lua, |w| {
                w.particles2d.get_mut(this.0).ok_or_else(|| rt("particles2d: the emitter is gone"))?.emitting = false;
                Ok(())
            })
        });
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.particles2d.remove(this.0))));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Emitter2d"));
    }
}

/// `particles2d.emit({ x, y, rate, ... })`: creates an emitter in canvas coordinates.
fn emit(lua: &Lua, opts: Table) -> LuaResult<LuaEmitter2d> {
    with(lua, |w| {
        let s = spec(w, &opts)?;
        Ok(LuaEmitter2d(w.particles2d.emit(s)))
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let p = lua.create_table()?;
    p.set("emit", lua.create_function(emit)?)?;
    p.set(
        "clear",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.particles2d.clear();
                Ok(())
            })
        })?,
    )?;
    g.set("particles2d", p)?;
    Ok(())
}
