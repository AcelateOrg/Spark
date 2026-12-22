//! Values a script computes with: `vec2` and `Vec2`, `Quat`, `Curve`, `Gradient` and `Noise`.
//!
//! ```lua
//! local recoil = Curve.new({ { 0, 0 }, { 0.05, 1 }, { 0.4, 0 } })
//! local hills = Noise.new({ frequency = 0.004, octaves = 5, fractal = "ridged" })
//! object.quat = Quat.look(target.position - object.position)
//! ```

use mlua::{FromLua, IntoLuaMulti, Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value, Vector};
use spark_core::curve::{ColorStop, Curve, CurveKey, Ease, gradient};
use spark_core::noise::{CellValue, Fractal, MAX_OCTAVES, Noise, NoiseKind};
use spark_core::{Color, ImageData, Quat, Vec2, Vec3, look_rotation};
use spark_reflect::ReflectEnum;

use crate::convert::*;
use crate::types::{LuaColor, LuaTexture};

/// Most values one `grid` or `texture` makes.
const MAX_CELLS: usize = 4096 * 4096;

fn named<T: ReflectEnum>(v: &Value, what: &str) -> LuaResult<T> {
    T::from_value(&spark_reflect::Value::Str(to_str(v, what)?)).map_err(|e| rt(format!("{what}: {e}")))
}

fn missing(what: &str, fields: &str, key: &Value) -> mlua::Error {
    rt(format!("{what} has no field '{}' (it has: {fields})", key.to_string().unwrap_or_default()))
}

// ---- turns ---------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct LuaQuat(pub Quat);

const QUAT_FIELDS: &str = "x, y, z, w, forward, right, up, euler, inverse, slerp, angle_to, axis_angle";

/// A turn: a Quat, or Euler angles in radians.
pub(crate) fn to_quat(v: &Value, what: &str) -> LuaResult<Quat> {
    match v {
        Value::UserData(ud) => match ud.borrow::<LuaQuat>() {
            Ok(q) => Ok(q.0),
            Err(_) => Err(rt(format!("{what}: expected a Quat or vec3(pitch, yaw, roll) in radians"))),
        },
        v => Ok(from_euler(to_vec3(v, what)?)),
    }
}

/// The two ends when either is a Quat.
pub(crate) fn lerp_quats(a: &Value, b: &Value, t: f32) -> Option<LuaResult<LuaQuat>> {
    let is = |v: &Value| matches!(v, Value::UserData(u) if u.is::<LuaQuat>());
    (is(a) || is(b)).then(|| Ok(LuaQuat(to_quat(a, "lerp")?.slerp(to_quat(b, "lerp")?, t).normalize())))
}

