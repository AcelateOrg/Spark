//! `instances` and `foliage`: thousands of copies of one object, placed by hand or grown on a terrain.
//!
//! ```lua
//! local stones = instances.create(Mesh.sphere(0.4), { distance = 200 })
//! stones:add(vec3(3, 0, 5), { scale = 1.4 })
//!
//! foliage.create("grass", { terrain = ground, density = 6, distance = 90 })
//! foliage.create("tree", { terrain = ground, density = 0.01, slope = { 0, 25 }, solid = true })
//! ```

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::instances::{Growth, Instance, InstanceOptions};
use spark_core::plants::{Plant, PlantKind};
use spark_core::{Color, ObjectId, Quat, Vec2, Vec3, World};

use crate::convert::*;
use crate::types::{LuaMesh, Obj};

const LOOK_KEYS: &[&str] =
    &["material", "distance", "thin_from", "shadow_distance", "cell", "solid", "impostor", "height", "seed", "color", "accent", "wind"];
const GROW_KEYS: &[&str] =
    &["terrain", "density", "size", "slope", "altitude", "layers", "align", "sink", "tint", "patches", "area", "mask"];
const ADD_KEYS: &[&str] = &["rotation", "scale", "color"];
/// Copies one `add` call may bring.
const MAX_ADD: usize = 1_000_000;

fn pair(v: &Value, what: &str) -> LuaResult<(f32, f32)> {
    match v {
        Value::Table(t) if t.raw_len() == 2 => Ok((to_num(&t.raw_get(1)?, what)?, to_num(&t.raw_get(2)?, what)?)),
        Value::Table(_) => Err(rt(format!("{what}: expected {{ smallest, largest }}"))),
        _ => to_num(v, what).map(|n| (n, n)),
    }
}

/// Position and size on the ground: `{ x, z, width, depth }`.
fn area(v: &Value, what: &str) -> LuaResult<(Vec2, Vec2)> {
    let Value::Table(t) = v else { return Err(rt(format!("{what}: expected {{ x, z, width, depth }}, got {}", v.type_name()))) };
    let n = |i: usize| to_num(&t.raw_get::<Value>(i)?, what);
    let (at, size) = (Vec2::new(n(1)?, n(2)?), Vec2::new(positive(n(3)?, what)?, positive(n(4)?, what)?));
    Ok((at - size * 0.5, at + size * 0.5))
}

/// Terrain layers by number, counted from 1.
fn ground_layers(v: &Value, what: &str) -> LuaResult<u32> {
    let one = |v: &Value| match to_num(v, what)? {
        n if (1.0..=4.0).contains(&n) && n.fract() == 0.0 => Ok(1u32 << (n as u32 - 1)),
        n => Err(rt(format!("{what}: layers are numbered 1 to 4, got {n}"))),
    };
    match v {
        Value::Table(t) => t.sequence_values::<Value>().try_fold(0, |m, v| Ok(m | one(&v?)?)),
        _ => one(v),
    }
}

struct Look {
    options: InstanceOptions,
    impostor: Option<u32>,
    solid_auto: bool,
}

