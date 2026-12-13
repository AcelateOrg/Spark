//! `cloth.attach(obj, { ... })`: a deterministic Verlet cloth drawn as an object's mesh.
//!
//! The simulation lives on the object (`spark_core::cloth::Cloth`) and is stepped in the fixed simulation phase. This
//! module parses the spec, builds the rest-pose mesh, and exposes the live handle: `wind` and `gust` are writable,
//! `particles` is read-only, and `pin` / `reset` / `detach` steer it. Every rejection is a plain Lua error.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::cloth::{Cloth, ClothCollider, DEFAULT_COLLIDER_RADIUS, MAX_GRID, MIN_GRID};
use spark_core::{ObjectId, Vec3, World};

use crate::convert::*;
use crate::names;
use crate::types::Obj;

/// Every key `cloth.attach` accepts.
const CLOTH_KEYS: &[&str] =
    &["width", "height", "columns", "rows", "pin", "stiffness", "damping", "wind", "gust", "gravity_scale", "colliders"];

/// Which particles the `pin` key pins.
#[derive(Clone, Debug)]
enum Pins {
    None,
    Top,
    Left,
    List(Vec<(u32, u32)>),
}

/// What `attach` parsed, before the world builds the cloth.
struct Spec {
    width: f32,
    height: f32,
    columns: u32,
    rows: u32,
    stiffness: f32,
    damping: f32,
    wind: Vec3,
    gust: f32,
    gravity_scale: f32,
    pins: Pins,
    colliders: Vec<ColliderSpec>,
}

enum ColliderSpec {
    Object(ObjectId),
    Sphere(Vec3, f32),
}

fn object(v: &Value, what: &str) -> LuaResult<ObjectId> {
    if let Value::UserData(ud) = v
        && let Ok(o) = ud.borrow::<Obj>()
    {
        return Ok(o.0);
    }
    Err(rt(format!("{what}: expected an object, got {}", v.type_name())))
}

fn stale() -> mlua::Error {
    rt("cloth is detached (call cloth.attach again)")
}

fn whole(v: &Value, what: &str, lo: u32, hi: u32) -> LuaResult<u32> {
    let n = to_num(v, what)?;
    if n.fract() != 0.0 {
        return Err(rt(format!("{what}: expected a whole number, got {n}")));
    }
    whole_in_range(n as u32, lo, hi, what)
}

fn pins(v: &Value, what: &str) -> LuaResult<Pins> {
    match v {
        Value::String(s) if s == "top" => Ok(Pins::Top),
        Value::String(s) if s == "left" => Ok(Pins::Left),
        Value::String(s) => {
            Err(rt(format!("{what}: expected \"top\", \"left\" or a list of {{ col, row }} tables, got \"{}\"", s.to_string_lossy())))
        }
        Value::Table(t) => {
            let len = t.raw_len();
            let mut out = Vec::with_capacity(len);
            for pair in t.pairs::<Value, Value>() {
                let (key, value) = pair?;
                let Value::Integer(index) = key else {
                    return Err(rt(format!("{what}: expected a dense array of {{ col, row }} tables starting at index 1")));
                };
                if index < 1 || index as usize > len {
                    return Err(rt(format!("{what}: expected a dense array of {{ col, row }} tables starting at index 1")));
                }
                let Value::Table(point) = value else {
                    return Err(rt(format!("{what}: expected {{ col, row }} tables, got {}", value.type_name())));
                };
                let at = format!("{what}[{index}]");
                let col = whole(&point.get::<Value>("col")?, &format!("{at}.col"), 0, MAX_GRID - 1)?;
                let row = whole(&point.get::<Value>("row")?, &format!("{at}.row"), 0, MAX_GRID - 1)?;
                out.push((col, row));
            }
            Ok(Pins::List(out))
        }
        other => Err(rt(format!("{what}: expected \"top\", \"left\" or a list of {{ col, row }} tables, got {}", other.type_name()))),
    }
}

