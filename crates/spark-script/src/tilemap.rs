//! `Tilemap`: 2D levels of tiles, drawn with `draw.tilemap` or baked to a static XY body.

mod cells;
mod collide;
mod objects;

use std::collections::{HashMap, HashSet};

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::Value as Json;
use spark_core::canvas::CanvasTexture;
use spark_core::tilegrid::{TILE_ID as TILE_ID_MASK, TileCell, TileGrid, TileLayout};
use spark_core::{Body2d, BodyKind, Color, TextureId, Vec2, vfs};

use self::objects::ObjectLayer;
use crate::convert::*;

/// Most tiles of a map.
const MAX_TILES: usize = 4_000_000;

/// One grid of tiles; 0 is empty, `n` is the n-th tile of the set (from 1, row by row).
#[derive(Clone, Debug, Default, PartialEq)]
struct Tiles {
    columns: usize,
    rows: usize,
    grid: TileGrid,
    /// Tiles per row of the texture (0 = as many as fit).
    set_columns: usize,
    layers: Vec<(String, Vec<u32>)>,
    object_layers: Vec<ObjectLayer>,
    solid: HashSet<u32>,
    sets: Vec<TileSet>,
    layer_meta: Vec<LayerMeta>,
    render_order: RenderOrder,
    parallax_origin: Vec2,
    /// Infinite maps store only non-empty tiles in Tiled's signed cell coordinates.
    sparse: Vec<Option<HashMap<(i64, i64), u32>>>,
    /// First cell of an infinite map as it was loaded.
    first: TileCell,
    animations: HashMap<u32, Animation>,
}

/// Pictures a tile goes through, each with the second at which it ends.
#[derive(Clone, Debug, Default, PartialEq)]
struct Animation {
    frames: Vec<(u32, f64)>,
}

impl Animation {
    fn new(frames: impl IntoIterator<Item = (u32, f64)>) -> Self {
        let mut end = 0.0;
        let frames = frames.into_iter().map(|(id, seconds)| {
            end += seconds;
            (id, end)
        });
        Self { frames: frames.collect() }
    }

