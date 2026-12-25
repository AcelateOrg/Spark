//! Registers every Spark global (see docs/SPARK_API.md).

use std::cell::RefCell;
use std::collections::HashMap;

use mlua::{Lua, Table, UserDataRef, Value, Variadic, Vector};
use spark_core::Cursor;
use spark_core::actions::Binding;
use spark_core::input::MAX_DEAD_ZONE;
use spark_core::{
    Color, Fog, Gamepad, ImageData, Input, Key, Material, MeshData, MeshId, MeshSource, MouseButton, PadAxis, PadButton, SurfaceOpts, Vec3,
    Vertex, World,
};

use crate::convert::*;
use crate::types::*;

/// The asset registry of a game (see spark assets).
const ASSET_REGISTRY: &str = "spark.assets.toml";
/// True for a stable asset id as `spark assets` writes it (`a0001`).
pub(crate) fn is_asset_id(s: &str) -> bool {
    s.len() >= 5 && s.starts_with('a') && s[1..].bytes().all(|b| b.is_ascii_digit())
}

/// The path of the asset with this id in `spark.assets.toml` (an error that names the closest id for a wrong one).
pub(crate) fn asset_path(w: &mut World, id: &str) -> LuaResult<String> {
    let full = w.assets.resolve(ASSET_REGISTRY).map_err(|e| rt(format!("asset: {e}")))?;
    let text = spark_core::vfs::read_string(&full)
        .map_err(|_| rt(format!("asset(\"{id}\"): this game has no {ASSET_REGISTRY} (create it with `spark assets --update`)")))?;
    let (mut ids, mut found) = (Vec::new(), None);
    let mut current: Option<&str> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("id = \"").and_then(|v| v.strip_suffix('"')) {
            ids.push(v);
            current = Some(v);
        } else if let (Some(v), Some(c)) = (line.strip_prefix("path = \"").and_then(|v| v.strip_suffix('"')), current)
            && c == id
        {
            found = Some(v.replace("\\\"", "\"").replace("\\\\", "\\"));
        }
    }
    found.ok_or_else(|| {
        let near = spark_core::names::closest(id, ids.iter().copied()).map(|n| format!(" (did you mean '{n}'?)")).unwrap_or_default();
        rt(format!("asset(\"{id}\"): no asset with this id in {ASSET_REGISTRY}{near}; ids look like \"a0001\" (spark assets lists them)"))
    })
}

/// Primitive meshes are created once per unique parameter set.
struct MeshCache(RefCell<HashMap<String, MeshId>>);

/// So many different primitives come from a script that makes a new size every frame, not from a level.
const MANY_MESHES: usize = 5000;

/// The same for textures made of colors.
struct TextureCache(RefCell<HashMap<String, spark_core::TextureId>>);

fn cached_texture(lua: &Lua, key: String, make: impl FnOnce() -> ImageData) -> LuaResult<spark_core::TextureId> {
    if let Some(id) = lua.app_data_ref::<TextureCache>().and_then(|c| c.0.borrow().get(&key).copied()) {
        return Ok(id);
    }
    let id = with(lua, |w| Ok(w.assets.add_texture(make())))?;
    if let Some(c) = lua.app_data_ref::<TextureCache>()
        && let Ok(mut map) = c.0.try_borrow_mut()
    {
        map.insert(key, id);
    }
    Ok(id)
}

/// A freed texture is made again by the next call with its colors.
pub(crate) fn forget_texture(lua: &Lua, id: spark_core::TextureId) {
    if let Some(c) = lua.app_data_ref::<TextureCache>()
        && let Ok(mut map) = c.0.try_borrow_mut()
    {
        map.retain(|_, t| *t != id);
    }
}

/// `Mesh.custom(positions, indices, uvs?, normals?)`.
type CustomMeshArgs = (Vec<Value>, Vec<u32>, Option<Vec<f32>>, Option<Vec<Value>>);

fn cached_mesh(lua: &Lua, key: String, source: MeshSource) -> LuaResult<LuaMesh> {
    if let Some(id) = lua.app_data_ref::<MeshCache>().and_then(|c| c.0.borrow().get(&key).copied()) {
        return Ok(LuaMesh::new(id));
    }
    let id = with(lua, |w| w.assets.add_mesh_from(&source).map_err(rt))?;
    if let Some(c) = lua.app_data_ref::<MeshCache>()
        && let Ok(mut map) = c.0.try_borrow_mut()
    {
        map.insert(key, id);
        if map.len() == MANY_MESHES {
            log::warn!(
                "{MANY_MESHES} meshes of different sizes were made with Mesh.cube, Mesh.box and the like, and each stays in memory; \
                 for a size that changes keep one mesh and set the object's scale"
            );
        }
    }
    Ok(LuaMesh::new(id))
}

/// Optional `{ tile = meters, cell = meters }` for box / plane / quad.
fn surface_opts(t: Option<Table>, what: &str) -> LuaResult<Option<SurfaceOpts>> {
    let Some(t) = t else { return Ok(None) };
    let mut o = SurfaceOpts::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let w = format!("{what}.{k}");
        match k.as_str() {
            "tile" => o.tile = Some(to_num(&v, &w)?.max(0.001)),
            "cell" => o.cell = Some(to_num(&v, &w)?.max(0.05)),
            _ => return Err(rt(format!("{what}: unknown option '{k}' (allowed: tile, cell)"))),
        }
    }
    Ok(Some(o))
}

/// Keys named by `name`; when it names a bound action instead, the error points at the action function to use.
fn keys(w: &World, name: &str, action: Option<&str>) -> LuaResult<Vec<Key>> {
    Key::resolve(name).ok_or_else(|| {
        let hint = action
            .filter(|_| w.input.actions.names().any(|bound| bound == name))
            .map(|function| format!(" (did you mean input.{function}?)"))
            .unwrap_or_default();
        rt(format!(
            "unknown key '{name}'{hint} (keys: a-z, 0-9, punctuation like minus comma slash or \"-\" \",\" \"/\", numpad0-9, f1-f24, all names: {})",
            Key::names()
        ))
    })
}

pub(crate) fn button(name: Option<String>) -> LuaResult<MouseButton> {
    let name = name.unwrap_or_else(|| "left".into());
    MouseButton::from_name(&name)
        .ok_or_else(|| rt(format!("unknown mouse button '{name}' (use \"left\", \"right\", \"middle\", \"back\", \"forward\")")))
}

fn pad_button(name: &str) -> LuaResult<PadButton> {
    PadButton::from_name(name).ok_or_else(|| rt(format!("unknown gamepad button '{name}' (buttons: {})", PadButton::NAMES.trim_end())))
}

fn pad_axis(name: &str) -> LuaResult<PadAxis> {
    PadAxis::from_name(name).ok_or_else(|| rt(format!("unknown gamepad axis '{name}' (axes: {})", PadAxis::NAMES.trim_end())))
}

/// Pads a call looks at: pad `n` (1-based) or every connected pad when `n` is nil.
fn pads_of(w: &World, n: Option<usize>) -> Vec<&Gamepad> {
    match n {
        Some(n) => w.input.pad(n).into_iter().collect(),
        None => w.input.pads.iter().collect(),
    }
}