fn look(opts: Option<&Table>, what: &str) -> LuaResult<Look> {
    let mut look = Look { options: InstanceOptions::default(), impostor: None, solid_auto: false };
    let Some(t) = opts else { return Ok(look) };
    let o = &mut look.options;
    let num = |key: &str| -> LuaResult<Option<f32>> {
        let v: Value = t.get(key)?;
        if v.is_nil() { Ok(None) } else { to_num(&v, &format!("{what}.{key}")).map(Some) }
    };
    if let Some(v) = num("distance")? {
        o.distance = positive(v, &format!("{what}.distance"))?;
    }
    if let Some(v) = num("thin_from")? {
        o.thin_from = in_range(v, 0.0, 1.0, &format!("{what}.thin_from"), "")?;
    }
    if let Some(v) = num("shadow_distance")? {
        o.shadow_distance = non_negative(v, &format!("{what}.shadow_distance"))?;
    }
    if let Some(v) = num("cell")? {
        o.cell = in_range(v, 1.0, 1024.0, &format!("{what}.cell"), " m")?;
    }
    match t.get::<Value>("solid")? {
        Value::Nil | Value::Boolean(false) => {}
        Value::Boolean(true) => look.solid_auto = true,
        Value::Table(s) => {
            let at = format!("{what}.solid");
            check_table_keys(&s, &at, &["radius", "height"])?;
            let part = |key: &str| positive(to_num(&s.get(key)?, &format!("{at}.{key}"))?, &format!("{at}.{key}"));
            o.solid = Some((part("radius")?, part("height")?));
        }
        other => return Err(rt(format!("{what}.solid: expected true or {{ radius =, height = }}, got {}", other.type_name()))),
    }
    look.impostor = match t.get::<Value>("impostor")? {
        Value::Nil | Value::Boolean(false) => None,
        Value::Boolean(true) => Some(8),
        v => Some(in_range(to_num(&v, &format!("{what}.impostor"))?, 1.0, 32.0, &format!("{what}.impostor"), " views")? as u32),
    };
    Ok(look)
}

/// The object to copy: a new one, or an object of the scene that becomes the pattern itself.
fn pattern(lua: &Lua, source: &Value, opts: Option<&Table>, what: &str) -> LuaResult<(ObjectId, Option<Plant>)> {
    let get = |key: &str| -> LuaResult<Value> { opts.map_or(Ok(Value::Nil), |t| t.get(key)) };
    let material = get("material")?;
    let plant_only = |found: bool| -> LuaResult<()> {
        for key in ["height", "seed", "color", "accent", "wind"] {
            if !found && !get(key)?.is_nil() {
                return Err(rt(format!("{what}.{key}: only for the built-in plants ({})", plant_names())));
            }
        }
        Ok(())
    };
    if let Value::String(name) = source
        && let Some(kind) = PlantKind::from_name(&name.to_string_lossy())
    {
        plant_only(true)?;
        let mut plant = Plant::new(kind);
        if let v @ (Value::Integer(_) | Value::Number(_)) = get("height")? {
            plant.height = in_range(to_num(&v, &format!("{what}.height"))?, 0.01, 200.0, &format!("{what}.height"), " m")?;
        }
        if let v @ (Value::Integer(_) | Value::Number(_)) = get("seed")? {
            plant.seed = to_num(&v, &format!("{what}.seed"))? as i64 as u32;
        }
        for (key, slot) in [("color", &mut plant.color), ("accent", &mut plant.accent)] {
            let v = get(key)?;
            if !v.is_nil() {
                *slot = to_color(&v, &format!("{what}.{key}"))?;
            }
        }
        let wind = get("wind")?;
        let id = with(lua, |w| Ok(w.spawn_plant(&plant)))?;
        if !wind.is_nil() {
            let amount = in_range(to_num(&wind, &format!("{what}.wind"))?, 0.0, 4.0, &format!("{what}.wind"), "")?;
            with(lua, |w| {
                w.scene[id].material.wind = amount;
                Ok(())
            })?;
        }
        return Ok((id, Some(plant)));
    }
    plant_only(false)?;
    if let Value::UserData(ud) = source {
        if let Ok(mesh) = ud.borrow::<LuaMesh>() {
            let material = if material.is_nil() { Default::default() } else { to_material(&material, &format!("{what}.material"))? };
            let mesh = mesh.0;
            return with(lua, |w| Ok((w.spawn(mesh, material), None)));
        }
        if let Ok(obj) = ud.borrow::<Obj>() {
            if !material.is_nil() {
                return Err(rt(format!("{what}.material: the object brings its own material")));
            }
            must_exist(lua, obj.0)?;
            return Ok((obj.0, None));
        }
    }
    if let Some(model) = with(lua, |w| crate::model::to_model(w, source, what))? {
        return Ok((crate::model::spawn_model(lua, model, material, None)?.0, None));
    }
    Err(rt(format!("{what}: expected a Mesh, a Model, an object or the name of a plant ({}), got {}", plant_names(), source.type_name())))
}

