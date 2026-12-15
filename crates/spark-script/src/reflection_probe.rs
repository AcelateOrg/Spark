//! `reflection_probe({...})`: a box-shaped scene capture reflected by the surfaces inside it (see
//! `spark_core::reflection_probe`).

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::Vec3;
use spark_core::reflection_probe::{
    DEFAULT_PROBE_RESOLUTION, DEFAULT_PROBE_SIZE, MAX_PROBE_RESOLUTION, MIN_PROBE_RESOLUTION, MIN_PROBE_SIZE, ProbeUpdate, ReflectionProbe,
};

use crate::convert::*;

/// Every key `reflection_probe` accepts.
const KEYS: &str = "position, size, blend, update, resolution";

/// A probe in the world. Fields read the current values; a removed (or pushed out) probe reads `alive = false`.
pub(crate) struct LuaReflectionProbe(u64);

fn vec_or_number(v: &Value, what: &str, default_depth: f32) -> LuaResult<Vec3> {
    match v {
        Value::Number(_) | Value::Integer(_) => {
            let s = to_num(v, what)?.abs().max(MIN_PROBE_SIZE);
            Ok(Vec3::new(s, s, s * default_depth))
        }
        _ => Ok(to_vec3(v, what)?.abs()),
    }
}

fn update_mode(v: &Value, what: &str) -> LuaResult<ProbeUpdate> {
    let word = to_str(v, what)?;
    ProbeUpdate::parse(&word).ok_or_else(|| rt(format!("{what}: unknown mode '{word}' (use \"once\", \"always\" or \"manual\")")))
}

fn spec(opts: &Table) -> LuaResult<ReflectionProbe> {
    for pair in opts.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let ok = matches!(&k, Value::String(s) if KEYS.split(", ").any(|key| s.to_string_lossy() == key));
        if !ok {
            return Err(rt(format!("reflection_probe: unknown option {} (valid: {KEYS})", show(&k))));
        }
    }
    let position: Value = opts.get("position")?;
    if position.is_nil() {
        return Err(rt("reflection_probe: `position` is required (the centre of the captured box)"));
    }
    let position = to_vec3(&position, "reflection_probe position")?;
    let size = match opts.get::<Value>("size")? {
        Value::Nil => Vec3::splat(DEFAULT_PROBE_SIZE),
        v => vec_or_number(&v, "reflection_probe size", 1.0)?,
    };
    let blend = match opts.get::<Value>("blend")? {
        Value::Nil => 1.0,
        v => in_range(to_num(&v, "reflection_probe blend")?, 0.0, 1.0, "reflection_probe blend", "")?,
    };
    let update = match opts.get::<Value>("update")? {
        Value::Nil => ProbeUpdate::Once,
        v => update_mode(&v, "reflection_probe update")?,
    };
    let resolution = match opts.get::<Value>("resolution")? {
        Value::Nil => DEFAULT_PROBE_RESOLUTION,
        v => {
            let n = to_num(&v, "reflection_probe resolution")?;
            in_range(n, MIN_PROBE_RESOLUTION as f32, MAX_PROBE_RESOLUTION as f32, "reflection_probe resolution", " pixels")?.round() as u32
        }
    };
    Ok(ReflectionProbe { position, size, blend, update, resolution })
}

fn show(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s.to_string_lossy()),
        other => other.type_name().to_string(),
    }
}

/// Sets one live field; the collection's revision bump is what makes a `Manual` probe capture again.
fn set_field(lua: &Lua, id: u64, key: &str, v: Value) -> LuaResult<()> {
    let what = format!("reflection_probe.{key}");
    with(lua, |w| {
        // Validate on a copy: even borrowing the live probe mutably invalidates an in-flight capture.
        let current = w.reflection_probes.get(id).ok_or_else(|| rt("reflection probe was removed"))?;
        let mut probe = *current;
        match key {
            "position" => probe.position = to_vec3(&v, &what)?,
            "size" => probe.size = vec_or_number(&v, &what, 1.0)?,
            "blend" => probe.blend = in_range(to_num(&v, &what)?, 0.0, 1.0, &what, "")?,
            "mode" => probe.update = update_mode(&v, &what)?,
            "resolution" => {
                let n = to_num(&v, &what)?;
                probe.resolution = in_range(n, MIN_PROBE_RESOLUTION as f32, MAX_PROBE_RESOLUTION as f32, &what, " pixels")?.round() as u32;
            }
            _ => return Err(rt(format!("{what}: unknown field"))),
        }
        if probe != *current {
            *w.reflection_probes.get_mut(id).ok_or_else(|| rt("reflection probe was removed"))? = probe;
        }
        Ok(())
    })
}

impl UserData for LuaReflectionProbe {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("alive", |lua, this| with(lua, |w| Ok(w.reflection_probes.get(this.0).is_some())));
        f.add_field_method_get("position", |lua, this| with(lua, |w| Ok(w.reflection_probes.get(this.0).map(|p| vv(p.position)))));
        f.add_field_method_get("size", |lua, this| with(lua, |w| Ok(w.reflection_probes.get(this.0).map(|p| vv(p.size)))));
        f.add_field_method_get("blend", |lua, this| with(lua, |w| Ok(w.reflection_probes.get(this.0).map(|p| f64::from(p.blend)))));
        f.add_field_method_get("mode", |lua, this| {
            with(lua, |w| Ok(w.reflection_probes.get(this.0).map(|p| p.update.as_str().to_string())))
        });
        f.add_field_method_get("resolution", |lua, this| {
            with(lua, |w| Ok(w.reflection_probes.get(this.0).map(|p| i64::from(p.resolution))))
        });
        for key in ["position", "size", "blend", "mode", "resolution"] {
            f.add_field_method_set(key, move |lua, this, v: Value| set_field(lua, this.0, key, v));
        }
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("update", |lua, this, ()| with(lua, |w| Ok(w.reflection_probes.touch(this.0))));
        m.add_method("remove", |lua, this, ()| with(lua, |w| Ok(w.reflection_probes.remove(this.0))));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("ReflectionProbe({})", this.0)));
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "reflection_probe",
        lua.create_function(|lua, opts: Table| {
            let probe = spec(&opts)?;
            with(lua, |w| Ok(LuaReflectionProbe(w.reflection_probes.add(probe))))
        })?,
    )?;
    Ok(())
}