/// Axis value: of pad `n`, or the strongest one over all pads.
fn axis_value(w: &World, a: PadAxis, n: Option<usize>) -> f32 {
    pads_of(w, n).iter().map(|p| p.axis(a)).fold(0.0, |best, v| if v.abs() > best.abs() { v } else { best })
}

fn install_gamepad(lua: &Lua, input: &Table) -> LuaResult<()> {
    fn pad_index(pad: Option<usize>, what: &str) -> LuaResult<Option<usize>> {
        match pad {
            Some(0) => Err(rt(format!("{what}: gamepads are numbered from 1"))),
            pad => Ok(pad.map(|p| p - 1)),
        }
    }
    input.set(
        "rumble",
        lua.create_function(|lua, (Num(low), ONum(high), ONum(seconds), pad): (Num, ONum, ONum, Option<usize>)| {
            let pad = pad_index(pad, "input.rumble")?;
            let (low, high) = (non_negative(low, "input.rumble low")?, non_negative(high.unwrap_or(low), "input.rumble high")?);
            let seconds = non_negative(seconds.unwrap_or(0.2), "input.rumble seconds")?;
            with(lua, |w| {
                if low == 0.0 && high == 0.0 {
                    w.input.stop_rumble(pad);
                    return Ok(false);
                }
                Ok(w.input.rumble(pad, low, high, seconds) > 0)
            })
        })?,
    )?;
    input.set(
        "rumbling",
        lua.create_function(|lua, pad: Option<usize>| {
            let pad = pad_index(pad, "input.rumbling")?;
            with(lua, |w| Ok(w.input.rumbling(pad)))
        })?,
    )?;
    input.set(
        "motion",
        lua.create_function(|lua, pad: Option<usize>| {
            let pad = pad_index(pad, "input.motion")?;
            let found = with(lua, |w| {
                w.input.want_motion();
                Ok(pads_of(w, pad.map(|p| p + 1)).into_iter().find_map(|p| p.motion))
            })?;
            let Some(m) = found else { return Ok(None) };
            let t = lua.create_table()?;
            t.set("gyro", crate::convert::vv(m.gyro))?;
            t.set("acceleration", crate::convert::vv(m.acceleration))?;
            t.set("down", crate::convert::vv(m.down))?;
            Ok(Some(t))
        })?,
    )?;
    type State = fn(&Gamepad, PadButton) -> bool;
    let states: [(&str, State); 3] = [("pad_down", Gamepad::down), ("pad_pressed", Gamepad::pressed), ("pad_released", Gamepad::released)];
    for (name, f) in states {
        input.set(
            name,
            lua.create_function(move |lua, (b, n): (String, Option<usize>)| {
                let b = pad_button(&b)?;
                with(lua, |w| Ok(pads_of(w, n).iter().any(|p| f(p, b))))
            })?,
        )?;
    }
    input.set(
        "pad_axis",
        lua.create_function(|lua, (a, n): (String, Option<usize>)| {
            let a = pad_axis(&a)?;
            with(lua, |w| Ok(axis_value(w, a, n)))
        })?,
    )?;
    input.set(
        "pad_stick",
        lua.create_function(|lua, (s, n): (Option<String>, Option<usize>)| {
            let (x, y) = match s.as_deref().unwrap_or("left") {
                "left" => (PadAxis::LeftX, PadAxis::LeftY),
                "right" => (PadAxis::RightX, PadAxis::RightY),
                other => return Err(rt(format!("input.pad_stick: unknown stick '{other}' (use \"left\" or \"right\")"))),
            };
            with(lua, |w| Ok((axis_value(w, x, n), axis_value(w, y, n))))
        })?,
    )?;
    input.set(
        "dead_zone",
        lua.create_function(|lua, Num(value): Num| {
            if !(0.0..=MAX_DEAD_ZONE).contains(&value) {
                return Err(rt(format!("input.dead_zone: must be 0..{MAX_DEAD_ZONE}, got {value}")));
            }
            with(lua, |w| {
                w.input.set_dead_zone(value);
                Ok(())
            })
        })?,
    )?;
    input.set("pads", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.pads.len())))?)?;
    input.set(
        "pad_name",
        lua.create_function(|lua, n: Option<usize>| with(lua, |w| Ok(w.input.pad(n.unwrap_or(1)).map(|p| p.name.clone()))))?,
    )?;
    input.set("any_pressed", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.any_pressed())))?)?;
    Ok(())
}