fn plant_names() -> String {
    PlantKind::ALL.map(|k| format!("\"{}\"", k.name())).join(", ")
}

fn finish(lua: &Lua, id: ObjectId, plant: Option<Plant>, mut look: Look, growth: Option<Growth>) -> LuaResult<LuaInstances> {
    with(lua, |w| {
        if look.solid_auto {
            let bounds = w.scene[id].mesh.map_or(spark_core::Aabb::EMPTY, |m| w.assets.mesh_bounds(m));
            look.options.solid = match plant {
                Some(p) => p.kind.trunk().map(|(r, h)| (r * p.height / p.kind.height(), h * p.height / p.kind.height())),
                None if bounds.is_empty() => None,
                None => Some((bounds.size().x.max(bounds.size().z) * 0.5, bounds.max.y)),
            }
            .filter(|(r, h)| *r > 0.0 && *h > 0.0);
        }
        if let Some(views) = look.impostor
            && let Some(card) = w.add_impostor(id, views, 192)
        {
            let size = w.scene[id].mesh.map_or(1.0, |m| w.assets.mesh_bounds(m).size().max_element());
            let far = w.scene[id].lod.iter().map(|l| l.0).fold(size * 20.0, |a, b| a.max(b * 1.5));
            w.scene[id].lod.push((far, card));
        }
        let ids = spark_core::instances::from_object(w, id, look.options, growth.as_ref());
        Ok(LuaInstances { ids })
    })
}

fn create(lua: &Lua, (source, opts): (Value, Option<Table>)) -> LuaResult<LuaInstances> {
    const WHAT: &str = "instances.create";
    if let Some(t) = &opts {
        check_table_keys(t, WHAT, LOOK_KEYS)?;
    }
    let look = look(opts.as_ref(), WHAT)?;
    let (id, plant) = pattern(lua, &source, opts.as_ref(), WHAT)?;
    finish(lua, id, plant, look, None)
}

fn growth(lua: &Lua, t: &Table, what: &str) -> LuaResult<Growth> {
    let mut g = Growth::default();
    let get = |key: &str| -> LuaResult<Option<(Value, String)>> {
        let v: Value = t.get(key)?;
        Ok((!v.is_nil()).then(|| (v, format!("{what}.{key}"))))
    };
    if let Some((v, at)) = get("terrain")? {
        g.terrain = Some(crate::terrain::to_terrain(&v, &at)?);
    }
    if let Some((v, at)) = get("density")? {
        g.density = in_range(to_num(&v, &at)?, 0.0, 400.0, &at, " per square meter")?;
    }
    if let Some((v, at)) = get("seed")? {
        g.seed = to_num(&v, &at)? as i64 as u32;
    }
    if let Some((v, at)) = get("size")? {
        g.scale = pair(&v, &at)?;
        positive(g.scale.0, &at)?;
        positive(g.scale.1, &at)?;
    }
    if let Some((v, at)) = get("slope")? {
        g.slope = if let Value::Table(_) = v { pair(&v, &at)? } else { (0.0, to_num(&v, &at)?) };
    }
    if let Some((v, at)) = get("altitude")? {
        g.height = pair(&v, &at)?;
    }
    if let Some((v, at)) = get("layers")? {
        g.layers = ground_layers(&v, &at)?;
    }
    if let Some((v, at)) = get("align")? {
        g.align = in_range(to_num(&v, &at)?, 0.0, 1.0, &at, "")?;
    }
    if let Some((v, at)) = get("sink")? {
        g.sink = to_num(&v, &at)?;
    }
    if let Some((v, at)) = get("tint")? {
        g.tint = match &v {
            Value::Table(t) if t.raw_len() == 2 => (to_color(&t.raw_get(1)?, &at)?, to_color(&t.raw_get(2)?, &at)?),
            _ => (Color::WHITE, to_color(&v, &at)?),
        };
    }
    if let Some((v, at)) = get("patches")? {
        let Value::Table(p) = &v else { return Err(rt(format!("{at}: expected {{ size =, strength = }}, got {}", v.type_name()))) };
        check_table_keys(p, &at, &["size", "strength"])?;
        let num = |key: &str, default: f32| -> LuaResult<f32> {
            let v: Value = p.get(key)?;
            if v.is_nil() { Ok(default) } else { to_num(&v, &format!("{at}.{key}")) }
        };
        g.patches = (positive(num("size", 10.0)?, &at)?, in_range(num("strength", 1.0)?, 0.0, 1.0, &at, "")?);
    }
    if let Some((v, at)) = get("area")? {
        g.area = Some(area(&v, &at)?);
    }
    if let Some((v, at)) = get("mask")? {
        g.mask = Some(std::sync::Arc::new(with(lua, |w| {
            let id = crate::draw::texture_of(w, &v, &at)?;
            let image = w.assets.texture(id).ok_or_else(|| rt(format!("{at}: the texture is gone")))?;
            let side = image.width.min(image.height).clamp(2, 2048);
            let texel = |i: u32, n: u32| (u64::from(i) * u64::from(n) / u64::from(side)) as u32;
            let values = (0..side)
                .flat_map(|y| (0..side).map(move |x| (x, y)))
                .map(|(x, y)| image.pixel(texel(x, image.width), texel(y, image.height))[0]);
            Ok(spark_core::instances::Mask { side: side as usize, values: values.collect() })
        })?));
    }
    Ok(g)
}

