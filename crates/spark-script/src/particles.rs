//! `obj:particles({ ... })`: emitters (see `spark_core::particles`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::material::BlendMode;
use spark_core::particles::{self, EmitShape, MAX_PARTICLES, ParticleSpec};
use spark_core::{ObjectId, World};

use crate::convert::*;
use crate::types::Obj;

const KEYS: &str =
    "rate, life, speed, direction, spread, shape, gravity, drag, size, color, spin, blend, texture, grid, local, max, duration, seed";

/// A number, or `{ a, b }` (exactly two).
fn pair(v: &Value, what: &str) -> LuaResult<[f32; 2]> {
    match v {
        Value::Table(t) if t.raw_len() == 2 && t.pairs::<Value, Value>().count() == 2 => {
            Ok([to_num(&t.get::<Value>(1)?, what)?, to_num(&t.get::<Value>(2)?, what)?])
        }
        Value::Table(_) => Err(rt(format!("{what}: expected a number or {{ from, to }} (two numbers)"))),
        v => to_num(v, what).map(|n| [n, n]),
    }
}

fn spec(w: &mut World, t: &Table) -> LuaResult<ParticleSpec> {
    let mut s = ParticleSpec::default();
    for p in t.pairs::<String, Value>() {
        let (k, v) = p?;
        let at = format!("particles: {k}");
        match k.as_str() {
            "rate" => s.rate = non_negative(to_num(&v, &at)?, &at)?,
            "life" => {
                s.life = pair(&v, &at)?;
                positive(s.life[0].min(s.life[1]), &at)?;
            }
            "speed" => s.speed = pair(&v, &at)?,
            "direction" => s.direction = to_vec3(&v, &at)?,
            "spread" => s.spread = radians(to_num(&v, &at)?, std::f32::consts::PI, &at)?,
            // A radius (ball) or a size (box).
            "shape" => {
                s.shape = match &v {
                    Value::Vector(_) => EmitShape::Box { size: to_vec3(&v, &at)? },
                    v => EmitShape::Sphere { radius: non_negative(to_num(v, &at)?, &at)? },
                }
            }
            "gravity" => s.gravity = to_vec3(&v, &at)?,
            "drag" => s.drag = non_negative(to_num(&v, &at)?, &at)?,
            "size" => s.size = pair(&v, &at)?,
            "color" => {
                // `{ from, to }` is a list of exactly two colors; any other table must be one color (or it is an error).
                s.color = match &v {
                    Value::Table(t) if t.raw_len() == 2 && t.pairs::<Value, Value>().count() == 2 => {
                        [to_color(&t.get::<Value>(1)?, &at)?, to_color(&t.get::<Value>(2)?, &at)?]
                    }
                    v => [to_color(v, &at).map_err(|e| rt(format!("{e} (a fade is {{ from, to }}: two colors)")))?; 2],
                }
            }
            "spin" => s.spin = pair(&v, &at)?,
            "blend" => {
                s.blend = match to_str(&v, &at)?.as_str() {
                    "alpha" => BlendMode::Alpha,
                    "additive" => BlendMode::Additive,
                    other => return Err(rt(format!("{at}: unknown blend '{other}' (use alpha or additive)"))),
                }
            }
            "texture" => s.texture = Some(crate::draw::texture_of(w, &v, &at)?),
            "grid" => {
                let g = pair(&v, &at)?;
                if !g.iter().all(|n| (1.0..=64.0).contains(n)) {
                    return Err(rt(format!("{at}: expected {{ columns, rows }} (1 to 64)")));
                }
                s.grid = g.map(|n| n as u32);
            }
            "local" => s.local = to_bool(&v, &at)?,
            "max" => s.max = in_range(to_num(&v, &at)?, 1.0, MAX_PARTICLES as f32, &at, "")? as u32,
            "seed" => s.seed = in_range(to_num(&v, &at)?, 0.0, u32::MAX as f32, &at, "")? as u32,
            "duration" => s.duration = Some(positive(to_num(&v, &at)?, &at)?),
            _ => return Err(rt(format!("particles: unknown key '{k}' (allowed: {KEYS})"))),
        }
    }
    Ok(s)
}