/// `input.action("jump")` and friends.
fn install_actions(lua: &Lua, input: &Table) -> LuaResult<()> {
    fn known<T>(w: &World, what: &str, action: &str, v: Option<T>) -> LuaResult<T> {
        v.ok_or_else(|| {
            let names: Vec<&str> = w.input.actions.names().collect();
            let hint = crate::names::suggest(action, names.iter().copied()).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
            let names = if names.is_empty() { "none; bind it first with input.bind".to_string() } else { names.join(", ") };
            rt(format!("input.{what}: unknown action '{action}'{hint}. Actions: {names}"))
        })
    }
    fn parse(action: &str, v: &Value, call: &str) -> LuaResult<Vec<Binding>> {
        let what = format!("{call}(\"{action}\")");
        let one = |v: &Value| Binding::parse(&to_str(v, &what)?).map_err(|e| rt(format!("{what}: {e}")));
        match v {
            Value::Table(list) => list.clone().sequence_values::<Value>().map(|v| one(&v?)).collect(),
            _ => Ok(vec![one(v)?]),
        }
    }
    type State = fn(&Input, &str) -> Option<bool>;
    let states: [(&'static str, State); 3] =
        [("action", Input::action_down), ("action_pressed", Input::action_pressed), ("action_released", Input::action_released)];
    for (name, f) in states {
        let get = move |lua: &Lua, action: String| with(lua, |w| known(w, name, &action, f(&w.input, &action)));
        input.set(name, lua.create_function(get)?)?;
    }
    input.set(
        "strength",
        lua.create_function(|lua, action: String| with(lua, |w| known(w, "strength", &action, w.input.action_strength(&action))))?,
    )?;
    input.set(
        "axis",
        lua.create_function(|lua, (minus, plus): (String, String)| {
            with(lua, |w| {
                let of = |a: &str| known(w, "axis", a, w.input.action_strength(a));
                Ok(of(&plus)? - of(&minus)?)
            })
        })?,
    )?;
    input.set(
        "vector",
        lua.create_function(|lua, (left, right, down, up): (String, String, String, String)| {
            with(lua, |w| {
                for a in [&left, &right, &down, &up] {
                    known(w, "vector", a, w.input.action_strength(a))?;
                }
                let v = w.input.action_vector(&left, &right, &down, &up).ok_or_else(|| rt("input.vector: unknown action"))?;
                Ok(Value::Vector(vv(Vec3::new(v.x, v.y, 0.0))))
            })
        })?,
    )?;
    input.set(
        "bind",
        lua.create_function(|lua, (action, bindings): (Value, Value)| {
            let mut list = Vec::new();
            match (&action, &bindings) {
                // `input.bind({ jump = { "space" }, fire = "mouse:left" })`
                (Value::Table(t), Value::Nil) => {
                    for pair in t.pairs::<String, Value>() {
                        let (name, v) = pair?;
                        let parsed = parse(&name, &v, "input.bind")?;
                        list.push((name, parsed));
                    }
                }
                _ => {
                    let name = to_str(&action, "input.bind")?;
                    let parsed = parse(&name, &bindings, "input.bind")?;
                    list.push((name, parsed));
                }
            }
            with(lua, |w| {
                for (name, b) in list {
                    w.input.actions.bind(&name, b);
                }
                Ok(())
            })
        })?,
    )?;
    input.set(
        "bindings",
        lua.create_function(|lua, action: Option<String>| {
            with(lua, |w| {
                let list = |a: &str| w.input.actions.bindings(a).map(|b| b.iter().map(Binding::name).collect::<Vec<_>>());
                match action {
                    Some(a) => lua.create_sequence_from(known(w, "bindings", &a, list(&a))?),
                    None => lua.create_table_from(w.input.actions.names().map(|n| (n.to_string(), list(n)))),
                }
            })
        })?,
    )?;
    input.set(
        "save_bindings",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                let t = lua.create_table()?;
                for name in w.input.actions.names() {
                    let list = w.input.actions.bindings(name).unwrap_or_default().iter().map(Binding::name);
                    t.set(name, lua.create_sequence_from(list)?)?;
                }
                Ok(t)
            })
        })?,
    )?;
    input.set(
        "load_bindings",
        lua.create_function(|lua, t: Table| {
            // Validate everything first: a bad entry leaves the current bindings untouched.
            let mut list = Vec::new();
            for pair in t.pairs::<String, Value>() {
                let (name, v) = pair?;
                let parsed = parse(&name, &v, "input.load_bindings")?;
                list.push((name, parsed));
            }
            with(lua, |w| {
                let names: Vec<&str> = list.iter().map(|(name, _)| name.as_str()).collect();
                w.input.actions.keep(&names);
                for (name, bindings) in list {
                    w.input.actions.bind(&name, bindings);
                }
                Ok(())
            })
        })?,
    )?;
    input.set(
        "action_set",
        lua.create_function(|lua, (set, actions): (String, Table)| {
            let mut list = Vec::new();
            for pair in actions.pairs::<String, Value>() {
                let (name, v) = pair?;
                let parsed = parse(&name, &v, "input.action_set")?;
                list.push((name, parsed));
            }
            with(lua, |w| {
                for (name, b) in list {
                    w.input.actions.bind(&name, b);
                    w.input.actions.put_in_set(&name, &set);
                }
                Ok(())
            })
        })?,
    )?;
    input.set(
        "use_sets",
        lua.create_function(|lua, sets: Variadic<String>| {
            with(lua, |w| {
                let all = w.input.actions.all_sets();
                if let Some(bad) = sets.iter().find(|s| !all.contains(s.as_str())) {
                    let hint =
                        crate::names::suggest(bad, all.iter().copied()).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
                    let all: Vec<&str> = all.into_iter().collect();
                    let all = if all.is_empty() { "none; make one with input.action_set".to_string() } else { all.join(", ") };
                    return Err(rt(format!("input.use_sets: unknown set '{bad}'{hint}. Sets: {all}")));
                }
                w.input.actions.use_sets(sets.iter().cloned());
                Ok(())
            })
        })?,
    )?;
    input.set(
        "sets",
        lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.actions.active_sets().map(String::from).collect::<Vec<_>>())))?,
    )?;
    input.set(
        "held",
        lua.create_function(|lua, (action, ONum(seconds)): (String, ONum)| {
            with(lua, |w| match seconds {
                Some(s) => known(w, "held", &action, w.input.action_held_for(&action, s)).map(Value::Boolean),
                None => known(w, "held", &action, w.input.action_held(&action)).map(|s| Value::Number(f64::from(s))),
            })
        })?,
    )?;
    input.set(
        "tapped",
        lua.create_function(|lua, (action, ONum(seconds)): (String, ONum)| {
            with(lua, |w| known(w, "tapped", &action, w.input.action_tapped(&action, seconds.unwrap_or(0.25))))
        })?,
    )?;
    input.set(
        "combo",
        lua.create_function(|lua, (name, steps, ONum(window)): (String, Option<Vec<String>>, ONum)| {
            with(lua, |w| {
                let Some(steps) = steps else {
                    return w.input.combo_fired(&name).map(Some).ok_or_else(|| {
                        let names: Vec<&str> = w.input.actions.combo_names().collect();
                        rt(format!("input.combo: unknown combo '{name}'. Combos: {}", names.join(", ")))
                    });
                };
                if steps.len() < 2 || steps.len() > 32 {
                    return Err(rt("input.combo: a combo has 2 to 32 steps"));
                }
                for step in &steps {
                    known(w, "combo", step, w.input.actions.bindings(step))?;
                }
                let window = positive(window.unwrap_or(0.35), "input.combo window")?;
                w.input.actions.define_combo(&name, steps, window);
                Ok(None)
            })
        })?,
    )?;
    input.set("captured", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.captured().map(|b| b.name()))))?)?;
    Ok(())
}

fn lerp_values(lua: &Lua, a: &Value, b: &Value, t: f32) -> LuaResult<Value> {
    let is_color = |v: &Value| matches!(v, Value::UserData(u) if u.is::<LuaColor>());
    match (a, b) {
        _ if let Some(q) = crate::values::lerp_quats(a, b, t) => Ok(Value::UserData(lua.create_userdata(q?)?)),
        _ if is_color(a) || is_color(b) => {
            let (a, b) = (to_color(a, "lerp")?, to_color(b, "lerp")?);
            Ok(Value::UserData(lua.create_userdata(LuaColor(a.lerp(b, t)))?))
        }
        (Value::Vector(_), _) | (_, Value::Vector(_)) => {
            let (a, b) = (to_vec3(a, "lerp")?, to_vec3(b, "lerp")?);
            Ok(Value::Vector(vv(a.lerp(b, t))))
        }
        _ => {
            let (a, b) = (to_num(a, "lerp")?, to_num(b, "lerp")?);
            Ok(Value::Number((a + (b - a) * t) as f64))
        }
    }
}

/// A table of properties, not a color (`{ r = 1, g = 0, b = 0 }`, `{ 1, 0, 0 }`).
fn is_props(t: &Table) -> LuaResult<bool> {
    let mut any = false;
    for pair in t.pairs::<Value, Value>() {
        any = true;
        let (k, _) = pair?;
        if let Value::String(s) = &k
            && !matches!(s.to_string_lossy().as_str(), "r" | "g" | "b" | "a")
        {
            return Ok(true);
        }
    }
    Ok(!any)
}

/// Mesh and model spawns share the same overloaded material slot. An absent material must stay absent here:
/// a mesh will use the default material, while a model keeps the ones supplied by its parts.
pub(crate) fn spawn_args(second: Value, third: Option<Table>) -> LuaResult<(Option<Material>, Option<Table>)> {
    match (second, third) {
        (Value::Nil, props) => Ok((None, props)),
        (Value::Table(t), props) if is_props(&t)? => {
            if props.is_some() {
                return Err(rt("spawn: the second argument is the material or color, the third the properties; got two property tables"));
            }
            Ok((None, Some(t)))
        }
        (mat, props) => Ok((Some(to_material(&mat, "spawn")?), props)),
    }
}

