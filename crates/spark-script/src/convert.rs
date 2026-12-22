//! Shared world access + Lua value conversions with AI-friendly error messages.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Lua, Value, Vector};
use spark_core::{Color, EulerRot, Material, Quat, TextureFilter, Vec2, Vec3, World};

use crate::types::{LuaColor, LuaMaterial, LuaTexture, Obj};

pub(crate) type LuaResult<T> = mlua::Result<T>;

/// The world the script may touch (swapped in around every Lua call).
pub(crate) struct Shared(pub Rc<RefCell<World>>);

pub(crate) fn rt<S: std::fmt::Display>(msg: S) -> mlua::Error {
    mlua::Error::runtime(msg)
}

pub(crate) fn with<R>(lua: &Lua, f: impl FnOnce(&mut World) -> LuaResult<R>) -> LuaResult<R> {
    let rc = lua.app_data_ref::<Shared>().ok_or_else(|| rt("spark: world is not attached"))?.0.clone();
    let mut w = rc.try_borrow_mut().map_err(|_| rt("spark: world is busy (nested call)"))?;
    f(&mut w)
}

/// Error for an unknown key in an options table, with a closest-name suggestion and the allowed key list.
pub(crate) fn unknown_table_key(what: &str, key: &str, allowed: &[&str]) -> mlua::Error {
    let hint = crate::names::suggestion(key, allowed.iter().copied());
    rt(format!("{what}: unknown key '{key}'{hint} (allowed: {})", allowed.join(", ")))
}

/// Validates that every key in `table` is a string present in `allowed`.
pub(crate) fn check_table_keys(table: &mlua::Table, what: &str, allowed: &[&str]) -> LuaResult<()> {
    for pair in table.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let key = match k {
            Value::String(s) => s.to_str()?.to_owned(),
            other => return Err(rt(format!("{what}: option keys must be strings, got {}", other.type_name()))),
        };
        if !allowed.contains(&key.as_str()) {
            return Err(unknown_table_key(what, &key, allowed));
        }
    }
    Ok(())
}

pub(crate) fn dead() -> mlua::Error {
    rt("object was destroyed (check obj:exists() before using it)")
}

/// The dead-object error for a method that would otherwise do nothing (or answer as if the object were idle).
pub(crate) fn must_exist(lua: &mlua::Lua, id: spark_core::ObjectId) -> LuaResult<()> {
    with(lua, |w| if w.scene.contains(id) { Ok(()) } else { Err(dead()) })
}

pub(crate) fn vv(v: Vec3) -> Vector {
    Vector::new(v.x, v.y, v.z)
}

/// Error for a NaN / infinite number passed to the API.
pub(crate) fn not_finite(what: &str, n: f64) -> mlua::Error {
    let hint = if n.is_nan() { "0/0 or math.sqrt(-1) somewhere?" } else { "a division by zero somewhere?" };
    rt(format!("{what}: expected a finite number, got {n} ({hint})"))
}

/// Any Luau number as f64, NaN / infinity rejected.
pub(crate) fn to_num64(v: &Value, what: &str) -> LuaResult<f64> {
    let n = match v {
        Value::Number(n) => *n,
        Value::Integer(i) => *i as f64,
        _ => return Err(rt(format!("{what}: expected a number, got {}", v.type_name()))),
    };
    if !n.is_finite() {
        return Err(not_finite(what, n));
    }
    Ok(n)
}

pub(crate) fn to_num(v: &Value, what: &str) -> LuaResult<f32> {
    let n = to_num64(v, what)? as f32;
    // A finite f64 can still overflow f32 (1e300).
    if !n.is_finite() {
        return Err(rt(format!("{what}: number is too large (max about 3.4e38)")));
    }
    Ok(n)
}

/// A finite number argument (`Num` = f32, `Num64` = f64). Used as a closure pattern, e.g. `|lua, this, Num(v): Num|`, so
/// every number the API takes is checked in one place; NaN, infinity and overflow are errors, never silent values.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Num(pub f32);
#[derive(Clone, Copy, Debug)]
pub(crate) struct Num64(pub f64);
/// Optional finite f32 argument: `nil` / missing is `None`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ONum(pub Option<f32>);