/// Handle of an emitter: the object it belongs to.
#[derive(Clone, Copy)]
struct LuaParticles(ObjectId);

impl UserData for LuaParticles {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(w.particles().get(this.0).map_or(0, |e| e.count()))));
        f.add_field_method_get("compute", |lua, this| with(lua, |w| Ok(w.particles().get(this.0).is_some_and(|e| e.compute()))));
        f.add_field_method_get("emitting", |lua, this| with(lua, |w| Ok(w.particles().get(this.0).is_some_and(|e| e.emitting))));
        f.add_field_method_set("emitting", |lua, this, on: bool| {
            with(lua, |w| if w.set_particle_emitting(this.0, on) { Ok(()) } else { Err(rt("particles: the emitter is gone")) })
        });
        // The rate is a field of the `particles` component (what the scene file and the inspector edit); the
        // running emitter picks it up on the next frame.
        f.add_field_method_set("rate", |lua, this, Num(v): Num| {
            let v = non_negative(v, "particles: rate")?;
            with(lua, |w| {
                let spec = w.scene.get_mut(this.0).and_then(|o| o.emitter.as_mut());
                spec.ok_or_else(|| rt("particles: the emitter is gone"))?.rate = v;
                Ok(())
            })
        });
        f.add_field_method_get("rate", |lua, this| with(lua, |w| Ok(w.scene.get(this.0).and_then(|o| o.emitter).map_or(0.0, |s| s.rate))));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_compute", |lua, this, enabled: bool| {
            with(lua, |w| if particles::set_compute(w, this.0, enabled) { Ok(()) } else { Err(rt("particles: the emitter is gone")) })
        });
        m.add_method("burst", |lua, this, n: usize| {
            with(lua, |w| if particles::burst(w, this.0, n) { Ok(()) } else { Err(rt("particles: the emitter is gone")) })
        });
        m.add_method("burst_gpu", |lua, this, n: usize| {
            with(lua, |w| particles::burst_gpu(w, this.0, n).ok_or_else(|| rt("particles: the emitter is gone")))
        });
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(particles::remove(w, this.0))));
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Particles"));
    }
}

pub(crate) fn add_object_methods<M: UserDataMethods<Obj>>(m: &mut M) {
    // `obj:particles({ ... })` gives the object an emitter (one per object; the old one is replaced).
    // `obj:particles()` (no spec) returns the emitter the object already has, which is what a saved one is.
    m.add_method("particles", |lua: &Lua, this, t: Option<Table>| {
        with(lua, |w| {
            if !w.scene.contains(this.0) {
                return Err(dead());
            }
            match t {
                Some(t) => {
                    let s = spec(w, &t)?;
                    particles::attach(w, this.0, s);
                    Ok(LuaParticles(this.0))
                }
                None if w.scene[this.0].emitter.is_some() => Ok(LuaParticles(this.0)),
                None => Err(rt("particles: the object has no emitter (obj:particles({ ... }) adds one)")),
            }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use spark_core::Color;

    fn read(src: &str) -> LuaResult<ParticleSpec> {
        let lua = Lua::new();
        let t: Table = lua.load(src).eval()?;
        spec(&mut World::new(), &t)
    }

    #[test]
    fn lists_are_read_whole() {
        // Three numbers are one color, not two hex numbers and a lost third.
        let s = read("{ color = { 1, 0.5, 0 } }").unwrap();
        assert_eq!(s.color, [Color::rgb(1.0, 0.5, 0.0); 2]);
        let s = read("{ color = { 'red', 'blue' } }").unwrap();
        assert_ne!(s.color[0], s.color[1]);
        assert!(read("{ size = { 1, 2, 3 } }").is_err(), "a third number is not ignored");
        assert!(read("{ life = { 1 } }").is_err());
        assert_eq!(read("{ size = { 1, 2 } }").unwrap().size, [1.0, 2.0]);
    }
}