impl UserData for LuaQuat {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("x", |_, q| Ok(q.0.x));
        f.add_field_method_get("y", |_, q| Ok(q.0.y));
        f.add_field_method_get("z", |_, q| Ok(q.0.z));
        f.add_field_method_get("w", |_, q| Ok(q.0.w));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("forward", |_, q, ()| Ok(vv(q.0 * Vec3::NEG_Z)));
        m.add_method("right", |_, q, ()| Ok(vv(q.0 * Vec3::X)));
        m.add_method("up", |_, q, ()| Ok(vv(q.0 * Vec3::Y)));
        m.add_method("euler", |_, q, ()| Ok(vv(euler(q.0))));
        m.add_method("inverse", |_, q, ()| Ok(LuaQuat(q.0.inverse())));
        m.add_method("slerp", |_, q, (to, Num(t)): (Value, Num)| Ok(LuaQuat(q.0.slerp(to_quat(&to, "Quat:slerp")?, t).normalize())));
        m.add_method("angle_to", |_, q, to: Value| Ok(q.0.angle_between(to_quat(&to, "Quat:angle_to")?)));
        m.add_method("axis_angle", |_, q, ()| {
            let (axis, angle) = q.0.to_axis_angle();
            Ok((vv(axis), angle))
        });
        m.add_method("towards", |_, q, (to, Num(step)): (Value, Num)| {
            Ok(LuaQuat(q.0.rotate_towards(to_quat(&to, "Quat:towards")?, step.max(0.0)).normalize()))
        });
        m.add_meta_method(MetaMethod::Mul, |lua, q, other: Value| match &other {
            Value::Vector(v) => (Value::Vector(vv(q.0 * Vec3::new(v.x(), v.y(), v.z())))).into_lua_multi(lua),
            Value::UserData(ud) if ud.is::<LuaQuat>() => LuaQuat((q.0 * ud.borrow::<LuaQuat>()?.0).normalize()).into_lua_multi(lua),
            v => Err(rt(format!("a Quat multiplies a vector or another Quat, not a {}", v.type_name()))),
        });
        m.add_meta_method(MetaMethod::Eq, |_, q, other: Value| {
            Ok(matches!(&other, Value::UserData(ud) if ud.borrow::<LuaQuat>().is_ok_and(|o| o.0 == q.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |_, q, ()| Ok(format!("Quat({}, {}, {}, {})", q.0.x, q.0.y, q.0.z, q.0.w)));
        m.add_meta_method(MetaMethod::Index, |_, _, key: Value| Err::<Value, _>(missing("a Quat", QUAT_FIELDS, &key)));
    }
}

fn install_quat(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("identity", LuaQuat(Quat::IDENTITY))?;
    t.set(
        "new",
        lua.create_function(|_, (Num(x), Num(y), Num(z), Num(w)): (Num, Num, Num, Num)| {
            let q = Quat::from_xyzw(x, y, z, w);
            if q.length_squared() < 1e-12 {
                return Err(rt("Quat.new: all four numbers are 0, which is no rotation"));
            }
            Ok(LuaQuat(q.normalize()))
        })?,
    )?;
    t.set(
        "euler",
        lua.create_function(|_, (a, ONum(y), ONum(z)): (Value, ONum, ONum)| {
            let v = match &a {
                Value::Number(_) | Value::Integer(_) => Vec3::new(to_num(&a, "Quat.euler: pitch")?, y.unwrap_or(0.0), z.unwrap_or(0.0)),
                v => to_vec3(v, "Quat.euler")?,
            };
            Ok(LuaQuat(from_euler(v)))
        })?,
    )?;
    t.set(
        "axis_angle",
        lua.create_function(|_, (axis, Num(angle)): (Value, Num)| {
            let axis = to_vec3(&axis, "Quat.axis_angle: axis")?
                .try_normalize()
                .ok_or_else(|| rt("Quat.axis_angle: the axis has no length, so it has no direction"))?;
            Ok(LuaQuat(Quat::from_axis_angle(axis, angle)))
        })?,
    )?;
    t.set(
        "look",
        lua.create_function(|_, (forward, up): (Value, Value)| {
            let forward = to_vec3(&forward, "Quat.look: direction")?;
            if up.is_nil() {
                return Ok(LuaQuat(look_rotation(forward)));
            }
            let up = to_vec3(&up, "Quat.look: up")?;
            let (Some(back), Some(right)) = ((-forward).try_normalize(), up.cross(-forward).try_normalize()) else {
                return Ok(LuaQuat(look_rotation(forward)));
            };
            Ok(LuaQuat(Quat::from_mat3(&spark_core::Mat3::from_cols(right, back.cross(right), back)).normalize()))
        })?,
    )?;
    t.set(
        "between",
        lua.create_function(|_, (a, b): (Value, Value)| {
            let dir = |v: &Value, what: &str| {
                to_vec3(v, what)?.try_normalize().ok_or_else(|| rt(format!("{what} has no length, so it has no direction")))
            };
            Ok(LuaQuat(Quat::from_rotation_arc(dir(&a, "Quat.between: from")?, dir(&b, "Quat.between: to")?)))
        })?,
    )?;
    g.set("Quat", t)
}

// ---- the plane -----------------------------------------------------------------------------

fn flat(v: Vec2) -> Vector {
    Vector::new(v.x, v.y, 0.0)
}

fn install_vec2(lua: &Lua, g: &Table) -> LuaResult<()> {
    g.set(
        "vec2",
        lua.create_function(|_, (ONum(x), ONum(y)): (ONum, ONum)| {
            // One number fills both, as in vec3.
            Ok(Vector::new(x.unwrap_or(0.0), y.or(x).unwrap_or(0.0), 0.0))
        })?,
    )?;
    let t = lua.create_table()?;
    t.set(
        "from_angle",
        lua.create_function(|_, (Num(angle), ONum(length)): (Num, ONum)| Ok(flat(Vec2::from_angle(angle) * length.unwrap_or(1.0))))?,
    )?;
    t.set(
        "angle",
        lua.create_function(|_, v: Value| {
            let v = to_vec2(&v, "Vec2.angle")?;
            Ok(v.y.atan2(v.x))
        })?,
    )?;
    t.set(
        "angle_between",
        lua.create_function(|_, (a, b): (Value, Value)| {
            let (a, b) = (to_vec2(&a, "Vec2.angle_between")?, to_vec2(&b, "Vec2.angle_between")?);
            Ok(a.perp_dot(b).atan2(a.dot(b)))
        })?,
    )?;
    t.set(
        "rotate",
        lua.create_function(|_, (v, Num(angle)): (Value, Num)| Ok(flat(Vec2::from_angle(angle).rotate(to_vec2(&v, "Vec2.rotate")?))))?,
    )?;
    t.set("perpendicular", lua.create_function(|_, v: Value| Ok(flat(to_vec2(&v, "Vec2.perpendicular")?.perp())))?)?;
    t.set("cross", lua.create_function(|_, (a, b): (Value, Value)| Ok(to_vec2(&a, "Vec2.cross")?.perp_dot(to_vec2(&b, "Vec2.cross")?)))?)?;
    g.set("Vec2", t)
}

// ---- curves and gradients ------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct LuaCurve(pub Curve);

/// The points of a curve as every list of points in the API is written.
fn curve_points(lua: &Lua, curve: &Curve) -> LuaResult<Table> {
    let rows = curve.keys().iter().map(|k| {
        let mut row = vec![k.time, k.value];
        row.extend(k.slopes.into_iter().flatten());
        row
    });
    lua.create_sequence_from(rows)
}

fn to_curve(points: &Table, ease: Ease, what: &str) -> LuaResult<Curve> {
    let mut keys = Vec::new();
    for (i, point) in points.clone().sequence_values::<Value>().enumerate() {
        let what = format!("{what}: point {}", i + 1);
        let Value::Table(p) = point? else {
            return Err(rt(format!("{what}: expected {{ time, value }}")));
        };
        let n = |i: i64| to_num(&p.get::<Value>(i)?, &what);
        let slopes = match p.raw_len() {
            2 => None,
            4 => Some([n(3)?, n(4)?]),
            len => {
                return Err(rt(format!("{what}: expected {{ time, value }} or {{ time, value, slope_in, slope_out }}, got {len} numbers")));
            }
        };
        keys.push(CurveKey { time: n(1)?, value: n(2)?, slopes });
    }
    if keys.is_empty() {
        return Err(rt(format!("{what}: a curve needs at least one point, like {{ {{ 0, 0 }}, {{ 1, 1 }} }}")));
    }
    Ok(Curve::new(keys, ease))
}

impl UserData for LuaCurve {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("points", |lua, this| curve_points(lua, &this.0));
        f.add_field_method_get("ease", |_, this| Ok(this.0.ease.variant_name()));
        f.add_field_method_get("first", |_, this| Ok(this.0.span().0));
        f.add_field_method_get("last", |_, this| Ok(this.0.span().1));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("at", |_, this, Num(time): Num| Ok(this.0.at(time)));
        m.add_meta_method(MetaMethod::Call, |_, this, Num(time): Num| Ok(this.0.at(time)));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Curve({} points)", this.0.keys().len())));
        m.add_meta_method(MetaMethod::Index, |_, _, key: Value| Err::<Value, _>(missing("a Curve", "at, points, ease, first, last", &key)));
    }
}

#[derive(Clone)]
pub(crate) struct LuaGradient(pub Vec<ColorStop>);

impl LuaGradient {
    fn at(&self, place: f32) -> Color {
        gradient(&self.0, place).unwrap_or(Color::WHITE)
    }
}

/// `{ { 0, "red" }, { 1, "blue" } }`, or colors alone, which are spread evenly.
pub(crate) fn to_stops(v: &Value, what: &str) -> LuaResult<Vec<ColorStop>> {
    let list = match v {
        Value::UserData(ud) if ud.is::<LuaGradient>() => return Ok(ud.borrow::<LuaGradient>()?.0.clone()),
        Value::Table(t) => t,
        v => return Err(rt(format!("{what}: expected a list of colors, got {}", v.type_name()))),
    };
    let count = list.raw_len();
    let mut stops = Vec::with_capacity(count);
    for (i, item) in list.clone().sequence_values::<Value>().enumerate() {
        let (item, what) = (item?, format!("{what}: color {}", i + 1));
        let pair = match &item {
            Value::Table(t) if t.raw_len() == 2 => Some((t.get::<Value>(1)?, t.get::<Value>(2)?)),
            _ => None,
        };
        stops.push(match pair {
            Some((at, color)) => ColorStop { at: in_range(to_num(&at, &what)?, 0.0, 1.0, &what, "")?, color: to_color(&color, &what)? },
            None => ColorStop { at: i as f32 / (count.max(2) - 1) as f32, color: to_color(&item, &what)? },
        });
    }
    if stops.is_empty() {
        return Err(rt(format!("{what}: a gradient needs at least one color")));
    }
    stops.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(stops)
}

impl UserData for LuaGradient {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("stops", |lua, this| {
            let out = lua.create_table()?;
            for stop in &this.0 {
                let row = lua.create_table()?;
                row.push(stop.at)?;
                row.push(LuaColor(stop.color))?;
                out.push(row)?;
            }
            Ok(out)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("at", |_, this, Num(place): Num| Ok(LuaColor(this.at(place))));
        m.add_method("texture", |lua, this, (ONum(width), ONum(height)): (ONum, ONum)| {
            let width = in_range(width.unwrap_or(256.0), 1.0, 4096.0, "Gradient:texture: width", " pixels")? as u32;
            let height = in_range(height.unwrap_or(1.0), 1.0, 4096.0, "Gradient:texture: height", " pixels")? as u32;
            let row: Vec<u8> = (0..width).flat_map(|x| this.at(x as f32 / (width.max(2) - 1) as f32).to_rgba8()).collect();
            let image = ImageData { width, height, pixels: row.repeat(height as usize) };
            with(lua, |w| Ok(LuaTexture(w.assets.add_texture(image))))
        });
        m.add_meta_method(MetaMethod::Call, |_, this, Num(place): Num| Ok(LuaColor(this.at(place))));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Gradient({} colors)", this.0.len())));
        m.add_meta_method(MetaMethod::Index, |_, _, key: Value| Err::<Value, _>(missing("a Gradient", "at, texture, stops", &key)));
    }
}

/// A curve or a gradient as the plain list components take.
pub(crate) fn plain_list(lua_value: &mlua::AnyUserData) -> Option<spark_reflect::Value> {
    use spark_reflect::{ReflectField, Value as Prop};
    if let Ok(curve) = lua_value.borrow::<LuaCurve>() {
        return Some(curve.0.to_val());
    }
    let stops = lua_value.borrow::<LuaGradient>().ok()?;
    let row = |s: &ColorStop| Prop::Map(vec![("at".into(), s.at.to_val()), ("color".into(), s.color.to_val())]);
    Some(Prop::List(stops.0.iter().map(row).collect()))
}

// ---- noise ---------------------------------------------------------------------------------

struct LuaNoise(Noise);

const NOISE_KEYS: &str = "kind, seed, frequency, fractal, octaves, lacunarity, gain, warp, warp_frequency, cell, jitter";

fn new_noise(spec: Option<Table>) -> LuaResult<LuaNoise> {
    let mut n = Noise::default();
    for pair in spec.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (key, v) = pair?;
        let what = format!("Noise.new: {key}");
        match key.as_str() {
            "kind" => n.kind = named::<NoiseKind>(&v, &what)?,
            "fractal" => n.fractal = named::<Fractal>(&v, &what)?,
            "cell" => n.cell = named::<CellValue>(&v, &what)?,
            "seed" => {
                let seed = to_num64(&v, &what)?;
                if seed.fract() != 0.0 || seed.abs() > 9.0e15 {
                    return Err(rt(format!("{what}: expected a whole number, got {seed}")));
                }
                // Every whole number is a seed of its own.
                let seed = seed as i64;
                n.seed = (seed ^ (seed >> 32)) as i32;
            }
            "frequency" => n.frequency = positive(to_num(&v, &what)?, &what)?,
            "octaves" => {
                let count = to_num(&v, &what)?;
                if count.fract() != 0.0 {
                    return Err(rt(format!("{what}: expected a whole number, got {count}")));
                }
                n.octaves = in_range(count, 1.0, MAX_OCTAVES as f32, &what, "")? as u32;
            }
            "lacunarity" => n.lacunarity = in_range(to_num(&v, &what)?, 1.0, 8.0, &what, "")?,
            "gain" => n.gain = in_range(to_num(&v, &what)?, 0.0, 1.0, &what, "")?,
            "warp" => n.warp = to_num(&v, &what)?,
            "warp_frequency" => n.warp_frequency = positive(to_num(&v, &what)?, &what)?,
            "jitter" => n.jitter = in_range(to_num(&v, &what)?, 0.0, 1.0, &what, "")?,
            k => return Err(rt(format!("Noise.new: unknown option '{k}' (allowed: {NOISE_KEYS})"))),
        }
    }
    Ok(LuaNoise(n))
}

/// `(x, y)`, `(x, y, z)` or `(vector)`.
fn sample(noise: &Noise, args: MultiValue, lua: &Lua) -> LuaResult<f32> {
    let mut args = args.into_iter();
    let first = args.next().unwrap_or(Value::Nil);
    if let Value::Vector(v) = first {
        return Ok(noise.at3(v.x().into(), v.y().into(), v.z().into()));
    }
    let Num64(x) = Num64::from_lua(first, lua)?;
    let Num64(y) = Num64::from_lua(args.next().unwrap_or(Value::Integer(0)), lua)?;
    match args.next() {
        None | Some(Value::Nil) => Ok(noise.at2(x, y)),
        Some(z) => Ok(noise.at3(x, y, Num64::from_lua(z, lua)?.0)),
    }
}

fn cells(width: u32, height: u32, what: &str) -> LuaResult<(usize, usize)> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_CELLS {
        return Err(rt(format!("{what}: the size must be 1 x 1 to 4096 x 4096 values, got {w} x {h}")));
    }
    Ok((w, h))
}

impl UserData for LuaNoise {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("at", |lua, this, args: MultiValue| sample(&this.0, args, lua));
        m.add_meta_method(MetaMethod::Call, |lua, this, args: MultiValue| sample(&this.0, args, lua));
        m.add_method("grid", |lua, this, (Num64(x), Num64(y), width, height, step): (Num64, Num64, u32, u32, Option<Num64>)| {
            let (w, h) = cells(width, height, "Noise:grid")?;
            lua.create_sequence_from(this.0.grid(x, y, w, h, step.map_or(1.0, |s| s.0)))
        });
        m.add_method("texture", |lua, this, (width, height, opts): (u32, Option<u32>, Option<Table>)| {
            let (w, h) = cells(width, height.unwrap_or(width), "Noise:texture")?;
            let (mut stops, mut seamless, mut step) = (None, false, 1.0);
            for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (key, v) = pair?;
                let what = format!("Noise:texture: {key}");
                match key.as_str() {
                    "gradient" => stops = Some(to_stops(&v, &what)?),
                    "seamless" => seamless = to_bool(&v, &what)?,
                    "step" => step = f64::from(positive(to_num(&v, &what)?, &what)?),
                    k => return Err(rt(format!("Noise:texture: unknown option '{k}' (allowed: gradient, seamless, step)"))),
                }
            }
            let values = if seamless { this.0.seamless(w, h, step) } else { this.0.grid(0.0, 0.0, w, h, step) };
            let shade = |v: f32| match &stops {
                Some(stops) => gradient(stops, v * 0.5 + 0.5).unwrap_or(Color::WHITE).to_rgba8(),
                None => {
                    let v = ((v * 0.5 + 0.5) * 255.0).round() as u8;
                    [v, v, v, 255]
                }
            };
            let image = ImageData { width: w as u32, height: h as u32, pixels: values.into_iter().flat_map(shade).collect() };
            with(lua, |world| Ok(LuaTexture(world.assets.add_texture(image))))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("Noise({}, seed {})", this.0.kind.variant_name(), this.0.seed)));
        m.add_meta_method(MetaMethod::Index, |_, _, key: Value| Err::<Value, _>(missing("Noise", "at, grid, texture", &key)));
    }
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    crate::data::install(lua, g)?;
    install_vec2(lua, g)?;
    install_quat(lua, g)?;
    let curve = lua.create_table()?;
    curve.set(
        "new",
        lua.create_function(|_, (points, ease): (Table, Value)| {
            let ease = if ease.is_nil() { Ease::default() } else { named(&ease, "Curve.new: ease")? };
            Ok(LuaCurve(to_curve(&points, ease, "Curve.new")?))
        })?,
    )?;
    g.set("Curve", curve)?;
    let gradient = lua.create_table()?;
    gradient.set("new", lua.create_function(|_, stops: Value| Ok(LuaGradient(to_stops(&stops, "Gradient.new")?)))?)?;
    g.set("Gradient", gradient)?;
    let noise = lua.create_table()?;
    noise.set("new", lua.create_function(|_, spec: Option<Table>| new_noise(spec))?)?;
    g.set("Noise", noise)
}