    fn at(&self, time: f64) -> Option<u32> {
        let last = self.frames.last()?;
        let t = if last.1 > 0.0 { time.rem_euclid(last.1) } else { 0.0 };
        self.frames.iter().find(|f| t < f.1).or(Some(last)).map(|f| f.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LayerMeta {
    offset: Vec2,
    parallax: Vec2,
    opacity: f32,
    visible: bool,
    markers: bool,
    tint: Color,
}

impl Default for LayerMeta {
    fn default() -> Self {
        Self { offset: Vec2::ZERO, parallax: Vec2::ONE, opacity: 1.0, visible: true, markers: false, tint: Color::WHITE }
    }
}

fn multiply(a: Color, b: Color) -> Color {
    Color::rgba(a.r * b.r, a.g * b.g, a.b * b.b, a.a * b.a)
}

fn number(json: &Json, key: &str, fallback: f32) -> Result<f32, String> {
    json.get(key).map_or(Ok(fallback), |v| {
        v.as_f64().map(|n| n as f32).filter(|n| n.is_finite()).ok_or_else(|| format!("'{key}' must be a finite number"))
    })
}

fn tiled_color(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(Color::hex(rgb)),
        8 => Some(Color::hex(rgb).with_alpha((rgb >> 24) as f32 / 255.0)),
        _ => None,
    }
}

fn tiled_flag(source: &Json, name: &str) -> bool {
    source.get("properties").and_then(Json::as_array).is_some_and(|properties| {
        properties
            .iter()
            .any(|p| p.get("name").and_then(Json::as_str) == Some(name) && p.get("value").and_then(Json::as_bool) == Some(true))
    })
}

fn tiled_layers<'a>(
    layers: &'a [Json],
    parent: LayerMeta,
    prefix: &str,
    tile: Vec2,
    depth: usize,
    out: &mut Vec<(&'a Json, String, LayerMeta)>,
) -> Result<(), String> {
    if depth > 256 {
        return Err("Tiled layer groups exceed the nesting limit".into());
    }
    for layer in layers {
        let name = layer.get("name").and_then(Json::as_str).unwrap_or_default();
        let name = if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") };
        let value = |key, default| number(layer, key, default).map_err(|e| format!("layer '{name}': {e}"));
        let tint = match layer.get("tintcolor") {
            Some(c) => c.as_str().and_then(tiled_color).ok_or_else(|| format!("layer '{name}': invalid Tiled tintcolor"))?,
            None => Color::WHITE,
        };
        let meta = LayerMeta {
            offset: parent.offset
                + Vec2::new(value("offsetx", 0.0)?, value("offsety", 0.0)?)
                + Vec2::new(value("x", 0.0)?, value("y", 0.0)?) * tile,
            parallax: parent.parallax * Vec2::new(value("parallaxx", 1.0)?, value("parallaxy", 1.0)?),
            opacity: parent.opacity * value("opacity", 1.0)?.clamp(0.0, 1.0),
            visible: parent.visible && layer.get("visible").and_then(Json::as_bool).unwrap_or(true),
            markers: parent.markers || tiled_flag(layer, "spark.markers"),
            tint: multiply(parent.tint, tint),
        };
        if !meta.offset.is_finite() || !meta.parallax.is_finite() {
            return Err(format!("layer '{name}': group offset or parallax is too large"));
        }
        match layer.get("type").and_then(Json::as_str) {
            Some("tilelayer" | "objectgroup") => out.push((layer, name, meta)),
            Some("group") => {
                let children = layer.get("layers").and_then(Json::as_array).ok_or_else(|| format!("group '{name}' has no layers"))?;
                tiled_layers(children, meta, &name, tile, depth + 1, out)?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
struct TileSet {
    first: u32,
    columns: usize,
    tile: Vec2,
    margin: u32,
    spacing: u32,
    count: Option<u32>,
    offset: Vec2,
}

impl TileSet {
    fn atlas_grid(&self, width: u32, height: u32) -> (usize, usize) {
        let slots = |atlas: u32, tile: f32| {
            let inner = u64::from(atlas).saturating_sub(u64::from(self.margin) * 2);
            let (tile, spacing) = (tile as u64, u64::from(self.spacing));
            ((inner + spacing) / (tile + spacing)) as usize
        };
        let columns = slots(width, self.tile.x);
        if self.columns > columns {
            return (0, 0);
        }
        (if self.columns > 0 { self.columns } else { columns }, slots(height, self.tile.y))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RenderOrder {
    left: bool,
    up: bool,
}

impl RenderOrder {
    fn read(json: &Json) -> Result<Self, String> {
        match json.get("renderorder").and_then(Json::as_str).unwrap_or("right-down") {
            "right-down" => Ok(Self::default()),
            "right-up" => Ok(Self { left: false, up: true }),
            "left-down" => Ok(Self { left: true, up: false }),
            "left-up" => Ok(Self { left: true, up: true }),
            other => Err(format!("unknown Tiled renderorder '{other}'")),
        }
    }

    fn key(self, (c, r): (i64, i64)) -> (i64, i64) {
        (if self.up { !r } else { r }, if self.left { !c } else { c })
    }
}

impl Tiles {
    fn tileset(&self, id: u32) -> Option<usize> {
        let i = self.sets.partition_point(|set| set.first <= id).checked_sub(1)?;
        let set = &self.sets[i];
        set.count.is_none_or(|n| id - set.first < n).then_some(i)
    }

    fn valid_id(&self, id: u32) -> bool {
        id <= TILE_ID_MASK && (id == 0 || self.sets.is_empty() || self.tileset(id).is_some())
    }

    fn validate_loaded_ids(&self) -> Result<(), String> {
        for (i, (name, dense)) in self.layers.iter().enumerate() {
            if let Some(id) =
                dense.iter().chain(self.sparse[i].iter().flat_map(HashMap::values)).find(|&&raw| !self.valid_id(raw & TILE_ID_MASK))
            {
                return Err(format!("layer '{name}': tile {} does not fit its tileset", id & TILE_ID_MASK));
            }
        }
        Ok(())
    }

    fn get(&self, layer: usize, c: i64, r: i64) -> u32 {
        self.raw(layer, c, r) & TILE_ID_MASK
    }

    fn raw(&self, layer: usize, c: i64, r: i64) -> u32 {
        if let Some(Some(tiles)) = self.sparse.get(layer) {
            return tiles.get(&(c, r)).copied().unwrap_or(0);
        }
        if c < 0 || r < 0 || c >= self.columns as i64 || r >= self.rows as i64 {
            return 0;
        }
        self.layers.get(layer).map_or(0, |l| l.1[r as usize * self.columns + c as usize])
    }

    /// Marker layers hold authored data (spawn points, pickups, triggers), not extra scenery or walls.
    /// An explicit layer still opts in, e.g. to draw a level editor overlay or bake just its sensors.
    fn runtime_layers(&self, only: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        only.map_or(0..self.layers.len(), |i| i..i + 1)
            .filter(move |&i| only.is_some() || !self.layer_meta.get(i).is_some_and(|meta| meta.markers))
    }

    /// First and last cell of a finite layer.
    fn extent(&self, layer: usize) -> Option<(TileCell, TileCell)> {
        (!matches!(self.sparse.get(layer), Some(Some(_)))).then(|| ((0, 0), (self.columns as i64 - 1, self.rows as i64 - 1)))
    }

    /// Order of drawing. Tiled has its render orders for square maps only.
    fn draw_key(&self, cell: TileCell) -> (i64, i64) {
        if self.grid.layout() == TileLayout::Orthogonal { self.render_order.key(cell) } else { self.grid.depth(cell) }
    }

    /// Infinite maps have no edge.
    fn inside(&self, (c, r): TileCell) -> bool {
        self.is_infinite() || (c >= 0 && r >= 0 && c < self.columns as i64 && r < self.rows as i64)
    }

    fn is_infinite(&self) -> bool {
        self.sparse.iter().any(Option::is_some)
    }

    /// The filled cells of a layer, row by row.
    fn cells(&self, layer: usize) -> Vec<TileCell> {
        if let Some(Some(sparse)) = self.sparse.get(layer) {
            let mut cells: Vec<_> = sparse.keys().copied().collect();
            cells.sort_unstable_by_key(|&(c, r)| (r, c));
            return cells;
        }
        let columns = self.columns.max(1);
        let tiles = self.layers.get(layer).map_or(&[][..], |l| &l.1);
        tiles.iter().enumerate().filter(|t| *t.1 != 0).map(|(i, _)| ((i % columns) as i64, (i / columns) as i64)).collect()
    }

    fn size(&self) -> Vec2 {
        if self.is_infinite() && self.columns > 0 && self.rows > 0 {
            let last = (self.first.0 + self.columns as i64 - 1, self.first.1 + self.rows as i64 - 1);
            let (lo, hi) = self.grid.span(self.first, last);
            return hi - lo;
        }
        self.grid.size(self.columns, self.rows)
    }

    fn is_solid(&self, c: i64, r: i64) -> bool {
        !self.solid.is_empty() && self.runtime_layers(None).any(|l| self.solid.contains(&self.get(l, c, r)))
    }

    /// A Tiled JSON map with uncompressed tile layers and embedded image tilesets.
    fn from_tiled(json: &Json) -> Result<(Self, Vec<String>), String> {
        let num = |v: &Json, k: &str| v.get(k).and_then(Json::as_u64).ok_or_else(|| format!("'{k}' is missing"));
        let infinite = json.get("infinite").and_then(Json::as_bool) == Some(true);
        let (mut columns, mut rows) = (
            usize::try_from(num(json, "width")?).map_err(|_| "map width is too large")?,
            usize::try_from(num(json, "height")?).map_err(|_| "map height is too large")?,
        );
        let dim = |value: u64| u32::try_from(value).map_err(|_| "tile dimensions are too large");
        let tile = Vec2::new(dim(num(json, "tilewidth")?)? as f32, dim(num(json, "tileheight")?)? as f32);
        let text = |key: &str| json.get(key).and_then(Json::as_str);
        let grid = TileGrid::from_tiled(
            text("orientation"),
            tile,
            rows,
            text("staggeraxis"),
            text("staggerindex"),
            number(json, "hexsidelength", 0.0)?,
        )?;
        let flags = grid.flags();
        let render_order = RenderOrder::read(json)?;
        let parallax_origin = Vec2::new(number(json, "parallaxoriginx", 0.0)?, number(json, "parallaxoriginy", 0.0)?);
        if (!infinite && (columns.saturating_mul(rows) > MAX_TILES || columns * rows == 0)) || tile.min_element() <= 0.0 {
            return Err("the size of the map is not usable".into());
        }
        // What is not supported is refused with what to do, never drawn wrong.
        // An object-only level needs no placeholder image. Check below that
        // there are no actual tile IDs when no tileset is present.
        let sources = match json.get("tilesets") {
            Some(Json::Array(sources)) => sources.as_slice(),
            None => &[],
            Some(_) => return Err("expected a Tiled tilesets array".into()),
        };
        let first = sources.first().map(|set| num(set, "firstgid")).transpose()?.unwrap_or(1);
        let first = u32::try_from(first).map_err(|_| "firstgid is too large")?;
        if first == 0 || first > TILE_ID_MASK {
            return Err("firstgid must be a positive Tiled tile id".into());
        }
        let mut solid = HashSet::new();
        let mut animations = HashMap::new();
        let mut sets = Vec::new();
        let mut images = Vec::new();
        for set in sources {
            if set.get("source").is_some() {
                return Err("the tile set is a file of its own: embed it in the map (Tiled: Map > Embed Tilesets)".into());
            }
            let gid = u32::try_from(num(set, "firstgid")?).map_err(|_| "firstgid is too large")?;
            if gid < first || gid > TILE_ID_MASK || sets.last().is_some_and(|previous: &TileSet| gid - first < previous.first) {
                return Err("tilesets must have increasing firstgid values".into());
            }
            let start = gid - first + 1;
            for entry in set.get("tiles").and_then(Json::as_array).into_iter().flatten() {
                if let Some(frames) = entry.get("animation").and_then(Json::as_array).filter(|f| !f.is_empty()) {
                    let id = |v: &Json, key: &str| -> Result<u32, String> {
                        let id = u32::try_from(num(v, key)?).map_err(|_| "tile id too large")?;
                        start.checked_add(id).filter(|n| *n <= TILE_ID_MASK).ok_or_else(|| "tile id too large".into())
                    };
                    let frames = frames
                        .iter()
                        .map(|f| Ok((id(f, "tileid")?, num(f, "duration")? as f64 / 1000.0)))
                        .collect::<Result<Vec<_>, String>>()
                        .map_err(|e| format!("tile animation: {e}"))?;
                    animations.insert(id(entry, "id")?, Animation::new(frames));
                }
                if tiled_flag(entry, "solid") {
                    let id = u32::try_from(num(entry, "id")?).map_err(|_| "tile id too large")?;
                    solid.insert(start.checked_add(id).filter(|n| *n <= TILE_ID_MASK).ok_or("tile id too large")?);
                }
            }
            let tileset_dim = |key, fallback| set.get(key).map_or(Ok(fallback), |_| dim(num(set, key)?).map_err(String::from));
            let width = tileset_dim("tilewidth", tile.x as u32)?;
            let height = tileset_dim("tileheight", tile.y as u32)?;
            if width == 0 || height == 0 {
                return Err("tileset tile dimensions must be positive".into());
            }
            let opt_u32 = |key| {
                set.get(key)
                    .map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("invalid tileset {key}")))
                    .transpose()
            };
            let offset = match set.get("tileoffset") {
                Some(o) if o.is_object() => Vec2::new(number(o, "x", 0.0)?, number(o, "y", 0.0)?),
                Some(_) => return Err("tileset tileoffset must contain x and y".into()),
                None => Vec2::ZERO,
            };
            images.push(
                set.get("image")
                    .and_then(Json::as_str)
                    .ok_or("use a tileset with one atlas image, not a collection of images")?
                    .to_string(),
            );
            sets.push(TileSet {
                first: start,
                columns: opt_u32("columns")?.unwrap_or(0) as usize,
                tile: Vec2::new(width as f32, height as f32),
                margin: opt_u32("margin")?.unwrap_or(0),
                spacing: opt_u32("spacing")?.unwrap_or(0),
                count: opt_u32("tilecount")?,
                offset,
            });
        }
        let mut layers = Vec::new();
        let mut object_layers = Vec::new();
        let mut layer_meta = Vec::new();
        let mut sparse = Vec::new();
        let mut bounds: Option<(i64, i64, i64, i64)> = None;
        let mut total_cells = 0usize;
        let mut flattened = Vec::new();
        tiled_layers(
            json.get("layers").and_then(Json::as_array).map(Vec::as_slice).unwrap_or(&[]),
            LayerMeta::default(),
            "",
            tile,
            0,
            &mut flattened,
        )?;
        for (l, name, meta) in flattened {
            if l.get("type").and_then(Json::as_str) == Some("objectgroup") {
                object_layers.push(ObjectLayer::read(l, name, meta, &grid));
                continue;
            }
            if sources.is_empty() {
                // A new Tiled map may retain an all-zero starter grid next to
                // its object layers. Never expose a mutable grid with no texture.
                if !infinite
                    && l.get("data")
                        .and_then(Json::as_array)
                        .is_some_and(|cells| cells.len() == columns * rows && cells.iter().all(|gid| gid.as_u64() == Some(0)))
                {
                    continue;
                }
                return Err(format!("layer '{name}': the map has no tile set"));
            }
            let convert = |v: &Json| -> Result<u32, String> {
                let raw = u32::try_from(v.as_u64().ok_or_else(|| format!("layer '{name}': tile id must be an unsigned integer"))?)
                    .map_err(|_| format!("layer '{name}': tile id is too large"))?;
                Ok(match raw & TILE_ID_MASK {
                    0 => 0,
                    g if g < first => return Err(format!("layer '{name}': tile id {g} precedes the first tileset")),
                    g => {
                        let id = g - first + 1;
                        let set = sets.iter().rfind(|s| s.first <= id).ok_or_else(|| format!("layer '{name}': no tileset for tile {g}"))?;
                        if set.count.is_some_and(|count| id - set.first >= count) {
                            return Err(format!("layer '{name}': tile {g} is outside its tileset"));
                        }
                        id | (raw & flags)
                    }
                })
            };
            if infinite {
                let chunks = l
                    .get("chunks")
                    .and_then(Json::as_array)
                    .ok_or_else(|| format!("layer '{name}': expected uncompressed Tiled chunks"))?;
                let mut cells = HashMap::new();
                for chunk in chunks {
                    let x = chunk.get("x").and_then(Json::as_i64).ok_or("chunk x is missing")?;
                    let y = chunk.get("y").and_then(Json::as_i64).ok_or("chunk y is missing")?;
                    let width = usize::try_from(num(chunk, "width")?).map_err(|_| "chunk width is too large")?;
                    let height = usize::try_from(num(chunk, "height")?).map_err(|_| "chunk height is too large")?;
                    let area = width.checked_mul(height).filter(|n| *n > 0).ok_or("invalid chunk dimensions")?;
                    total_cells =
                        total_cells.checked_add(area).filter(|n| *n <= MAX_TILES).ok_or("infinite map has too many chunk cells")?;
                    let data =
                        chunk.get("data").and_then(Json::as_array).filter(|d| d.len() == area).ok_or("invalid or compressed chunk data")?;
                    let end_x = x.checked_add(i64::try_from(width).map_err(|_| "chunk width is too large")?).ok_or("chunk x overflow")?;
                    let end_y = y.checked_add(i64::try_from(height).map_err(|_| "chunk height is too large")?).ok_or("chunk y overflow")?;
                    bounds = Some(match bounds {
                        Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(end_x), d.max(end_y)),
                        None => (x, y, end_x, end_y),
                    });
                    for (i, value) in data.iter().enumerate() {
                        let tile = convert(value)?;
                        if tile != 0 {
                            cells.insert((x + (i % width) as i64, y + (i / width) as i64), tile);
                        }
                    }
                }
                layers.push((name, Vec::new()));
                layer_meta.push(meta);
                sparse.push(Some(cells));
                continue;
            }
            let data = l.get("data").and_then(Json::as_array).ok_or_else(|| format!("layer '{name}': save the map with CSV layer data"))?;
            if data.len() != columns * rows {
                return Err(format!("layer '{name}' has {} tiles, the map needs {}", data.len(), columns * rows));
            }
            total_cells = total_cells.checked_add(data.len()).filter(|n| *n <= MAX_TILES).ok_or("map has too many tile cells")?;
            let tiles = data.iter().map(convert).collect::<Result<Vec<_>, _>>()?;
            layers.push((name, tiles));
            layer_meta.push(meta);
            sparse.push(None);
        }
        if sources.is_empty() && object_layers.is_empty() {
            return Err("the map has no tile set".into());
        }
        let mut first = (0, 0);
        if let Some((x, y, end_x, end_y)) = bounds {
            first = (x, y);
            columns = usize::try_from(end_x.saturating_sub(x)).map_err(|_| "map width too large")?;
            rows = usize::try_from(end_y.saturating_sub(y)).map_err(|_| "map height too large")?;
        }
        Ok((
            Self {
                columns,
                rows,
                grid,
                set_columns: 0,
                layers,
                object_layers,
                solid,
                sets,
                layer_meta,
                sparse,
                render_order,
                parallax_origin,
                first,
                animations,
            },
            images,
        ))
    }
}

pub(crate) struct LuaTilemap {
    tiles: Tiles,
    textures: Vec<TextureId>,
}

fn layer_index(t: &Tiles, v: Option<String>, what: &str) -> LuaResult<usize> {
    match v {
        None if !t.layers.is_empty() => Ok(0),
        None => Err(rt(format!("{what}: the map has no tile layers"))),
        Some(n) => t.layers.iter().position(|l| l.0 == n).ok_or_else(|| {
            rt(format!("{what}: no layer '{n}' (layers: {})", t.layers.iter().map(|l| l.0.as_str()).collect::<Vec<_>>().join(", ")))
        }),
    }
}

/// Columns and rows in scripts count from 1.
fn cell(t: &Tiles, c: i64, r: i64, what: &str) -> LuaResult<usize> {
    if c < 1 || r < 1 || c > t.columns as i64 || r > t.rows as i64 {
        return Err(rt(format!("{what}: tile ({c}, {r}) is outside of the map ({} x {})", t.columns, t.rows)));
    }
    Ok((r as usize - 1) * t.columns + c as usize - 1)
}

impl UserData for LuaTilemap {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("columns", |_, t| Ok(t.tiles.columns));
        f.add_field_method_get("rows", |_, t| Ok(t.tiles.rows));
        f.add_field_method_get("width", |_, t| Ok(t.tiles.size().x));
        f.add_field_method_get("height", |_, t| Ok(t.tiles.size().y));
        f.add_field_method_get("tile_width", |_, t| Ok(t.tiles.grid.tile().x));
        f.add_field_method_get("tile_height", |_, t| Ok(t.tiles.grid.tile().y));
        f.add_field_method_get("orientation", |_, t| Ok(t.tiles.grid.layout().name()));
        f.add_field_method_get("stagger_axis", |_, t| {
            let grid = &t.tiles.grid;
            Ok(grid.layout().staggers().then_some(if grid.columns_move() { "x" } else { "y" }))
        });
        f.add_field_method_get("stagger_index", |_, t| {
            let grid = &t.tiles.grid;
            Ok(grid.layout().staggers().then_some(if grid.even_moves() { "even" } else { "odd" }))
        });
        f.add_field_method_get("side_length", |_, t| Ok(t.tiles.grid.side()));
        f.add_field_method_get("layers", |_, t| Ok(t.tiles.layers.iter().map(|l| l.0.clone()).collect::<Vec<_>>()));
        f.add_field_method_get("object_layers", |_, t| Ok(t.tiles.object_layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>()));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("objects", |lua, t, (layer, opts): (Value, Option<Table>)| {
            ObjectLayer::resolve(&t.tiles, &layer, "tilemap:objects")?.list(lua, opts)
        });
        m.add_method("object", |lua, t, (layer, key, opts): (Value, Value, Option<Table>)| {
            ObjectLayer::resolve(&t.tiles, &layer, "tilemap:object")?.find(lua, &key, opts)
        });
        m.add_method("get", |_, t, (c, r, layer): (i64, i64, Option<String>)| {
            let l = layer_index(&t.tiles, layer, "tilemap:get")?;
            Ok(match (c.checked_sub(1), r.checked_sub(1)) {
                (Some(c), Some(r)) => t.tiles.get(l, c, r),
                _ => 0,
            })
        });
        m.add_method_mut("set", |_, t, (c, r, tile, layer): (i64, i64, u32, Option<String>)| {
            let l = layer_index(&t.tiles, layer, "tilemap:set")?;
            if !t.tiles.valid_id(tile) {
                return Err(rt(format!("tilemap:set: tile id {tile} is outside the tilesets")));
            }
            if let Some(Some(cells)) = t.tiles.sparse.get_mut(l) {
                let key = (
                    c.checked_sub(1).ok_or_else(|| rt("tilemap:set: column is too small"))?,
                    r.checked_sub(1).ok_or_else(|| rt("tilemap:set: row is too small"))?,
                );
                if tile == 0 {
                    cells.remove(&key);
                } else {
                    if !cells.contains_key(&key) && cells.len() >= MAX_TILES {
                        return Err(rt("tilemap:set: too many tiles"));
                    }
                    cells.insert(key, tile);
                }
                return Ok(());
            }
            let i = cell(&t.tiles, c, r, "tilemap:set")?;
            t.tiles.layers[l].1[i] = tile;
            Ok(())
        });
        cells::add_methods(m);
        m.add_method("solid", |_, t, (c, r): (i64, i64)| {
            Ok(match (c.checked_sub(1), r.checked_sub(1)) {
                (Some(c), Some(r)) => t.tiles.is_solid(c, r),
                _ => false,
            })
        });
        m.add_method_mut("animate", |_, t, (tile, frames, seconds): (u32, Option<Table>, Value)| {
            let what = "tilemap:animate";
            if tile == 0 || !t.tiles.valid_id(tile) {
                return Err(rt(format!("{what}: expected a nonzero tile id in the tilesets, got {tile}")));
            }
            let Some(frames) = frames else {
                t.tiles.animations.remove(&tile);
                return Ok(());
            };
            let frames = frames.sequence_values::<u32>().collect::<LuaResult<Vec<_>>>()?;
            if frames.is_empty() || frames.iter().any(|&id| id == 0 || !t.tiles.valid_id(id)) {
                return Err(rt(format!("{what}: frames must be a list of nonzero tile ids in the tilesets")));
            }
            let time = |v: &Value| Ok::<_, mlua::Error>(f64::from(positive(to_num(v, &format!("{what}: seconds"))?, what)?));
            let times = match &seconds {
                Value::Table(list) => list.clone().sequence_values::<Value>().map(|v| time(&v?)).collect::<LuaResult<Vec<_>>>()?,
                v => vec![time(v)?; frames.len()],
            };
            if times.len() != frames.len() {
                return Err(rt(format!("{what}: {} frames need as many times, got {}", frames.len(), times.len())));
            }
            t.tiles.animations.insert(tile, Animation::new(frames.into_iter().zip(times)));
            Ok(())
        });
        m.add_method_mut("set_solid", |_, t, (tile, on): (u32, bool)| {
            if tile == 0 || !t.tiles.valid_id(tile) {
                return Err(rt(format!("tilemap:set_solid: expected a nonzero tile id in the tilesets, got {tile}")));
            }
            if on {
                t.tiles.solid.insert(tile);
            } else {
                t.tiles.solid.remove(&tile);
            }
            Ok(())
        });
        m.add_method("collide2d", |lua, t, (target, options): (Value, Option<Table>)| {
            let what = "tilemap:collide2d";
            let obj = crate::types::to_parent(&target, what)?.ok_or_else(|| rt(format!("{what}: expected an object")))?;
            let mut body = Body2d::new(BodyKind::Static);
            let (mut scale, mut only_layer) = (1.0, None);
            for pair in options.iter().flat_map(|t| t.pairs::<String, Value>()) {
                let (key, v) = pair?;
                let at = format!("{what}: {key}");
                match key.as_str() {
                    "scale" => scale = positive(to_num(&v, &at)?, &at)?,
                    "layer" => only_layer = Some(to_str(&v, &at)?),
                    "collision_layer" => body.layer = to_str(&v, &at)?,
                    "sensor" => body.sensor = to_bool(&v, &at)?,
                    "friction" => body.friction = non_negative(to_num(&v, &at)?, &at)?,
                    _ => return Err(rt(format!("{what}: unknown key '{key}' (allowed: scale, layer, collision_layer, sensor, friction)"))),
                }
            }
            let only = only_layer.map(|name| layer_index(&t.tiles, Some(name), what)).transpose()?;
            let range = t.tiles.runtime_layers(only);
            with(lua, |w| {
                if w.scene.get(obj).ok_or_else(dead)?.body.is_some() {
                    return Err(rt(format!("{what}: remove the 3D body before baking a tile map")));
                }
                body.colliders = crate::untimed(|| t.tiles.collider_parts(range, scale)).map_err(|e| rt(format!("{what}: {e}")))?;
                let count = body.colliders.len();
                crate::physics2d::place_body(w, obj, (count != 0).then_some(body), what)?;
                Ok(count)
            })
        });
        m.add_method("move", |lua, t, (Num(x), Num(y), Num(w), Num(h), Num(dx), Num(dy)): (Num, Num, Num, Num, Num, Num)| {
            let size = Vec2::new(positive(w, "tilemap:move: width")?, positive(h, "tilemap:move: height")?);
            let (p, hits) = t.tiles.slide(Vec2::new(x, y), size, Vec2::new(dx, dy)).map_err(rt)?;
            let out = lua.create_table()?;
            for (k, v) in [("left", hits.left), ("right", hits.right), ("up", hits.up), ("down", hits.down)] {
                out.set(k, v)?;
            }
            Ok((p.x, p.y, out))
        });
        m.add_meta_method(MetaMethod::ToString, |_, t, ()| Ok(format!("Tilemap({} x {})", t.tiles.columns, t.tiles.rows)));
    }
}

/// `layers = { { name = "ground", data = {...} }, { name = "walls", data = {...} } }`: drawn in this order. The form
/// `{ ground = {...} }` is accepted for one layer only (a table of names has no order).
fn layer_list(l: &Table) -> LuaResult<Vec<(String, Table)>> {
    let list = l.raw_len();
    if list > 0 {
        let mut out = Vec::with_capacity(list);
        for (i, v) in l.clone().sequence_values::<Value>().enumerate() {
            let Value::Table(t) = v? else {
                return Err(rt(format!("Tilemap.new: layers[{}] must be {{ name = \"...\", data = {{...}} }}", i + 1)));
            };
            let name: Option<String> = t.get("name")?;
            let data: Option<Table> = t.get("data")?;
            match (name, data) {
                (Some(n), Some(d)) => out.push((n, d)),
                _ => return Err(rt(format!("Tilemap.new: layers[{}] needs a name and data", i + 1))),
            }
        }
        return Ok(out);
    }
    let mut out = Vec::new();
    for pair in l.pairs::<String, Table>() {
        out.push(pair?);
    }
    if out.len() > 1 {
        let names: Vec<&str> = out.iter().map(|o| o.0.as_str()).collect();
        return Err(rt(format!(
            "Tilemap.new: layers {{ {} = ... }} have no order; give them as a list: layers = {{ {{ name = \"{}\", data = ... }}, ... }}",
            names.join(", "),
            names[0]
        )));
    }
    Ok(out)
}

fn new(lua: &Lua, opts: Table) -> LuaResult<LuaTilemap> {
    let mut t = Tiles::default();
    let (mut texture, mut data, mut layers) = (None, None, Vec::new());
    let (mut tile, mut art, mut side) = (Vec2::splat(16.0), None, 0.0);
    let (mut orientation, mut axis, mut index) = (None, None, None);
    let size = |v: &Value, at: &str| -> LuaResult<Vec2> {
        let size = if matches!(v, Value::Number(_) | Value::Integer(_)) { Vec2::splat(to_num(v, at)?) } else { to_vec2(v, at)? };
        positive(size.min_element(), at)?;
        Ok(size)
    };
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("Tilemap.new: {k}");
        match (k.as_str(), v) {
            ("texture", v) => texture = Some(with(lua, |w| crate::draw::texture_of(w, &v, &at))?),
            ("tile", v) => tile = size(&v, &at)?,
            ("art", v) => art = Some(size(&v, &at)?),
            ("orientation", v) => orientation = Some(to_str(&v, &at)?),
            ("stagger_axis", v) => axis = Some(to_str(&v, &at)?),
            ("stagger_index", v) => index = Some(to_str(&v, &at)?),
            ("side_length", v) => side = to_num(&v, &at)?,
            ("columns", v) => t.columns = positive(to_num(&v, &at)?, &at)? as usize,
            ("set_columns", v) => t.set_columns = positive(to_num(&v, &at)?, &at)? as usize,
            ("solid", Value::Table(s)) => t.solid = s.sequence_values::<u32>().collect::<LuaResult<_>>()?,
            ("data", Value::Table(d)) => data = Some(d),
            ("layers", Value::Table(l)) => layers = layer_list(&l)?,
            (k, _) => {
                return Err(rt(format!(
                    "Tilemap.new: bad option '{k}' (texture, tile, art, columns, set_columns, solid, data, layers, orientation, \
                     stagger_axis, stagger_index, side_length)"
                )));
            }
        }
    }
    let texture = texture.ok_or_else(|| rt("Tilemap.new: needs a texture"))?;
    if let Some(d) = data {
        layers.insert(0, ("main".into(), d));
    }
    if t.columns == 0 || layers.is_empty() {
        return Err(rt("Tilemap.new: needs columns and data (or layers)"));
    }
    for (name, d) in layers {
        let tiles = d.sequence_values::<u32>().collect::<LuaResult<Vec<_>>>()?;
        let rows = tiles.len() / t.columns;
        if tiles.is_empty() || tiles.len() % t.columns != 0 || tiles.len() > MAX_TILES || (t.rows != 0 && rows != t.rows) {
            return Err(rt(format!(
                "Tilemap.new: layer '{name}' has {} tiles, that are no full rows of {} (or not as many as before)",
                tiles.len(),
                t.columns
            )));
        }
        t.rows = rows;
        t.layers.push((name, tiles));
    }
    t.grid = TileGrid::from_tiled(orientation.as_deref(), tile, t.rows, axis.as_deref(), index.as_deref(), side)
        .map_err(|e| rt(format!("Tilemap.new: {e}")))?;
    if let Some(art) = art {
        t.sets.push(TileSet { first: 1, columns: t.set_columns, tile: art, margin: 0, spacing: 0, count: None, offset: Vec2::ZERO });
    }
    Ok(LuaTilemap { tiles: t, textures: vec![texture] })
}

fn load(lua: &Lua, path: String) -> LuaResult<LuaTilemap> {
    let err = |e: String| rt(format!("Tilemap.load(\"{path}\"): {e}"));
    let path = with(lua, |w| crate::resolve_id(w, &path).and_then(|p| vfs::game_relative(&p)).map_err(err))?;
    let read = |path: &str| -> LuaResult<Json> {
        let full = with(lua, |w| w.assets.resolve(path).map_err(err))?;
        crate::untimed(|| {
            let text = vfs::read_string(&full).map_err(err)?;
            serde_json::from_str(&text).map_err(|e| err(format!("'{path}': {e}")))
        })
    };
    let mut json = read(&path)?;
    if let Some(sets) = json.get_mut("tilesets").and_then(Json::as_array_mut) {
        for set in sets {
            let mut owner = path.clone();
            if let Some(source) = set.get("source") {
                let source = source.as_str().ok_or_else(|| err("tileset source must be a file path".into()))?;
                let first = set.get("firstgid").cloned().ok_or_else(|| err("external tileset has no firstgid".into()))?;
                owner = vfs::asset_relative(&path, source).map_err(err)?;
                let mut external = read(&owner)?;
                let object = external.as_object_mut().ok_or_else(|| err(format!("tileset '{owner}' must be a JSON object")))?;
                object.insert("firstgid".into(), first);
                *set = external;
            }
            if let Some(image) = set.get_mut("image")
                && let Some(name) = image.as_str()
            {
                *image = Json::String(vfs::asset_relative(&owner, name).map_err(err)?);
            }
        }
    }
    let (mut tiles, images) = crate::untimed(|| Tiles::from_tiled(&json)).map_err(err)?;
    let mut textures = Vec::with_capacity(images.len());
    with(lua, |w| {
        for (set, image) in tiles.sets.iter_mut().zip(images) {
            let texture = crate::untimed(|| w.assets.load_texture(&image)).map_err(err)?;
            let data = w.assets.texture(texture).ok_or_else(|| err(format!("texture '{image}' could not be read")))?;
            let (columns, rows) = set.atlas_grid(data.width, data.height);
            let capacity = u32::try_from(columns.saturating_mul(rows)).unwrap_or(u32::MAX);
            if columns == 0 || rows == 0 || set.count.is_some_and(|n| n > capacity) {
                return Err(err(format!("tiles in '{image}' do not fit the atlas (check tile size, margin, spacing and columns)")));
            }
            set.columns = columns;
            set.count.get_or_insert(capacity);
            textures.push(texture);
        }
        tiles.validate_loaded_ids().map_err(err)?;
        for texture in &textures {
            w.assets.pin_texture(*texture);
        }
        Ok(())
    })?;
    Ok(LuaTilemap { tiles, textures })
}

/// `draw.tilemap(map, x, y, { scale, layer, color, filter })`: only the tiles on the screen are drawn.
fn draw(lua: &Lua, (map, x, y, opts): (mlua::UserDataRef<LuaTilemap>, Value, Value, Option<Table>)) -> LuaResult<()> {
    // A NaN position would put every tile on the screen.
    let (x, y) = (to_num(&x, "draw.tilemap x")?, to_num(&y, "draw.tilemap y")?);
    let (mut scale, mut layer, mut color, mut nearest) = (1.0, None, Color::WHITE, None);
    for pair in opts.iter().flat_map(|t| t.pairs::<String, Value>()) {
        let (k, v) = pair?;
        let at = format!("draw.tilemap: {k}");
        match k.as_str() {
            "scale" => scale = positive(to_num(&v, &at)?, &at)?,
            "layer" => layer = Some(layer_index(&map.tiles, Some(to_str(&v, &at)?), "draw.tilemap")?),
            "color" => color = to_color(&v, &at)?,
            "filter" => nearest = Some(to_filter(&v, &at)? == spark_core::TextureFilter::Nearest),
            _ => return Err(rt(format!("draw.tilemap: unknown option '{k}' (allowed: scale, layer, color, filter)"))),
        }
    }
    let t = &map.tiles;
    with(lua, |w| {
        // The part of the map on the screen (the corners of the screen in map coordinates).
        let inverse = w.canvas.transform().inverse();
        if !inverse.is_finite() {
            return Err(rt("draw.tilemap: drawing transform is not invertible"));
        }
        let screen = w.canvas.size();
        let corners = [Vec2::ZERO, Vec2::new(screen.x, 0.0), screen, Vec2::new(0.0, screen.y)].map(|c| inverse.transform_point2(c));
        let camera = inverse.transform_point2(screen * 0.5);
        let view_min = corners.into_iter().fold(Vec2::splat(f32::INFINITY), Vec2::min);
        let view_max = corners.into_iter().fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
        let anchor = Vec2::new(x, y);
        let parallax_origin = anchor + t.parallax_origin * scale;
        let tile = t.grid.tile();
        let (art_min, art_max) = t
            .sets
            .iter()
            .map(|set| t.grid.reach_of(set.tile, set.offset))
            .fold((Vec2::ZERO, tile), |(lo, hi), (min, max)| (lo.min(min), hi.max(max)));
        // Every map of a frame shows the same moment, and a pause stops the water too.
        let time = w.time.elapsed;
        let sizes: Vec<_> =
            map.textures.iter().map(|&tex| w.assets.texture(tex).map(|img| Vec2::new(img.width as f32, img.height as f32))).collect();
        let nearest = nearest.unwrap_or(w.canvas.nearest);
        // How far inside its picture a tile samples: filtering at the edge would mix in the next picture of the image, and a
        // map that is drawn smaller uses mip levels, whose texels are larger.
        let shown = w.canvas.transform().matrix2.determinant().abs().sqrt() * scale * w.canvas.layer_pixel_scale().min_element();
        let mip = if shown > 0.0 { shown.recip().log2().ceil().clamp(0.0, 8.0).exp2() } else { 1.0 };
        let inset = if nearest && mip <= 1.0 { 0.02 } else { 0.5 * mip };
        for l in t.runtime_layers(layer) {
            let meta = t.layer_meta.get(l).copied().unwrap_or_default();
            if !meta.visible || meta.opacity <= 0.0 {
                continue;
            }
            let origin = anchor + meta.offset * scale + (camera - parallax_origin) * (Vec2::ONE - meta.parallax);
            // The boxes of the cells whose pictures may be on the screen.
            let lo = (view_min - origin) / scale - art_max + tile;
            let hi = (view_max - origin) / scale - art_min;
            // Beyond this a float no longer tells one cell from the next.
            if !origin.is_finite() || !lo.is_finite() || !hi.is_finite() || lo.abs().max(hi.abs()).max_element() > 1e15 {
                return Err(rt("draw.tilemap: view exceeds the coordinate range"));
            }
            let mut cells: Vec<TileCell>;
            let sparse = t.sparse.get(l).and_then(Option::as_ref);
            let across = ((hi - lo) / tile + 2.0).element_product();
            if let Some(sparse) = sparse.filter(|s| across > s.len() as f32) {
                cells = sparse
                    .keys()
                    .copied()
                    .filter(|&c| {
                        let at = t.grid.origin(c);
                        at.cmplt(hi).all() && (at + tile).cmpgt(lo).all()
                    })
                    .collect();
                cells.sort_unstable_by_key(|&cell| t.draw_key(cell));
            } else {
                let mut runs = t.grid.visible(lo, hi, t.extent(l));
                let order = t.render_order;
                let square = t.grid.layout() == TileLayout::Orthogonal;
                if square && order.up {
                    runs.reverse();
                }
                cells = Vec::with_capacity(runs.iter().map(|r| r.count as usize).sum());
                for run in runs {
                    if square && order.left { cells.extend(run.cells().rev()) } else { cells.extend(run.cells()) }
                }
            }
            if cells.is_empty() {
                continue;
            }
            // Shadow lights: the solid cells of this layer block them. Cells are merged into long walls first, the same way
            // `collide2d` merges them, so a wall is a few edges instead of four per cell.
            if w.canvas.has_shadow_lights() && !t.solid.is_empty() {
                let mut walls: Vec<TileCell> = cells.iter().copied().filter(|&(c, r)| t.solid.contains(&t.get(l, c, r))).collect();
                let edges = if t.grid.layout() == TileLayout::Orthogonal {
                    walls.sort_unstable_by_key(|&(c, r)| (r, c));
                    let rows: Vec<_> = walls.iter().map(|&(c, r)| (r, c)).collect();
                    let mut edges = Vec::new();
                    for ((x0, x1), (y0, y1)) in collide::merge_cells(&rows).map_err(rt)? {
                        let (a, b) = (Vec2::new(x0 as f32, y0 as f32) * tile, Vec2::new(x1 as f32, y1 as f32) * tile);
                        let corners = [a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)];
                        edges.extend((0..4).map(|i| [corners[i], corners[(i + 1) % 4]]));
                        if edges.len() >= spark_core::canvas::MAX_OCCLUDERS_2D {
                            break;
                        }
                    }
                    edges
                } else {
                    t.grid.borders(&walls)
                };
                let edges: Vec<_> = edges.into_iter().map(|e| e.map(|p| origin + p * scale)).collect();
                if !edges.is_empty() {
                    w.canvas.add_occluders(&edges);
                }
            }
            let tint = multiply(color, meta.tint);
            let tint = tint.with_alpha(tint.a * meta.opacity).to_linear();
            let mut emit = |c: i64, r: i64| {
                let raw = t.raw(l, c, r);
                let id = raw & TILE_ID_MASK;
                let id = if t.animations.is_empty() { id } else { t.animations.get(&id).and_then(|a| a.at(time)).unwrap_or(id) };
                if id == 0 {
                    return;
                }
                let set_index = if t.sets.is_empty() {
                    0
                } else if let Some(i) = t.tileset(id) {
                    i
                } else {
                    return;
                };
                let set = t.sets.get(set_index);
                let Some(size) = sizes[set_index] else { return };
                let i = (id - set.map_or(1, |set| set.first)) as usize;
                let tile_size = set.map_or(tile, |set| set.tile);
                let margin = set.map_or(0, |set| set.margin) as f32;
                let spacing = set.map_or(0, |set| set.spacing) as f32;
                let columns = set.map_or(t.set_columns, |set| set.columns);
                let columns = if columns > 0 { columns } else { (size.x / tile_size.x).floor().max(1.0) as usize };
                let region = Vec2::new(
                    margin + (i % columns) as f32 * (tile_size.x + spacing),
                    margin + (i / columns) as f32 * (tile_size.y + spacing),
                );
                let picture = t.grid.picture(tile_size, set.map_or(Vec2::ZERO, |set| set.offset), raw);
                let pos = origin + t.grid.origin((c, r)) * scale;
                let positions = picture.corners.map(|p| pos + p * scale);
                if !positions[0].is_finite() || !positions[2].is_finite() {
                    return;
                }
                let inset = Vec2::splat(inset).min(tile_size * 0.25);
                let uvs = picture.parts.map(|part| (region + (part * tile_size).clamp(inset, tile_size - inset)) / size);
                w.canvas.quad_linear(positions, uvs, tint, CanvasTexture::Texture(map.textures[set_index]), nearest);
            };
            for (c, r) in cells {
                emit(c, r);
            }
        }
        Ok(())
    })
}

pub(crate) fn install(lua: &Lua, g: &Table) -> LuaResult<()> {
    let t = lua.create_table()?;
    t.set("new", lua.create_function(new)?)?;
    t.set("load", lua.create_function(load)?)?;
    g.set("Tilemap", t)?;
    let d: Table = g.get("draw")?;
    d.set("tilemap", lua.create_function(draw)?)?;
    d.set(
        "pixel_camera",
        lua.create_function(|lua, (Num(x), Num(y), ONum(zoom)): (Num, Num, ONum)| {
            let zoom = positive(zoom.unwrap_or(1.0), "draw.pixel_camera: zoom")?;
            with(lua, |w| {
                let pixels = w.canvas.layer_pixel_scale();
                let offset = w.canvas.size() * 0.5 - Vec2::new(x, y) * zoom;
                let mut transform =
                    w.canvas.transform() * spark_core::glam::Affine2::from_scale_angle_translation(Vec2::splat(zoom), 0.0, offset);
                transform.translation = (transform.translation * pixels).round() / pixels;
                if !transform.is_finite() {
                    return Err(rt("draw.pixel_camera: transform exceeds the coordinate range"));
                }
                w.canvas.set_transform(transform);
                w.canvas.nearest = true;
                Ok(())
            })
        })?,
    )?;
    d.set(
        "camera",
        lua.create_function(|lua, (Num(x), Num(y), ONum(zoom), ONum(rotation)): (Num, Num, ONum, ONum)| {
            let zoom = positive(zoom.unwrap_or(1.0), "draw.camera: zoom")?;
            with(lua, |w| {
                let center = w.canvas.size() * 0.5;
                w.canvas.translate(center);
                w.canvas.rotate(-rotation.unwrap_or(0.0));
                w.canvas.scale_by(Vec2::splat(zoom));
                w.canvas.translate(Vec2::new(-x, -y));
                Ok(())
            })
        })?,
    )
}