impl mlua::FromLua for Num {
    fn from_lua(v: Value, _: &Lua) -> LuaResult<Self> {
        to_num(&v, "argument").map(Self)
    }
}

impl mlua::FromLua for Num64 {
    fn from_lua(v: Value, _: &Lua) -> LuaResult<Self> {
        to_num64(&v, "argument").map(Self)
    }
}

impl mlua::FromLua for ONum {
    fn from_lua(v: Value, _: &Lua) -> LuaResult<Self> {
        if v.is_nil() { Ok(Self(None)) } else { to_num(&v, "argument").map(|n| Self(Some(n))) }
    }
}

/// Range check with a message that says what is allowed (what = camera.fov).
pub(crate) fn in_range(v: f32, lo: f32, hi: f32, what: &str, unit: &str) -> LuaResult<f32> {
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(rt(format!("{what}: must be between {lo} and {hi}{unit}, got {v}"))) }
}

/// Must be strictly positive (sizes, radii, masses).
pub(crate) fn positive(v: f32, what: &str) -> LuaResult<f32> {
    if v > 0.0 { Ok(v) } else { Err(rt(format!("{what}: must be greater than 0, got {v}"))) }
}

/// An angle in radians up to `max` (π for a cone or a limit, 2π for a full turn). Angles in code are radians, as in
/// Godot; only `camera.fov` and a spot light's `angle` are degrees. A value far above `max` is almost always degrees
/// given by mistake, so the error says how to convert.
pub(crate) fn radians(v: f32, max: f32, what: &str) -> LuaResult<f32> {
    if !(0.0..=max + 1e-4).contains(&v) {
        let hint = if v > max { format!(" (angles are radians: for {v} degrees write math.rad({v}))") } else { String::new() };
        return Err(rt(format!("{what}: must be 0 .. {max:.4} radians, got {v}{hint}")));
    }
    Ok(v)
}

/// A whole number in `lo..=hi`: an error says the range instead of quietly using its nearest end.
pub(crate) fn whole_in_range(v: u32, lo: u32, hi: u32, what: &str) -> LuaResult<u32> {
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(rt(format!("{what}: must be {lo} .. {hi}, got {v}"))) }
}

/// Must be zero or more.
pub(crate) fn non_negative(v: f32, what: &str) -> LuaResult<f32> {
    if v >= 0.0 { Ok(v) } else { Err(rt(format!("{what}: must be 0 or more, got {v}"))) }
}

/// Checks every component of a vector.
pub(crate) fn finite_vec(v: Vec3, what: &str) -> LuaResult<Vec3> {
    for (c, x) in ["x", "y", "z"].iter().zip(v.to_array()) {
        if !x.is_finite() {
            return Err(not_finite(&format!("{what}.{c}"), x as f64));
        }
    }
    Ok(v)
}

pub(crate) fn to_bool(v: &Value, what: &str) -> LuaResult<bool> {
    match v {
        Value::Boolean(b) => Ok(*b),
        Value::Nil => Ok(false),
        _ => Err(rt(format!("{what}: expected true/false, got {}", v.type_name()))),
    }
}

pub(crate) fn to_str(v: &Value, what: &str) -> LuaResult<String> {
    match v {
        Value::String(s) => Ok(s.to_string_lossy()),
        _ => Err(rt(format!("{what}: expected a string, got {}", v.type_name()))),
    }
}

/// A 2D point: a vector (its x and y) or a `{ x, y }` / `{ 1, 2 }` table.
pub(crate) fn to_vec2(v: &Value, what: &str) -> LuaResult<Vec2> {
    match v {
        Value::Vector(v) => Ok(finite_vec(Vec3::new(v.x(), v.y(), 0.0), what)?.truncate()),
        Value::Table(t) => {
            let get = |a: &str, i: i64| -> LuaResult<f32> {
                let v: Value = t.get(a)?;
                let v = if v.is_nil() { t.get(i)? } else { v };
                if v.is_nil() { Ok(0.0) } else { to_num(&v, what) }
            };
            Ok(Vec2::new(get("x", 1)?, get("y", 2)?))
        }
        _ => Err(rt(format!("{what}: expected a 2D point like vec3(x, y) or {{ x, y }}, got {}", v.type_name()))),
    }
}