fn spawn_with(w: &mut World, id: spark_core::ObjectId, props: Option<Table>) -> LuaResult<Obj> {
    if let Err(e) = apply_props(w, id, props) {
        w.destroy_object(id);
        return Err(e);
    }
    Ok(Obj(id))
}

fn opt_color(v: &Value, default: Color, what: &str) -> LuaResult<Color> {
    if v.is_nil() { Ok(default) } else { to_color(v, what) }
}

fn install_math(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "vec3",
        lua.create_function(|_, (ONum(x), ONum(y), ONum(z)): (ONum, ONum, ONum)| {
            Ok(match (x, y, z) {
                (Some(s), None, None) => Vector::new(s, s, s),
                _ => Vector::new(x.unwrap_or(0.0), y.unwrap_or(0.0), z.unwrap_or(0.0)),
            })
        })?,
    )?;
    g.set("length", lua.create_function(|_, v: Value| Ok(to_vec3(&v, "length")?.length()))?)?;
    g.set("normalize", lua.create_function(|_, v: Value| Ok(vv(to_vec3(&v, "normalize")?.normalize_or_zero())))?)?;
    g.set("dot", lua.create_function(|_, (a, b): (Value, Value)| Ok(to_vec3(&a, "dot")?.dot(to_vec3(&b, "dot")?)))?)?;
    g.set("cross", lua.create_function(|_, (a, b): (Value, Value)| Ok(vv(to_vec3(&a, "cross")?.cross(to_vec3(&b, "cross")?))))?)?;
    g.set("distance", lua.create_function(|_, (a, b): (Value, Value)| Ok(to_vec3(&a, "distance")?.distance(to_vec3(&b, "distance")?)))?)?;
    g.set("lerp", lua.create_function(|lua, (a, b, Num(t)): (Value, Value, Num)| lerp_values(lua, &a, &b, t))?)?;
    crate::values::install(lua, g)
}

