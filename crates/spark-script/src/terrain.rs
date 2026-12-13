//! `terrain.create`: a height-grid landscape with chunked LOD, layered materials and a heightfield collider.
//!
//! ```lua
//! local ground = terrain.create({
//!     size = vec3(256, 0, 256),
//!     resolution = 257,
//!     height = function(x, z) return math.sin(x * 0.04) * 6 end,
//!     max_height = 40,
//!     layers = { { texture = Texture.checker("#5b8c3e", "#47702f", 8), tiling = 12 } },
//! })
//! local y = ground:height(10, -4)
//! ground:set_height(10, -4, 6, 2)
//! ```

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use spark_core::{ImageData, TerrainId, TerrainLayer, TerrainSpec, Vec2, Vec3, World};

use crate::convert::*;

/// Keys `terrain.create` accepts.
const TERRAIN_KEYS: &[&str] = &["size", "resolution", "height", "max_height", "layers", "splat"];
/// Keys of one layer table.
const LAYER_KEYS: &[&str] = &["texture", "normal_map", "tiling"];
/// Default samples per side.
const DEFAULT_RESOLUTION: u32 = 129;
/// Default metre range used by the layer rules and height clamping.
const DEFAULT_MAX_HEIGHT: f32 = 50.0;

fn stale() -> mlua::Error {
    rt("terrain was destroyed (the world was reset?)")
}

fn texture_arg(w: &mut World, v: &Value, what: &str) -> LuaResult<spark_core::TextureId> {
    crate::draw::texture_of(w, v, what)
}

fn optional_texture(w: &mut World, v: &Value, what: &str) -> LuaResult<Option<spark_core::TextureId>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        _ => texture_arg(w, v, what).map(Some),
    }
}

fn layer(w: &mut World, table: &Table, what: &str) -> LuaResult<TerrainLayer> {
    let mut texture = None;
    let mut normal_map = None;
    let mut tiling = spark_core::terrain::DEFAULT_TILING;
    for pair in table.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("{what}.{key}");
        match key.as_str() {
            "texture" => texture = Some(texture_arg(w, &value, &at)?),
            "normal_map" => normal_map = optional_texture(w, &value, &at)?,
            "tiling" => tiling = positive(to_num(&value, &at)?, &at)?,
            _ => {
                return Err(rt(format!(
                    "{what}: unknown key '{key}'{} (allowed: {})",
                    crate::names::suggestion(&key, LAYER_KEYS.iter().copied()),
                    LAYER_KEYS.join(", ")
                )));
            }
        }
    }
    let texture = texture.ok_or_else(|| rt(format!("{what}.texture is required (a Texture or an image path)")))?;
    Ok(TerrainLayer { texture, normal_map, tiling })
}

fn layers(w: &mut World, v: &Value) -> LuaResult<Vec<TerrainLayer>> {
    let Value::Table(t) = v else {
        return Err(rt(format!("terrain.create.layers: expected a list of 1..4 layer tables, got {}", v.type_name())));
    };
    let len = t.raw_len();
    if len == 0 || len > 4 {
        return Err(rt(format!("terrain.create.layers: needs 1..4 layers, got {len}")));
    }
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !matches!(key, Value::Integer(i) if i > 0 && i as usize <= len) {
            return Err(rt("terrain.create.layers: expected a dense list starting at index 1"));
        }
    }
    (1..=len)
        .map(|i| match t.raw_get::<Value>(i)? {
            Value::Table(layer_table) => layer(w, &layer_table, &format!("terrain.create.layers[{i}]")),
            other => Err(rt(format!("terrain.create.layers[{i}]: expected a layer table, got {}", other.type_name()))),
        })
        .collect()
}

fn parse_resolution(value: &Value) -> LuaResult<usize> {
    let n = to_num64(value, "terrain.create.resolution")?;
    if n.fract() != 0.0 || !(2.0..=spark_core::terrain::MAX_RESOLUTION as f64).contains(&n) {
        return Err(rt(format!("terrain.create.resolution: must be a whole number 2..={}, got {n}", spark_core::terrain::MAX_RESOLUTION)));
    }
    Ok(n as usize)
}

fn heightmap(path: &str, resolution: usize, max_height: f32) -> LuaResult<Vec<f32>> {
    let image = crate::untimed(|| {
        let full = std::path::PathBuf::from(path);
        ImageData::load(&full)
    })
    .map_err(|e| rt(format!("terrain.create.height: {e}")))?;
    spark_core::terrain::sample_heightmap(&image, resolution, max_height).map_err(|e| rt(format!("terrain.create.height: {e}")))
}

fn parse_height(lua: &Lua, value: &Value, resolution: usize, size: Vec2, max_height: f32) -> LuaResult<Vec<f32>> {
    match value {
        Value::Nil => Ok(vec![0.0; resolution * resolution]),
        Value::Function(f) => {
            let mut heights = Vec::with_capacity(resolution * resolution);
            for z in 0..resolution {
                let wz = -size.y * 0.5 + z as f32 / (resolution - 1) as f32 * size.y;
                for x in 0..resolution {
                    let wx = -size.x * 0.5 + x as f32 / (resolution - 1) as f32 * size.x;
                    heights.push(f.call::<f32>((wx, wz)).map_err(|e| rt(format!("terrain.create.height({wx}, {wz}): {e}")))?);
                }
            }
            Ok(heights)
        }
        Value::String(path) => {
            let path = path.to_string_lossy().to_string();
            let full = with(lua, |w| w.assets.resolve(&path).map_err(|e| rt(format!("terrain.create.height: {e}"))))?;
            heightmap(&full.to_string_lossy(), resolution, max_height)
        }
        other => {
            Err(rt(format!("terrain.create.height: expected a function (x, z) -> metres, an image path or nil, got {}", other.type_name())))
        }
    }
}