pub(crate) fn to_vec3(v: &Value, what: &str) -> LuaResult<Vec3> {
    match v {
        Value::Vector(v) => finite_vec(Vec3::new(v.x(), v.y(), v.z()), what),
        Value::Table(t) => {
            let get = |a: &str, i: i64| -> LuaResult<f32> {
                let v: Value = t.get(a)?;
                let v = if v.is_nil() { t.get(i)? } else { v };
                if v.is_nil() { Ok(0.0) } else { to_num(&v, what) }
            };
            Ok(Vec3::new(get("x", 1)?, get("y", 2)?, get("z", 3)?))
        }
        _ => Err(rt(format!("{what}: expected a vector like vec3(1, 2, 3), got {}", v.type_name()))),
    }
}

/// Scale: a number (uniform) or a vector.
pub(crate) fn to_scale(v: &Value, what: &str) -> LuaResult<Vec3> {
    match v {
        Value::Number(_) | Value::Integer(_) => Ok(Vec3::splat(to_num(v, what)?)),
        _ => to_vec3(v, what),
    }
}

/// A world-space point: a vector or an object (its world position).
pub(crate) fn to_point(w: &World, v: &Value, what: &str) -> LuaResult<Vec3> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        if !w.scene.contains(o.0) {
            return Err(dead());
        }
        return Ok(w.scene.world_position(o.0));
    }
    to_vec3(v, what)
}

fn color_names() -> String {
    Color::NAMED.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

/// Accepts Color, 0xff8800, "#ff8800", "red", vec3(r, g, b) or {r, g, b, a}.
pub(crate) fn to_color(v: &Value, what: &str) -> LuaResult<Color> {
    match v {
        Value::UserData(ud) => {
            if let Ok(c) = ud.borrow::<LuaColor>() {
                return Ok(c.0);
            }
            if let Ok(m) = ud.borrow::<LuaMaterial>() {
                return Ok(m.0.color);
            }
            Err(rt(format!("{what}: expected a color")))
        }
        Value::Number(_) | Value::Integer(_) => {
            // 0xRRGGBB only: 0xAARRGGBB (other engines' order) would quietly lose its alpha and shift its colors.
            let n = to_num64(v, what)?;
            if !(0.0..=f64::from(0xFF_FFFFu32)).contains(&n) || n.fract() != 0.0 {
                return Err(rt(format!(
                    "{what}: a color number is 0xRRGGBB (0 .. 0xFFFFFF), got {n}; with alpha use \"#rrggbbaa\" or Color(r, g, b, a)"
                )));
            }
            Ok(Color::hex(n as u32))
        }
        Value::String(s) => {
            let s = s.to_string_lossy();
            Color::parse(&s)
                .ok_or_else(|| rt(format!("{what}: unknown color '{s}' (use \"#rrggbb\", 0xrrggbb or a name: {})", color_names())))
        }
        Value::Vector(c) => {
            let c = finite_vec(Vec3::new(c.x(), c.y(), c.z()), what)?;
            Ok(Color::rgb(c.x, c.y, c.z))
        }
        Value::Table(t) => {
            // Anything else in it is not a color: a table of properties in the wrong place would be black.
            let mut any = false;
            for pair in t.pairs::<Value, Value>() {
                let (k, _) = pair?;
                any = true;
                let ok = match &k {
                    Value::String(s) => matches!(s.to_string_lossy().as_str(), "r" | "g" | "b" | "a"),
                    Value::Integer(i) => (1..=4).contains(i),
                    Value::Number(n) => [1.0, 2.0, 3.0, 4.0].contains(n),
                    _ => false,
                };
                if !ok {
                    return Err(rt(format!("{what}: expected a color, got a table with the key '{}'", k.to_string()?)));
                }
            }
            if !any {
                return Err(rt(format!("{what}: expected a color, got an empty table")));
            }
            let get = |a: &str, i: i64, d: f32| -> LuaResult<f32> {
                let v: Value = t.get(a)?;
                let v = if v.is_nil() { t.get(i)? } else { v };
                if v.is_nil() { Ok(d) } else { to_num(&v, what) }
            };
            Ok(Color::rgba(get("r", 1, 0.0)?, get("g", 2, 0.0)?, get("b", 3, 0.0)?, get("a", 4, 1.0)?))
        }
        _ => Err(rt(format!("{what}: expected a color like \"#ff8800\" or \"red\", got {}", v.type_name()))),
    }
}

/// Accepts Material, Texture or anything [`to_color`] accepts. `nil` = white.
pub(crate) fn to_material(v: &Value, what: &str) -> LuaResult<Material> {
    match v {
        Value::Nil => Ok(Material::default()),
        Value::UserData(ud) => {
            if let Ok(m) = ud.borrow::<LuaMaterial>() {
                return Ok(m.0);
            }
            if let Ok(t) = ud.borrow::<LuaTexture>() {
                return Ok(Material::textured(t.0));
            }
            Ok(Material::color(to_color(v, what)?))
        }
        _ => Ok(Material::color(to_color(v, what)?)),
    }
}

pub(crate) fn to_filter(v: &Value, what: &str) -> LuaResult<TextureFilter> {
    match to_str(v, what)?.to_ascii_lowercase().as_str() {
        "nearest" | "pixel" => Ok(TextureFilter::Nearest),
        "linear" | "smooth" => Ok(TextureFilter::Linear),
        other => Err(rt(format!("{what}: unknown filter '{other}' (use \"nearest\" or \"linear\")"))),
    }
}

pub(crate) fn to_billboard(v: &Value, what: &str) -> LuaResult<spark_core::material::Billboard> {
    if matches!(v, Value::Nil | Value::Boolean(false)) {
        return Ok(spark_core::material::Billboard::None);
    }
    let name = to_str(v, what)?;
    spark_core::material::Billboard::parse(&name)
        .ok_or_else(|| rt(format!("{what}: unknown '{name}' (use \"full\", \"upright\" or \"none\")")))
}

/// A texture offset: a `vec3` whose x and y count.
pub(crate) fn to_offset(v: &Value, what: &str) -> LuaResult<(f32, f32)> {
    let o = to_vec3(v, what)?;
    Ok((o.x, o.y))
}

/// Quaternion -> (pitch, yaw, roll) radians.
pub(crate) fn euler(q: Quat) -> Vec3 {
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    Vec3::new(x, y, z)
}

pub(crate) fn from_euler(v: Vec3) -> Quat {
    Quat::from_euler(EulerRot::YXZ, v.y, v.x, v.z)
}

/// Safely borrows a `RefCell<T>` mutably inside a Luau binding, returning a clean `mlua::Error`
/// (`SPK-1000`) instead of panicking with `BorrowMutError` on re-entrant callbacks.
#[inline]
pub(crate) fn try_mut<'a, T>(cell: &'a std::cell::RefCell<T>, what: &str) -> LuaResult<std::cell::RefMut<'a, T>> {
    cell.try_borrow_mut().map_err(|_| rt(format!("SPK-1000: {what} is already mutably borrowed (re-entrant Luau callback)")))
}