fn grow(lua: &Lua, (source, opts): (Value, Table)) -> LuaResult<LuaInstances> {
    const WHAT: &str = "foliage.create";
    let keys: Vec<&str> = LOOK_KEYS.iter().chain(GROW_KEYS).copied().collect();
    check_table_keys(&opts, WHAT, &keys)?;
    let mut look = look(Some(&opts), WHAT)?;
    let growth = growth(lua, &opts, WHAT)?;
    let (id, plant) = pattern(lua, &source, Some(&opts), WHAT)?;
    let small = plant.is_none_or(|p| matches!(p.kind, PlantKind::Grass | PlantKind::Flowers));
    if opts.get::<Value>("distance")?.is_nil() {
        look.options.distance = if plant.is_some() && small { 90.0 } else { 600.0 };
    }
    if opts.get::<Value>("thin_from")?.is_nil() && small {
        look.options.thin_from = 0.4;
    }
    if opts.get::<Value>("cell")?.is_nil() {
        look.options.cell = InstanceOptions::cell_for(growth.density);
    }
    finish(lua, id, plant, look, Some(growth))
}

/// A set of copies: one object per mesh of the pattern.
pub(crate) struct LuaInstances {
    ids: Vec<ObjectId>,
}

impl LuaInstances {
    fn first(&self, w: &World) -> LuaResult<ObjectId> {
        self.ids.first().copied().filter(|&id| w.instances.get(id).is_some()).ok_or_else(|| rt("the instances were destroyed"))
    }

    /// A point of the world as the set counts it.
    fn local(&self, w: &World, at: Vec3) -> LuaResult<Vec3> {
        Ok(w.scene.world_matrix(self.first(w)?).inverse().transform_point3(at))
    }
}