fn splat(lua: &Lua, value: &Value) -> LuaResult<Option<ImageData>> {
    match value {
        Value::Nil => Ok(None),
        Value::String(path) => with(lua, |w| {
            let full = w.assets.resolve(&path.to_string_lossy()).map_err(|e| rt(format!("terrain.create.splat: {e}")))?;
            let image = ImageData::load(&full).map_err(|e| rt(format!("terrain.create.splat: {e}")))?;
            Ok(Some(image))
        }),
        Value::UserData(ud) => {
            let id = ud.borrow::<crate::types::LuaTexture>().map_err(|_| rt("terrain.create.splat: expected an image path"))?.0;
            with(lua, |w| Ok(w.assets.texture(id).cloned()))
        }
        other => Err(rt(format!("terrain.create.splat: expected an image path, got {}", other.type_name()))),
    }
}

fn create(lua: &Lua, opts: Table) -> LuaResult<LuaTerrain> {
    let mut size = Vec2::new(128.0, 128.0);
    let mut resolution = DEFAULT_RESOLUTION as usize;
    let mut max_height = DEFAULT_MAX_HEIGHT;
    let mut height = Value::Nil;
    let mut layer_values = None;
    let mut splat_value = Value::Nil;
    for pair in opts.pairs::<String, Value>() {
        let (key, value) = pair?;
        let at = format!("terrain.create.{key}");
        match key.as_str() {
            "size" => {
                let v = finite_vec(to_vec3(&value, &at)?, &at)?;
                size = Vec2::new(positive(v.x, &format!("{at}.x"))?, positive(v.z, &format!("{at}.z"))?);
            }
            "resolution" => resolution = parse_resolution(&value)?,
            "height" => height = value,
            "max_height" => max_height = positive(to_num(&value, &at)?, &at)?,
            "layers" => layer_values = Some(value),
            "splat" => splat_value = value,
            _ => {
                return Err(rt(format!(
                    "{at}: unknown key '{key}'{} (allowed: {})",
                    crate::names::suggestion(&key, TERRAIN_KEYS.iter().copied()),
                    TERRAIN_KEYS.join(", ")
                )));
            }
        }
    }
    let layer_values = layer_values.ok_or_else(|| rt("terrain.create.layers is required (a list of 1..4 layer tables)"))?;
    let heights = parse_height(lua, &height, resolution, size, max_height)?;
    let splat = splat(lua, &splat_value)?;
    let spec_layers = with(lua, |w| layers(w, &layer_values))?;
    let id =
        with(lua, |w| w.create_terrain(TerrainSpec { size, resolution, max_height, heights, layers: spec_layers, splat }).map_err(rt))?;
    Ok(LuaTerrain { id })
}

/// Handle of a terrain. World coordinates are relative to the terrain's origin (the world origin).
pub(crate) struct LuaTerrain {
    id: TerrainId,
}

fn read<R>(lua: &Lua, id: TerrainId, f: impl FnOnce(&spark_core::Terrain) -> R) -> LuaResult<R> {
    with(lua, |w| w.terrains.get(id).map(f).ok_or_else(stale))
}

impl UserData for LuaTerrain {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("size", |lua, this| read(lua, this.id, |t| vv(Vec3::new(t.size().x, 0.0, t.size().y))));
        f.add_field_method_get("resolution", |lua, this| read(lua, this.id, |t| t.resolution() as u32));
        f.add_field_method_get("max_height", |lua, this| read(lua, this.id, |t| t.max_height()));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        // Height in metres at a world XZ point (outside the terrain the nearest edge is used).
        m.add_method("height", |lua, this, (x, z): (Num, Num)| read(lua, this.id, |t| t.height(x.0, z.0)));
        // Smooth surface normal at a world XZ point.
        m.add_method("normal", |lua, this, (x, z): (Num, Num)| read(lua, this.id, |t| vv(t.normal(x.0, z.0))));
        // Raises the terrain by `delta` metres inside `radius`, then updates the chunk meshes, their baked
        // textures and the heightfield collider.
        m.add_method("set_height", |lua, this, (x, z, radius, delta): (Num, Num, Num, Num)| {
            with(lua, |w| w.set_terrain_height(this.id, x.0, z.0, radius.0, delta.0).map(|_| ()).map_err(rt))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            read(lua, this.id, |t| format!("Terrain({} m, {}x{})", t.size().x, t.resolution(), t.resolution()))
        });
    }
}

/// Registers the `terrain` table.
pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let terrain = lua.create_table()?;
    terrain.set("create", lua.create_function(create)?)?;
    g.set("terrain", terrain)?;
    Ok(())
}