fn colliders(v: &Value, what: &str) -> LuaResult<Vec<ColliderSpec>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("{what}: expected a dense array of colliders starting at index 1")));
    };
    let len = t.raw_len();
    let mut out = Vec::with_capacity(len);
    for pair in t.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::Integer(index) = key else {
            return Err(rt(format!("{what}: expected a dense array of colliders starting at index 1")));
        };
        if index < 1 || index as usize > len {
            return Err(rt(format!("{what}: expected a dense array of colliders starting at index 1")));
        }
        let at = format!("{what}[{index}]");
        match value {
            Value::UserData(_) => out.push(ColliderSpec::Object(object(&value, &at)?)),
            Value::Table(c) => {
                let center = to_vec3(&c.get::<Value>("center")?, &format!("{at}.center"))?;
                let radius = positive(to_num(&c.get::<Value>("radius")?, &format!("{at}.radius"))?, &format!("{at}.radius"))?;
                out.push(ColliderSpec::Sphere(center, radius));
            }
            other => {
                return Err(rt(format!("{at}: expected an object or {{ center, radius }}, got {}", other.type_name())));
            }
        }
    }
    Ok(out)
}

fn parse(t: &Table, what: &str) -> LuaResult<Spec> {
    let mut spec = Spec {
        width: spark_core::cloth::DEFAULT_WIDTH,
        height: spark_core::cloth::DEFAULT_HEIGHT,
        columns: spark_core::cloth::DEFAULT_COLUMNS,
        rows: spark_core::cloth::DEFAULT_ROWS,
        stiffness: spark_core::cloth::DEFAULT_STIFFNESS,
        damping: spark_core::cloth::DEFAULT_DAMPING,
        wind: Vec3::ZERO,
        gust: spark_core::cloth::DEFAULT_GUST,
        gravity_scale: spark_core::cloth::DEFAULT_GRAVITY_SCALE,
        pins: Pins::None,
        colliders: Vec::new(),
    };
    for pair in t.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "width" => spec.width = positive(to_num(&value, &at)?, &at)?,
            "height" => spec.height = positive(to_num(&value, &at)?, &at)?,
            "columns" => spec.columns = whole(&value, &at, MIN_GRID, MAX_GRID)?,
            "rows" => spec.rows = whole(&value, &at, MIN_GRID, MAX_GRID)?,
            "pin" => spec.pins = pins(&value, &at)?,
            "stiffness" => spec.stiffness = in_range(to_num(&value, &at)?, 0.0, 1.0, &at, "")?,
            "damping" => spec.damping = in_range(to_num(&value, &at)?, 0.0, 1.0, &at, "")?,
            "wind" => spec.wind = to_vec3(&value, &at)?,
            "gust" => spec.gust = non_negative(to_num(&value, &at)?, &at)?,
            "gravity_scale" => spec.gravity_scale = to_num(&value, &at)?,
            "colliders" => spec.colliders = colliders(&value, &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    names::suggestion(&key, CLOTH_KEYS.iter().copied()),
                    CLOTH_KEYS.join(", ")
                )));
            }
        }
    }
    Ok(spec)
}

/// Radius of an object collider: half its largest scaled mesh dimension, or the default for an empty object.
fn object_radius(w: &World, id: ObjectId, at: &str) -> LuaResult<f32> {
    let o = w.scene.get(id).ok_or_else(|| rt(format!("{at}: the object was destroyed")))?;
    let size = (o.local_bounds().size() * o.transform.scale).abs();
    let radius = size.max_element() * 0.5;
    Ok(if radius.is_finite() && radius > 0.0 { radius } else { DEFAULT_COLLIDER_RADIUS })
}

/// `cloth.attach(obj, { ... })`: replaces the object's mesh with a simulated cloth and returns its handle.
/// `cloth.of(obj)`: the handle of the cloth an object already has (authored in a scene, added by a command, or
/// attached earlier).
fn of(lua: &Lua, obj: Value) -> LuaResult<LuaCloth> {
    let id = object(&obj, "cloth.of")?;
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        if o.cloth.is_none() {
            let name = if o.name.is_empty() { "object" } else { o.name.as_str() };
            return Err(rt(format!("cloth.of: '{name}' has no cloth; add one with cloth.attach(obj, {{ ... }}) or a [node.cloth] table")));
        }
        Ok(LuaCloth { id })
    })
}