/// Extra solver passes of a body: a whole number from 0 to 64.
/// Render layers: one number or a list of numbers, 1 to 20. The result has one bit per layer.
pub(crate) fn to_layers(v: &Value, what: &str) -> LuaResult<u32> {
    let one = |v: &Value| -> LuaResult<u32> {
        let max = spark_core::material::MAX_RENDER_LAYERS;
        let n = to_num64(v, what)?;
        if n.fract() != 0.0 || !(1.0..=f64::from(max)).contains(&n) {
            return Err(rt(format!("{what}: a render layer is a whole number from 1 to {max}, got {n}")));
        }
        Ok(1 << (n as u32 - 1))
    };
    match v {
        Value::Table(t) => t.sequence_values::<Value>().try_fold(0, |mask, v| Ok(mask | one(&v?)?)),
        v => one(v),
    }
}

/// The list form of [`to_layers`].
pub(crate) fn layers_table(lua: &Lua, mask: u32) -> LuaResult<Value> {
    lua.create_sequence_from((0..spark_core::material::MAX_RENDER_LAYERS).filter(|b| mask & (1 << b) != 0).map(|b| b + 1)).map(Value::Table)
}

pub(crate) fn to_iterations(v: &Value, what: &str) -> LuaResult<u32> {
    let n = to_num(v, what)?;
    if n.fract() != 0.0 || !(0.0..=64.0).contains(&n) {
        return Err(rt(format!("{what}: expected a whole number from 0 to 64, got {n}")));
    }
    Ok(n as u32)
}