fn install_assets(lua: &Lua, g: &Table) -> LuaResult<()> {
    let mesh = lua.create_table()?;
    mesh.set(
        "cube",
        lua.create_function(|lua, ONum(size): ONum| {
            let s = positive(size.unwrap_or(1.0), "Mesh.cube: size")?;
            cached_mesh(lua, format!("cube {s}"), MeshSource::Cube { size: s })
        })?,
    )?;
    mesh.set(
        "box",
        lua.create_function(|lua, (ONum(w), ONum(h), ONum(d), o): (ONum, ONum, ONum, Option<Table>)| {
            let (w, h, d) = (w.unwrap_or(1.0), h.unwrap_or(1.0), d.unwrap_or(1.0));
            for (v, n) in [(w, "width"), (h, "height"), (d, "depth")] {
                positive(v, &format!("Mesh.box: {n}"))?;
            }
            match surface_opts(o, "Mesh.box")? {
                Some(o) => cached_mesh(
                    lua,
                    format!("box {w} {h} {d} {o:?}"),
                    MeshSource::Box { size: Vec3::new(w, h, d), tile: o.tile, cell: o.cell, surface: true },
                ),
                None => cached_mesh(
                    lua,
                    format!("box {w} {h} {d}"),
                    MeshSource::Box { size: Vec3::new(w, h, d), tile: None, cell: None, surface: false },
                ),
            }
        })?,
    )?;
    mesh.set(
        "plane",
        lua.create_function(|lua, (ONum(w), ONum(d), o): (ONum, ONum, Option<Table>)| {
            let w = w.unwrap_or(10.0);
            let d = d.unwrap_or(w);
            positive(w, "Mesh.plane: width")?;
            positive(d, "Mesh.plane: depth")?;
            match surface_opts(o, "Mesh.plane")? {
                Some(o) => cached_mesh(
                    lua,
                    format!("plane {w} {d} {o:?}"),
                    MeshSource::Plane { width: w, depth: d, tile: o.tile, cell: o.cell, surface: true },
                ),
                None => cached_mesh(
                    lua,
                    format!("plane {w} {d}"),
                    MeshSource::Plane { width: w, depth: d, tile: None, cell: None, surface: false },
                ),
            }
        })?,
    )?;
    mesh.set(
        "quad",
        lua.create_function(|lua, (ONum(w), ONum(h), o): (ONum, ONum, Option<Table>)| {
            let w = w.unwrap_or(1.0);
            let h = h.unwrap_or(w);
            positive(w, "Mesh.quad: width")?;
            positive(h, "Mesh.quad: height")?;
            match surface_opts(o, "Mesh.quad")? {
                Some(o) => cached_mesh(
                    lua,
                    format!("quad {w} {h} {o:?}"),
                    MeshSource::Quad { width: w, height: h, tile: o.tile, cell: o.cell, surface: true },
                ),
                None => cached_mesh(
                    lua,
                    format!("quad {w} {h}"),
                    MeshSource::Quad { width: w, height: h, tile: None, cell: None, surface: false },
                ),
            }
        })?,
    )?;
    mesh.set(
        "sphere",
        lua.create_function(|lua, (ONum(r), seg): (ONum, Option<u32>)| {
            let (r, seg) =
                (positive(r.unwrap_or(0.5), "Mesh.sphere: radius")?, whole_in_range(seg.unwrap_or(24), 3, 256, "Mesh.sphere: segments")?);
            cached_mesh(lua, format!("sphere {r} {seg}"), MeshSource::Sphere { radius: r, segments: seg })
        })?,
    )?;
    mesh.set(
        "cylinder",
        lua.create_function(|lua, (ONum(r), ONum(h), seg): (ONum, ONum, Option<u32>)| {
            let (r, h, seg) = (
                positive(r.unwrap_or(0.5), "Mesh.cylinder: radius")?,
                positive(h.unwrap_or(1.0), "Mesh.cylinder: height")?,
                whole_in_range(seg.unwrap_or(24), 3, 256, "Mesh.cylinder: segments")?,
            );
            cached_mesh(lua, format!("cylinder {r} {h} {seg}"), MeshSource::Cylinder { radius: r, height: h, segments: seg })
        })?,
    )?;
    mesh.set(
        "triangles",
        lua.create_function(|lua, points: Vec<Value>| {
            if points.len() < 3 || !points.len().is_multiple_of(3) {
                return Err(rt(format!("Mesh.triangles: expected 3, 6, 9... points, got {}", points.len())));
            }
            let pts = points.iter().map(|p| to_vec3(p, "Mesh.triangles")).collect::<LuaResult<Vec<_>>>()?;
            with(lua, |w| w.assets.add_mesh_from(&MeshSource::Triangles { points: pts }).map(LuaMesh::new).map_err(rt))
        })?,
    )?;
    mesh.set("plant", lua.create_function(crate::foliage::plant_mesh)?)?;
    mesh.set(
        "custom",
        lua.create_function(|lua, (positions, indices, uvs, normals): CustomMeshArgs| {
            let n = positions.len();
            if n == 0 || indices.len() < 3 || indices.len() % 3 != 0 {
                return Err(rt(format!("Mesh.custom: need positions and 3*k indices, got {} / {}", n, indices.len())));
            }
            let pos = positions.iter().map(|p| to_vec3(p, "Mesh.custom")).collect::<LuaResult<Vec<_>>>()?;
            let mut idx = Vec::with_capacity(indices.len());
            for i in indices {
                if i == 0 || i as usize > n {
                    return Err(rt(format!("Mesh.custom: index {} out of range 1..{}", i, n)));
                }
                idx.push(i - 1);
            }
            if let Some(u) = &uvs
                && u.len() != n * 2
            {
                return Err(rt(format!("Mesh.custom: uvs must have {} numbers, got {}", n * 2, u.len())));
            }
            let nrm: Vec<Vec3> = match normals {
                Some(ns) => {
                    if ns.len() != n {
                        return Err(rt(format!("Mesh.custom: normals must have {} entries, got {}", n, ns.len())));
                    }
                    ns.iter().map(|p| to_vec3(p, "Mesh.custom").map(|v| v.normalize_or(Vec3::Y))).collect::<LuaResult<Vec<_>>>()?
                }
                None => {
                    let mut acc = vec![Vec3::ZERO; n];
                    for t in idx.as_chunks::<3>().0 {
                        let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
                        let f = (b - a).cross(c - a);
                        for &k in t {
                            acc[k as usize] += f;
                        }
                    }
                    acc.into_iter().map(|v| v.normalize_or(Vec3::Y)).collect()
                }
            };
            let verts = (0..n)
                .map(|i| {
                    let uv = uvs.as_ref().map(|u| [u[i * 2], u[i * 2 + 1]]).unwrap_or([0.0, 0.0]);
                    Vertex::new(pos[i], nrm[i], uv)
                })
                .collect();
            with(lua, |w| Ok(LuaMesh::new(w.add_mesh(MeshData::new(verts, idx)))))
        })?,
    )?;
    mesh.set("extrude", lua.create_function(crate::spline::extrude)?)?;
    g.set("Mesh", mesh)?;

    let texture = lua.create_table()?;
    texture.set(
        "load",
        lua.create_function(|lua, path: String| {
            with(lua, |w| crate::pinned_texture(w, &path, "Texture.load").map(LuaTexture).map_err(rt))
        })?,
    )?;
    texture.set(
        "checker",
        lua.create_function(|lua, (a, b, cells, size): (Value, Value, Option<u32>, Option<u32>)| {
            let a = opt_color(&a, Color::WHITE, "Texture.checker")?;
            let b = opt_color(&b, Color::GRAY, "Texture.checker")?;
            let size = whole_in_range(size.unwrap_or(64), 2, 4096, "Texture.checker: size")?;
            let cells = whole_in_range(cells.unwrap_or(8), 1, size, "Texture.checker: cells")?;
            cached_texture(lua, format!("checker {a:?} {b:?} {size} {cells}"), || ImageData::checker(size, cells, a, b)).map(LuaTexture)
        })?,
    )?;
    texture.set(
        "solid",
        lua.create_function(|lua, c: Value| {
            let c = to_color(&c, "Texture.solid")?;
            cached_texture(lua, format!("solid {c:?}"), || ImageData::solid(c)).map(LuaTexture)
        })?,
    )?;
    texture.set(
        "target",
        lua.create_function(|lua, (width, height): (u32, Option<u32>)| {
            let width = whole_in_range(width, 1, 4096, "Texture.target: width")?;
            let height = whole_in_range(height.unwrap_or(width), 1, 4096, "Texture.target: height")?;
            with(lua, |w| Ok(LuaTexture(w.assets.add_render_target(width, height))))
        })?,
    )?;
    texture.set(
        "compute",
        lua.create_function(|lua, (width, height): (u32, Option<u32>)| {
            let width = whole_in_range(width, 1, 4096, "Texture.compute: width")?;
            let height = whole_in_range(height.unwrap_or(width), 1, 4096, "Texture.compute: height")?;
            with(lua, |w| Ok(LuaTexture(w.assets.add_storage_texture(width, height))))
        })?,
    )?;
    g.set("Texture", texture)?;

    let material = lua.create_table()?;
    material.set("color", lua.create_function(|_, c: Value| Ok(LuaMaterial(Material::color(to_color(&c, "Material.color")?))))?)?;
    material.set("unlit", lua.create_function(|_, c: Value| Ok(LuaMaterial(Material::unlit(to_color(&c, "Material.unlit")?))))?)?;
    material.set(
        "pbr",
        lua.create_function(|_, (c, ONum(metallic), ONum(roughness)): (Value, ONum, ONum)| {
            let c = if c.is_nil() { Color::WHITE } else { to_color(&c, "Material.pbr")? };
            Ok(LuaMaterial(Material::pbr(c, metallic.unwrap_or(0.0), roughness.unwrap_or(0.5))))
        })?,
    )?;
    material.set(
        "texture",
        lua.create_function(|lua, (t, c): (Value, Value)| {
            let bad = || rt("Material.texture: expected a Texture or an image path like \"grass.png\"");
            let tex = match &t {
                Value::String(s) => {
                    let p = s.to_string_lossy();
                    with(lua, |w| crate::pinned_texture(w, &p, "Material.texture").map_err(rt))?
                }
                Value::UserData(ud) => ud.borrow::<LuaTexture>().map_err(|_| bad())?.0,
                _ => return Err(bad()),
            };
            Ok(LuaMaterial(Material::textured(tex).with_color(opt_color(&c, Color::WHITE, "Material.texture")?)))
        })?,
    )?;
    material.set(
        "checker",
        lua.create_function(|lua, (a, b, ONum(cells)): (Value, Value, ONum)| {
            let a = opt_color(&a, Color::WHITE, "Material.checker")?;
            let b = opt_color(&b, Color::GRAY, "Material.checker")?;
            let tex = cached_texture(lua, format!("checker {a:?} {b:?} 64 2"), || ImageData::checker(64, 2, a, b))?;
            let n = positive(cells.unwrap_or(1.0), "Material.checker: cells")?;
            Ok(LuaMaterial(Material::textured(tex).with_tiling(n, n)))
        })?,
    )?;
    g.set("Material", material)?;
    install_color(lua, g)
}

/// The values of the API that need no game (see [`crate::tool`]).
pub(crate) fn install_values(lua: &Lua, g: &Table) -> LuaResult<()> {
    install_math(lua, g)?;
    install_color(lua, g)
}

fn install_color(lua: &Lua, g: &Table) -> LuaResult<()> {
    let color = lua.create_table()?;
    color.set("rgb", lua.create_function(|_, (Num(r), Num(g), Num(b)): (Num, Num, Num)| Ok(LuaColor(Color::rgb(r, g, b))))?)?;
    color.set(
        "rgba",
        lua.create_function(|_, (Num(r), Num(g), Num(b), Num(a)): (Num, Num, Num, Num)| Ok(LuaColor(Color::rgba(r, g, b, a))))?,
    )?;
    color.set("hex", lua.create_function(|_, v: Value| Ok(LuaColor(to_color(&v, "Color.hex")?)))?)?;
    color.set(
        "lerp",
        lua.create_function(|_, (a, b, Num(t)): (Value, Value, Num)| {
            Ok(LuaColor(to_color(&a, "Color.lerp")?.lerp(to_color(&b, "Color.lerp")?, t)))
        })?,
    )?;
    for (name, c) in Color::NAMED {
        color.set(name.to_ascii_uppercase(), LuaColor(*c))?;
    }
    g.set("Color", color)?;
    Ok(())
}