fn one(w: &World, set: &LuaInstances, at: &Value, opts: Option<&Table>, what: &str) -> LuaResult<Instance> {
    let mut i = Instance { position: set.local(w, finite_vec(to_vec3(at, what)?, what)?)?, ..Default::default() };
    let Some(t) = opts else { return Ok(i) };
    check_table_keys(t, what, ADD_KEYS)?;
    match t.get::<Value>("rotation")? {
        Value::Nil => {}
        v @ (Value::Integer(_) | Value::Number(_)) => i.rotation = Quat::from_rotation_y(to_num(&v, &format!("{what}.rotation"))?),
        v => i.rotation = from_euler(to_vec3(&v, &format!("{what}.rotation"))?),
    }
    let scale: Value = t.get("scale")?;
    if !scale.is_nil() {
        i.scale = positive(to_num(&scale, &format!("{what}.scale"))?, &format!("{what}.scale"))?;
    }
    let color: Value = t.get("color")?;
    if !color.is_nil() {
        i.color = to_color(&color, &format!("{what}.color"))?;
    }
    Ok(i)
}

impl UserData for LuaInstances {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("count", |lua, this| with(lua, |w| Ok(w.instances.get(this.first(w)?).map_or(0, |s| s.len() as u32))));
        f.add_field_method_get("object", |lua, this| with(lua, |w| this.first(w).map(Obj)));
        f.add_field_method_get("distance", |lua, this| {
            with(lua, |w| Ok(w.instances.get(this.first(w)?).map_or(0.0, |s| s.options().distance)))
        });
        f.add_field_method_set("distance", |lua, this, Num(v): Num| {
            let v = positive(v, "instances.distance")?;
            with(lua, |w| {
                this.first(w)?;
                for &id in &this.ids {
                    if let Some(options) = w.instances.get(id).map(|s| *s.options()) {
                        w.instances.set_options(id, InstanceOptions { distance: v, ..options });
                    }
                }
                Ok(())
            })
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // One copy at a point, or a list of points and of { position =, rotation =, scale =, color = }.
        m.add_method("add", |lua, this, (at, opts): (Value, Option<Table>)| {
            const WHAT: &str = "instances:add";
            let items = match &at {
                Value::Table(list) if list.raw_len() > 0 && !matches!(list.raw_get::<Value>(1)?, Value::Integer(_) | Value::Number(_)) => {
                    if list.raw_len() > MAX_ADD {
                        return Err(rt(format!("{WHAT}: at most {MAX_ADD} copies at once")));
                    }
                    let entries = list.sequence_values::<Value>().collect::<LuaResult<Vec<_>>>()?;
                    with(lua, |w| {
                        let mut items = Vec::with_capacity(entries.len());
                        for e in &entries {
                            items.push(match e {
                                Value::Table(t) if !t.get::<Value>("position")?.is_nil() => {
                                    let position: Value = t.get("position")?;
                                    let rest = lua.create_table()?;
                                    for pair in t.pairs::<Value, Value>() {
                                        let (k, v) = pair?;
                                        if !matches!(&k, Value::String(s) if s.as_bytes().as_ref() == b"position") {
                                            rest.raw_set(k, v)?;
                                        }
                                    }
                                    one(w, this, &position, Some(&rest), WHAT)?
                                }
                                _ => one(w, this, e, opts.as_ref(), WHAT)?,
                            });
                        }
                        Ok(items)
                    })?
                }
                _ => vec![with(lua, |w| one(w, this, &at, opts.as_ref(), WHAT))?],
            };
            with(lua, |w| {
                this.first(w)?;
                for &id in &this.ids {
                    if !w.instances.add(id, &items) {
                        return Err(rt(format!(
                            "{WHAT}: this foliage grows by itself; make a set with instances.create to place copies by hand"
                        )));
                    }
                }
                Ok(())
            })
        });
        // Takes the copies around a point away and returns how many there were.
        m.add_method("remove", |lua, this, (at, Num(radius)): (Value, Num)| {
            let radius = positive(radius, "instances:remove radius")?;
            with(lua, |w| {
                let at = this.local(w, to_vec3(&at, "instances:remove")?)?;
                let gone: Vec<usize> = this.ids.iter().map(|&id| w.instances.remove(id, at, radius)).collect();
                Ok(gone.first().copied().unwrap_or(0) as u32)
            })
        });
        // The copies around a point, nearest first.
        m.add_method("near", |lua, this, (at, Num(radius)): (Value, Num)| {
            let radius = positive(radius, "instances:near radius")?;
            let found = with(lua, |w| {
                let id = this.first(w)?;
                let at = this.local(w, to_vec3(&at, "instances:near")?)?;
                let model = w.scene.world_matrix(id);
                let near = w.instances.get(id).map(|s| s.near(at, radius)).unwrap_or_default();
                Ok(near.into_iter().map(|i| (model.transform_point3(i.position), i)).collect::<Vec<_>>())
            })?;
            let list = lua.create_table()?;
            for (position, i) in found {
                let t = lua.create_table()?;
                t.set("position", vv(position))?;
                t.set("rotation", vv(euler(i.rotation)))?;
                t.set("scale", i.scale)?;
                t.set("color", crate::types::LuaColor(i.color))?;
                list.push(t)?;
            }
            Ok(list)
        });
        m.add_method("clear", |lua, this, ()| {
            with(lua, |w| {
                this.ids.iter().for_each(|&id| w.instances.clear_set(id));
                Ok(())
            })
        });
        // New growing rules; the plants change around the camera cell by cell.
        m.add_method("regrow", |lua, this, opts: Table| {
            check_table_keys(&opts, "foliage:regrow", &GROW_KEYS.iter().chain(&["seed"]).copied().collect::<Vec<_>>())?;
            let rule = growth(lua, &opts, "foliage:regrow")?;
            with(lua, |w| {
                this.first(w)?;
                this.ids.iter().for_each(|&id| w.instances.set_growth(id, rule.clone()));
                Ok(())
            })
        });
        m.add_method("destroy", |lua, this, ()| {
            with(lua, |w| {
                for &id in &this.ids {
                    if w.scene.contains(id) {
                        w.destroy_object(id);
                    }
                }
                Ok(())
            })
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            with(lua, |w| Ok(format!("Instances({})", this.ids.first().and_then(|&id| w.instances.get(id)).map_or(0, |s| s.len()))))
        });
    }
}

/// `Mesh.plant(kind, opts)`: the mesh of a built-in plant.
pub(crate) fn plant_mesh(lua: &Lua, (kind, opts): (String, Option<Table>)) -> LuaResult<LuaMesh> {
    let kind = PlantKind::from_name(&kind).ok_or_else(|| rt(format!("Mesh.plant: unknown plant \"{kind}\" (known: {})", plant_names())))?;
    let mut plant = Plant::new(kind);
    if let Some(t) = &opts {
        check_table_keys(t, "Mesh.plant", &["height", "seed", "detail", "color", "accent"])?;
        let get = |key: &str| -> LuaResult<Option<Value>> { Ok(Some(t.get::<Value>(key)?).filter(|v| !v.is_nil())) };
        if let Some(v) = get("height")? {
            plant.height = in_range(to_num(&v, "Mesh.plant.height")?, 0.01, 200.0, "Mesh.plant.height", " m")?;
        }
        if let Some(v) = get("seed")? {
            plant.seed = to_num(&v, "Mesh.plant.seed")? as i64 as u32;
        }
        if let Some(v) = get("detail")? {
            plant.detail = in_range(to_num(&v, "Mesh.plant.detail")?, 0.0, 1.0, "Mesh.plant.detail", "")?;
        }
        if let Some(v) = get("color")? {
            plant.color = to_color(&v, "Mesh.plant.color")?;
        }
        if let Some(v) = get("accent")? {
            plant.accent = to_color(&v, "Mesh.plant.accent")?;
        }
    }
    with(lua, |w| Ok(LuaMesh::new(w.assets.add_mesh(plant.mesh()))))
}

/// Registers the `instances` and `foliage` tables.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let instances = lua.create_table()?;
    instances.set("create", lua.create_function(create)?)?;
    g.set("instances", instances)?;
    let foliage = lua.create_table()?;
    foliage.set("create", lua.create_function(grow)?)?;
    g.set("foliage", foliage)?;
    Ok(())
}