fn attach(lua: &Lua, (obj, opts): (Value, Table)) -> LuaResult<LuaCloth> {
    let id = object(&obj, "cloth.attach")?;
    let spec = parse(&opts, "cloth.attach")?;
    with(lua, |w| {
        if !w.scene.contains(id) {
            return Err(dead());
        }
        let mut colliders = Vec::with_capacity(spec.colliders.len());
        for (i, collider) in spec.colliders.iter().enumerate() {
            let at = format!("cloth.attach.colliders[{}]", i + 1);
            colliders.push(match *collider {
                ColliderSpec::Object(object) => {
                    if !w.scene.contains(object) {
                        return Err(rt(format!("{at}: the object was destroyed")));
                    }
                    ClothCollider::Object { object, radius: object_radius(w, object, &at)? }
                }
                ColliderSpec::Sphere(center, radius) => ClothCollider::Sphere { center, radius },
            });
        }
        let mut cloth = Cloth::new(spec.width, spec.height, spec.columns, spec.rows);
        cloth.stiffness = spec.stiffness;
        cloth.damping = spec.damping;
        cloth.wind = spec.wind;
        cloth.gust = spec.gust;
        cloth.gravity_scale = spec.gravity_scale;
        cloth.colliders = colliders;
        match &spec.pins {
            Pins::None => {}
            Pins::Top => {
                for col in 0..cloth.columns {
                    cloth.set_pin(col, 0, true);
                }
            }
            Pins::Left => {
                for row in 0..cloth.rows {
                    cloth.set_pin(0, row, true);
                }
            }
            Pins::List(list) => {
                for &(col, row) in list {
                    if !cloth.set_pin(col, row, true) {
                        return Err(rt(format!("cloth.attach.pin: ({col}, {row}) is outside the {} x {} grid", cloth.columns, cloth.rows)));
                    }
                }
            }
        }
        spark_core::cloth::attach(w, id, cloth).map_err(rt)?;
        Ok(LuaCloth { id })
    })
}

/// Reads a field of a live cloth.
fn read<R>(lua: &Lua, id: ObjectId, f: impl FnOnce(&Cloth) -> R) -> LuaResult<R> {
    with(lua, |w| {
        let o = w.scene.get(id).ok_or_else(dead)?;
        let cloth = o.cloth.as_ref().ok_or_else(stale)?;
        Ok(f(cloth))
    })
}

/// Writes a field of a live cloth.
fn write(lua: &Lua, id: ObjectId, f: impl FnOnce(&mut Cloth)) -> LuaResult<()> {
    with(lua, |w| {
        let o = w.scene.get_mut(id).ok_or_else(dead)?;
        let cloth = o.cloth.as_mut().ok_or_else(stale)?;
        f(cloth);
        Ok(())
    })
}

/// Handle of a cloth. Fields read the object's component; writes are validated by the parser.
pub(crate) struct LuaCloth {
    id: ObjectId,
}