fn install_scene(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "spawn",
        lua.create_function(|lua, (mesh, mat, props): (Value, Value, Option<Table>)| {
            if let Value::String(s) = &mesh {
                let s = s.to_string_lossy();
                if crate::scene_api::is_prefab_path(&s) {
                    return crate::scene_api::spawn_prefab_call(lua, &s, mat, props);
                }
            }
            if let Some(model) = with(lua, |w| crate::model::to_model(w, &mesh, "spawn"))? {
                return crate::model::spawn_model(lua, model, mat, props);
            }
            let bad = || {
                rt(format!(
                    "spawn: first argument must be a Mesh (e.g. Mesh.cube()) or a Model (Model.load(\"x.glb\")), got {}",
                    mesh.type_name()
                ))
            };
            let mesh = match &mesh {
                Value::UserData(ud) => ud.borrow::<LuaMesh>().map_err(|_| bad())?.0,
                _ => return Err(bad()),
            };
            let (material, props) = spawn_args(mat, props)?;
            with(lua, |w| {
                let id = w.spawn(mesh, material.unwrap_or_default());
                spawn_with(w, id, props)
            })
        })?,
    )?;
    g.set(
        "group",
        lua.create_function(|lua, props: Option<Table>| {
            with(lua, |w| {
                let id = w.spawn_empty();
                spawn_with(w, id, props)
            })
        })?,
    )?;
    g.set("find", lua.create_function(|lua, name: String| with(lua, |w| Ok(w.scene.find(&name).map(Obj))))?)?;
    g.set(
        "find_all",
        lua.create_function(|lua, name: String| with(lua, |w| Ok(w.scene.find_all(&name).into_iter().map(Obj).collect::<Vec<_>>())))?,
    )?;
    g.set(
        "find_all_tagged",
        lua.create_function(|lua, tag: String| with(lua, |w| Ok(w.scene.find_all_tagged(&tag).into_iter().map(Obj).collect::<Vec<_>>())))?,
    )?;
    g.set(
        "destroy",
        lua.create_function(|lua, o: Option<UserDataRef<Obj>>| {
            if let Some(o) = &o {
                crate::object_scripts::before_destroy(lua, o.0)?;
            }
            with(lua, |w| Ok(o.map(|o| w.destroy_object(o.0)).unwrap_or(false)))
        })?,
    )?;
    g.set("camera", lua.create_userdata(Cam)?)?;
    g.set(
        "sun",
        lua.create_function(|lua, (dir, c, ONum(intensity), layers): (Value, Value, ONum, Value)| {
            let dir = to_vec3(&dir, "sun direction")?;
            // A zero vector has no direction: an error, not a call that quietly keeps the old one.
            if dir.length_squared() < 1e-12 {
                return Err(rt("sun: the direction is vec3(0, 0, 0); give where the light shines, e.g. vec3(-1, -2, -1)"));
            }
            let intensity = intensity.map(|i| non_negative(i, "sun intensity")).transpose()?;
            let c = if c.is_nil() { None } else { Some(to_color(&c, "sun color")?) };
            let layers = if layers.is_nil() { None } else { Some(to_layers(&layers, "sun layers")?) };
            with(lua, |w| {
                let sun = &mut w.scene.sun;
                sun.direction = dir;
                if let Some(c) = c {
                    sun.color = c;
                }
                if let Some(i) = intensity {
                    sun.intensity = i;
                }
                if let Some(l) = layers {
                    sun.layers = l;
                }
                Ok(())
            })
        })?,
    )?;
    g.set(
        "ambient",
        lua.create_function(|lua, c: Value| {
            let c = to_color(&c, "ambient")?;
            with(lua, |w| {
                w.scene.ambient = c;
                Ok(())
            })
        })?,
    )?;
    g.set(
        "background",
        lua.create_function(|lua, c: Value| {
            let c = to_color(&c, "background")?;
            with(lua, |w| {
                w.scene.background = c;
                Ok(())
            })
        })?,
    )?;
    g.set(
        "fog",
        lua.create_function(|lua, (c, ONum(near), ONum(far)): (Value, ONum, ONum)| {
            let fog = match c {
                Value::Nil | Value::Boolean(false) => None,
                _ => {
                    let (near, far) = (non_negative(near.unwrap_or(10.0), "fog near")?, far.unwrap_or(60.0));
                    if far <= near {
                        return Err(rt(format!("fog: far ({far}) must be greater than near ({near})")));
                    }
                    Some(Fog { color: to_color(&c, "fog")?, near, far })
                }
            };
            with(lua, |w| {
                w.scene.fog = fog;
                Ok(())
            })
        })?,
    )?;
    g.set(
        "sky",
        lua.create_function(|lua, v: Value| {
            with(lua, |w| {
                let sky = to_sky(w, &v)?;
                w.scene.sky = sky;
                Ok(())
            })
        })?,
    )?;
    g.set("dump_scene", lua.create_function(|lua, ()| with(lua, |w| Ok(w.scene.dump())))?)?;
    // The path of an asset by its stable id in spark.assets.toml: renaming the file does not break the game.
    g.set("asset", lua.create_function(|lua, id: String| with(lua, |w| asset_path(w, &id)))?)?;
    g.set(
        "quit",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.quit();
                Ok(())
            })
        })?,
    )?;
    g.set(
        "restart",
        lua.create_function(|lua, ()| {
            with(lua, |w| {
                w.request_restart();
                Ok(())
            })
        })?,
    )?;
    g.set("time", lua.create_userdata(TimeRef)?)?;
    Ok(())
}

fn install_input(lua: &Lua, g: &Table) -> LuaResult<()> {
    let input = lua.create_table()?;
    input.set(
        "down",
        lua.create_function(|lua, n: String| {
            with(lua, |w| {
                let ks = keys(w, &n, Some("action"))?;
                Ok(ks.iter().any(|k| w.input.down(*k)))
            })
        })?,
    )?;
    input.set(
        "pressed",
        lua.create_function(|lua, n: String| {
            with(lua, |w| {
                let ks = keys(w, &n, Some("action_pressed"))?;
                Ok(ks.iter().any(|k| w.input.pressed(*k)))
            })
        })?,
    )?;
    input.set(
        "released",
        lua.create_function(|lua, n: String| {
            with(lua, |w| {
                let ks = keys(w, &n, Some("action_released"))?;
                Ok(ks.iter().any(|k| w.input.released(*k)))
            })
        })?,
    )?;
    input.set(
        "repeated",
        lua.create_function(|lua, n: String| {
            with(lua, |w| {
                let ks = keys(w, &n, None)?;
                Ok(ks.iter().any(|k| w.input.repeated(*k)))
            })
        })?,
    )?;
    input.set("text", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.text.clone())))?)?;
    input.set(
        "mouse_down",
        lua.create_function(|lua, b: Option<String>| {
            let b = button(b)?;
            with(lua, |w| Ok(w.input.mouse_down(b)))
        })?,
    )?;
    input.set(
        "mouse_pressed",
        lua.create_function(|lua, b: Option<String>| {
            let b = button(b)?;
            with(lua, |w| Ok(w.input.mouse_pressed(b)))
        })?,
    )?;
    input.set(
        "mouse_released",
        lua.create_function(|lua, b: Option<String>| {
            let b = button(b)?;
            with(lua, |w| Ok(w.input.mouse_released(b)))
        })?,
    )?;
    input.set("mouse", lua.create_function(|lua, ()| with(lua, |w| Ok((w.input.mouse_position.x, w.input.mouse_position.y))))?)?;
    input.set("mouse_delta", lua.create_function(|lua, ()| with(lua, |w| Ok((w.input.mouse_delta.x, w.input.mouse_delta.y))))?)?;
    input.set("wheel", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.wheel)))?)?;
    input.set(
        "lock_mouse",
        lua.create_function(|lua, on: Option<bool>| {
            with(lua, |w| {
                w.input.lock_mouse = on.unwrap_or(true);
                Ok(())
            })
        })?,
    )?;
    input.set("mouse_locked", lua.create_function(|lua, ()| with(lua, |w| Ok(w.input.lock_mouse)))?)?;
    install_gamepad(lua, &input)?;
    install_actions(lua, &input)?;
    g.set("input", input)?;

    g.set(
        "print",
        lua.create_function(|lua, args: Variadic<Value>| {
            // A Luau string is any bytes (`buffer.tostring`, `string.pack`): print shows what is text of it.
            let shown = |v: &Value| match v {
                Value::String(s) => Ok(String::from_utf8_lossy(&s.as_bytes()).into_owned()),
                other => other.to_string(),
            };
            let parts = args.iter().map(shown).collect::<LuaResult<Vec<_>>>()?;
            let line = parts.join("\t");
            log::info!("[script] {line}");
            // Not from inside a call that holds the world, like a comparison given to table.sort by one.
            let _ = with(lua, |w| {
                w.console.print(&line, None);
                Ok(())
            });
            Ok(())
        })?,
    )?;
    Ok(())
}

/// `window` global: fullscreen / title / size.
struct LuaWindow;

impl mlua::UserData for LuaWindow {
    fn add_fields<F: mlua::UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("fullscreen", |lua, _| with(lua, |w| Ok(w.window.fullscreen)));
        f.add_field_method_set("fullscreen", |lua, _, on: bool| {
            with(lua, |w| {
                w.window.fullscreen = on;
                Ok(())
            })
        });
        f.add_field_method_get("borderless", |lua, _| with(lua, |w| Ok(w.window.borderless)));
        f.add_field_method_set("borderless", |lua, _, on: bool| {
            with(lua, |w| {
                w.window.borderless = on;
                Ok(())
            })
        });
        f.add_field_method_get("vsync", |lua, _| with(lua, |w| Ok(w.window.vsync)));
        f.add_field_method_set("vsync", |lua, _, on: bool| {
            with(lua, |w| {
                w.window.vsync = on;
                Ok(())
            })
        });
        f.add_field_method_get("max_fps", |lua, _| with(lua, |w| Ok(w.window.max_fps)));
        f.add_field_method_set("max_fps", |lua, _, ONum(fps): ONum| {
            let fps = fps.map(|f| positive(f, "window.max_fps")).transpose()?;
            with(lua, |w| {
                w.window.max_fps = fps.map(|f| f.clamp(10.0, 1000.0));
                Ok(())
            })
        });
        f.add_field_method_get("cursor", |lua, _| {
            with(lua, |w| {
                Ok(match &w.window.cursor {
                    Cursor::Arrow => "default".to_string(),
                    Cursor::Shape(name) => name.clone(),
                    Cursor::Image { .. } => "image".to_string(),
                    Cursor::Hidden => "none".to_string(),
                })
            })
        });
        f.add_field_method_set("cursor", |lua, _, name: String| {
            let cursor = match name.as_str() {
                "default" => Cursor::Arrow,
                "none" => Cursor::Hidden,
                n if Cursor::SHAPES.contains(&n) => Cursor::Shape(name),
                n => {
                    let hint = crate::names::suggest(n, Cursor::SHAPES).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
                    return Err(rt(format!("window.cursor: unknown cursor '{n}'{hint}: none, {}", Cursor::SHAPES.join(", "))));
                }
            };
            with(lua, |w| {
                w.window.cursor = cursor;
                Ok(())
            })
        });
        f.add_field_method_get("title", |lua, _| with(lua, |w| Ok(w.window.title.clone())));
        f.add_field_method_set("title", |lua, _, t: Option<String>| {
            with(lua, |w| {
                w.window.title = t;
                Ok(())
            })
        });
        f.add_field_method_get("width", |lua, _| with(lua, |w| Ok(w.canvas.output_size().0)));
        f.add_field_method_get("height", |lua, _| with(lua, |w| Ok(w.canvas.output_size().1)));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        crate::windows::add_functions(methods);
        methods.add_method("min_size", |lua, _, (ONum(width), ONum(height)): (ONum, ONum)| {
            let size = match (width, height) {
                (None, None) => None,
                (Some(width), Some(height)) => Some(window_size(width, height, "window:min_size")?),
                _ => return Err(rt("window:min_size: give both dimensions or omit both to clear the limit")),
            };
            with(lua, |w| {
                w.window.min_size = size;
                Ok(())
            })
        });
        methods.add_method("cursor_image", |lua, _, (image, ONum(size), ONum(x), ONum(y)): (Value, ONum, ONum, ONum)| {
            let what = "window:cursor_image";
            let size = positive(size.unwrap_or(32.0), what)?.min(Cursor::MAX_SIZE);
            let hot = [x.unwrap_or(0.0), y.unwrap_or(0.0)].map(|v| v.clamp(0.0, 1.0));
            with(lua, |w| {
                let texture = crate::draw::texture_of(w, &image, what)?;
                if w.assets.is_render_target(texture) {
                    return Err(rt(format!("{what}: a Texture.target has no pixels to make a cursor of")));
                }
                w.window.cursor = Cursor::Image { texture, size, hot };
                Ok(())
            })
        });
        methods.add_method("drag", |lua, _, ()| {
            with(lua, |w| {
                w.window.drag = true;
                Ok(())
            })
        });
        methods.add_method("resize", |lua, _, (Num(width), Num(height)): (Num, Num)| {
            let size = window_size(width, height, "window:resize")?;
            with(lua, |w| {
                w.window.requested_size = Some(size);
                Ok(())
            })
        });
    }
}

pub(crate) fn window_size(width: f32, height: f32, what: &str) -> LuaResult<(u32, u32)> {
    let valid = |d: f32| (1.0..=65535.0).contains(&d) && d.fract() == 0.0;
    if !valid(width) || !valid(height) {
        return Err(rt(format!("{what}: width and height must be integers in 1..65535")));
    }
    Ok((width as u32, height as u32))
}