impl UserData for LuaCloth {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        // World-space wind in m/s; NaN / infinity are errors, not a silently frozen cloth.
        f.add_field_method_get("wind", |lua, this| read(lua, this.id, |c| vv(c.wind)));
        f.add_field_method_set("wind", |lua, this, v: Value| {
            let wind = to_vec3(&v, "cloth.wind")?;
            write(lua, this.id, |cloth| cloth.wind = wind)
        });
        // How much deterministic gust noise rides on `wind`; clamped to 0 or more.
        f.add_field_method_get("gust", |lua, this| read(lua, this.id, |c| c.gust));
        f.add_field_method_set("gust", |lua, this, Num(v): Num| write(lua, this.id, |cloth| cloth.gust = v.max(0.0)));
        // World-space particle positions, row-major. Read-only: the solver owns them.
        f.add_field_method_get("particles", |lua, this| {
            with(lua, |w| {
                let o = w.scene.get(this.id).ok_or_else(dead)?;
                let cloth = o.cloth.as_ref().ok_or_else(stale)?;
                let list = lua.create_table()?;
                for (i, particle) in cloth.particles().enumerate() {
                    list.set(i + 1, vv(particle))?;
                }
                Ok(list)
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // Two handles are the same cloth when they name the same object, so `cloth.of(o) == cloth.of(o)` holds.
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::UserDataRef<LuaCloth>| Ok(this.id == other.id));
        // `cloth:pin(col, row, on = true)`: true when the particle is on the grid.
        m.add_method("pin", |lua, this, (col, row, on): (i64, i64, Option<bool>)| {
            let (Ok(col), Ok(row)) = (u32::try_from(col), u32::try_from(row)) else {
                return Ok(false);
            };
            with(lua, |w| {
                let o = w.scene.get_mut(this.id).ok_or_else(dead)?;
                let cloth = o.cloth.as_mut().ok_or_else(stale)?;
                Ok(cloth.set_pin(col, row, on.unwrap_or(true)))
            })
        });
        // A target may be a bone object returned by model:find(name). The offset is local to it.
        m.add_method("pin_to", |lua, this, (col, row, target, offset): (i64, i64, Value, Option<Value>)| {
            let (Ok(col), Ok(row)) = (u32::try_from(col), u32::try_from(row)) else {
                return Ok(false);
            };
            let target = object(&target, "cloth:pin_to target")?;
            let offset = offset.map(|v| to_vec3(&v, "cloth:pin_to offset")).transpose()?.unwrap_or(Vec3::ZERO);
            with(lua, |w| spark_core::cloth::pin_to(w, this.id, col, row, target, offset).map_err(rt))
        });
        // `cloth:reset()`: back to the rest pose in the object's current space.
        m.add_method("reset", |lua, this, ()| {
            with(lua, |w| {
                if !w.scene.contains(this.id) {
                    return Err(dead());
                }
                let matrix = w.scene.world_matrix(this.id);
                let o = w.scene.get_mut(this.id).ok_or_else(dead)?;
                let cloth = o.cloth.as_mut().ok_or_else(stale)?;
                cloth.reset(&matrix);
                Ok(())
            })
        });
        // `cloth:detach()`: removes the simulation; the mesh keeps its last pose and the handle goes stale.
        m.add_method("detach", |lua, this, ()| {
            with(lua, |w| {
                let o = w.scene.get_mut(this.id).ok_or_else(dead)?;
                o.cloth = None;
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| match w.scene.get(this.id).and_then(|o| o.cloth.as_ref()) {
                Some(cloth) => Ok(format!("Cloth({} x {})", cloth.columns, cloth.rows)),
                None => Ok("Cloth(detached)".to_string()),
            })
        });
    }
}

/// Registers the `cloth` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let cloth = lua.create_table()?;
    cloth.set("attach", lua.create_function(attach)?)?;
    cloth.set("of", lua.create_function(of)?)?;
    g.set("cloth", cloth)?;
    Ok(())
}

// Keep the spec keys visible next to the parser so the docs cannot drift silently.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloth_mesh_userdata_outlives_the_owner_then_releases_after_lua_gc() -> LuaResult<()> {
        struct Empty;
        impl spark_core::Game for Empty {}
        let lua = Lua::new();
        lua.set_app_data(Shared(std::rc::Rc::new(std::cell::RefCell::new(World::new()))));
        lua.set_app_data::<crate::runtime::SharedRuntime>(Default::default());
        crate::api::install(&lua)?;
        let frame = || {
            lua.gc_collect()?;
            with(&lua, |world| {
                // No fixed step: a game can replace a paused inventory preview too.
                spark_core::run_frame(&mut Empty, world, 0.0);
                Ok(world.assets.mesh_bytes())
            })
        };
        let baseline = frame()?;
        lua.load(
            r#"
            local flag = group()
            cloth.attach(flag, {columns = 4, rows = 4})
            saved = flag.mesh
            assert(not pcall(function() saved:free() end))
            cloth.attach(flag, {columns = 3, rows = 3})
            flag.lod = {{5, flag.mesh}}
            far = flag.lod[1][2]
            assert(flag:destroy())
            "#,
        )
        .exec()?;
        let held = frame()?;
        assert!(held > baseline);
        lua.load(
            r#"
            copy = spawn(saved)
            copy.lod = {{5, far}}
            saved, far = nil, nil
            "#,
        )
        .exec()?;
        assert_eq!(frame()?, held);
        with(&lua, |world| {
            let (_, copy) = world.scene.objects().next().unwrap();
            assert_eq!(world.assets.mesh(copy.mesh.unwrap()).unwrap().vertices.len(), 16);
            assert_eq!(world.assets.mesh(copy.lod[0].1).unwrap().vertices.len(), 9);
            Ok(())
        })?;
        lua.load("assert(copy:destroy()); copy = nil").exec()?;
        assert_eq!(frame()?, baseline);
        Ok(())
    }

    #[test]
    fn the_spec_keys_are_the_documented_set() {
        assert_eq!(
            CLOTH_KEYS,
            &["width", "height", "columns", "rows", "pin", "stiffness", "damping", "wind", "gust", "gravity_scale", "colliders"]
        );
    }
}