/// Registers every Spark global in `lua`. `lua` must already have [`Shared`] app data.
pub(crate) fn install(lua: &Lua) -> LuaResult<()> {
    lua.set_app_data(MeshCache(RefCell::new(HashMap::new())));
    lua.set_app_data(TextureCache(RefCell::default()));
    let g = lua.globals();
    install_math(lua, &g)?;
    install_assets(lua, &g)?;
    install_scene(lua, &g)?;
    install_input(lua, &g)?;
    crate::flow::install(lua, &g)?;
    crate::physics::install(lua, &g)?;
    crate::physics2d::install(lua, &g)?;
    crate::vehicle::install(lua, &g)?;
    crate::cloth::install(lua, &g)?;
    crate::soft::install(lua, &g)?;
    crate::trail::install(lua, &g)?;
    crate::hair::install(lua, &g)?;
    crate::spline::install(lua, &g)?;
    crate::blocks::install(lua, &g)?;
    crate::solid::install(lua, &g)?;
    crate::audio::install(lua, &g)?;
    crate::draw::install(lua, &g)?;
    crate::light::install(lua, &g)?;
    crate::model::install(lua, &g)?;
    crate::save::install(lua, &g)?;
    crate::locale::install(lua, &g)?;
    crate::subtitles::install(lua, &g)?;
    crate::crashes::install(lua, &g)?;
    crate::compute::install(lua, &g)?;
    crate::recording::install(lua, &g)?;
    crate::progress::install(lua, &g)?;
    crate::mods::install(lua, &g)?;
    crate::native::install(lua, &g)?;
    crate::middleware::install(lua, &g)?;
    crate::net::install(lua, &g)?;
    crate::voice::install(lua, &g)?;
    crate::nav::install(lua, &g)?;
    crate::world_stream::install(lua, &g)?;
    crate::ai::install(lua)?;
    crate::decal::install(lua, &g)?;
    crate::zones::install(lua, &g)?;
    crate::label::install(lua, &g)?;
    crate::reflection_probe::install(lua, &g)?;
    crate::video::install(lua, &g)?;
    crate::tilemap::install(lua, &g)?;
    crate::terrain::install(lua, &g)?;
    crate::foliage::install(lua, &g)?;
    crate::crowd::install(lua, &g)?;
    crate::particles2d::install(lua, &g)?;
    crate::skeleton2d::install(lua, &g)?;
    crate::scene_api::install(lua, &g)?;
    crate::discord::install(lua, &g)?;
    crate::shader::install(lua, &g)?;
    crate::tween::install(lua)?;
    crate::timeline::install(lua)?;
    crate::debug_api::install(lua)?;
    crate::ui_api::install(lua)?;
    crate::console::install(lua, &lua.globals())?;
    g.set("window", lua.create_userdata(LuaWindow)?)?;
    Ok(())
}

/// `sky(nil | false | true | { top, bottom, cubemap, blend, lighting })`.
fn to_sky(w: &mut World, v: &Value) -> LuaResult<Option<spark_core::Sky>> {
    const KEYS: &str = "top, bottom, cubemap, blend, lighting, atmosphere, turbidity, exposure, sun_disk, follow_sun, clouds, stars, moon";
    let t = match v {
        Value::Nil | Value::Boolean(false) => return Ok(None),
        Value::Boolean(true) => return Ok(Some(spark_core::Sky::default())),
        Value::Table(t) => t,
        _ => return Err(rt(format!("sky: expected a table {{ {KEYS} }}, true or nil, got {}", v.type_name()))),
    };
    let mut sky = spark_core::Sky::default();
    let mut cubemap_path = None;
    let mut atmosphere: Option<spark_core::atmosphere::Atmosphere> = None;
    let mut details = spark_core::atmosphere::SkyDetails::default();
    let mut follow_sun = true;
    for pair in t.pairs::<String, Value>() {
        let (k, x) = pair?;
        let what = format!("sky.{k}");
        match k.as_str() {
            "top" => sky.top = to_color(&x, &what)?,
            "bottom" => sky.bottom = to_color(&x, &what)?,
            "cubemap" => {
                cubemap_path = match &x {
                    Value::Nil | Value::Boolean(false) => None,
                    Value::String(path) => Some(path.to_string_lossy()),
                    _ => return Err(rt(format!("{what}: expected an image path (a 6:1 strip of +X -X +Y -Y +Z -Z faces)"))),
                }
            }
            "blend" => {
                let b = to_num(&x, &what)?;
                sky.blend = if b.is_nan() { 1.0 } else { b.clamp(0.0, 1.0) };
            }
            "lighting" => sky.lighting = to_num(&x, &what)?.max(0.0),
            "atmosphere" => {
                if to_bool(&x, &what)? {
                    atmosphere.get_or_insert_with(Default::default);
                }
            }
            "turbidity" => atmosphere.get_or_insert_with(Default::default).turbidity = to_num(&x, &what)?.clamp(0.1, 50.0),
            "exposure" => atmosphere.get_or_insert_with(Default::default).exposure = to_num(&x, &what)?.max(0.0),
            "sun_disk" => atmosphere.get_or_insert_with(Default::default).sun_disk = to_bool(&x, &what)?,
            "clouds" | "stars" | "moon" => {
                atmosphere.get_or_insert_with(Default::default);
                match k.as_str() {
                    "clouds" => details.clouds = to_num(&x, &what)?.clamp(0.0, 1.0),
                    "stars" => details.stars = to_num(&x, &what)?.clamp(0.0, 1.0),
                    _ => details.moon = to_bool(&x, &what)?,
                }
            }
            "follow_sun" => follow_sun = to_bool(&x, &what)?,
            _ => return Err(rt(format!("sky: unknown option '{k}' (allowed: {KEYS})"))),
        }
    }
    if let Some(air) = atmosphere {
        if cubemap_path.is_some() {
            return Err(rt("sky: `atmosphere` makes its own cube from the sun; drop `cubemap`".to_string()));
        }
        // Baked from the sun as it is now, and again whenever the sun turns (`follow_sun`, default on).
        let cube = spark_core::atmosphere::bake_detailed(w, &air, details).map_err(|e| rt(format!("sky.atmosphere: {e}")))?;
        if let Some(old) = w.live_sky.take() {
            w.assets.unpin_cubemap(old.cube);
            w.assets.free_cubemap(old.cube);
        }
        let baked_at = w.time.elapsed;
        let mut live = spark_core::atmosphere::LiveSky::new(air, follow_sun, w.scene.sun.direction, cube, baked_at);
        live.details = details;
        w.live_sky = Some(live);
        sky.cubemap = Some(cube);
        sky.blend = 1.0;
    } else if let Some(path) = cubemap_path {
        // Validate the entire spec first. Invalid atmospheric options must not load or pin an unused cube.
        let cube = crate::untimed(|| w.assets.load_cubemap(&path)).map_err(|e| rt(format!("sky.cubemap: {e}")))?;
        w.assets.pin_cubemap(cube);
        sky.cubemap = Some(cube);
    }
    Ok(Some(sky))
}
