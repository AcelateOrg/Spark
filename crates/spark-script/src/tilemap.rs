//! `Tilemap`: 2D levels of tiles, drawn with `draw.tilemap` or baked to a static XY body.

mod objects;

use std::collections::{BTreeMap, HashMap, HashSet};

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::Value as Json;
use spark_core::canvas::CanvasTexture;
use spark_core::{Body2d, BodyKind, ColliderPart2d, Color, Shape2d, TextureId, Vec2, vfs};

use self::objects::ObjectLayer;
use crate::convert::*;

/// Most tiles of a map.
const MAX_TILES: usize = 4_000_000;
/// Compound geometry of one static body. Maps above this can bake layers into separate bodies.
const MAX_COLLISION_PARTS: usize = 32_768;
/// Half-tile steps of one `tilemap:move` (a move of 5000 tiles).
const MAX_MOVE_STEPS: f32 = 10_000.0;
/// Steps times tiles under the box of one `tilemap:move`.
const MAX_MOVE_WORK: f32 = 2_000_000.0;
const TILE_ID_MASK: u32 = 0x0fff_ffff;
const FLIP_H: u32 = 0x8000_0000;
const FLIP_V: u32 = 0x4000_0000;
const FLIP_D: u32 = 0x2000_0000;

/// One grid of tiles; 0 is empty, `n` is the n-th tile of the set (from 1, row by row).
#[derive(Clone, Debug, Default, PartialEq)]
struct Tiles {
    columns: usize,
    rows: usize,
    tile: Vec2,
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

    /// The diagonal flag swaps the artwork's dimensions, without moving its bottom-left anchor.
    fn artwork(&self, cell: Vec2, diagonal: bool) -> (Vec2, Vec2) {
        let size = if diagonal { Vec2::new(self.tile.y, self.tile.x) } else { self.tile };
        (self.offset + Vec2::new(0.0, cell.y - size.y), size)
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

/// What a moving box touched.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Hits {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
}

/// One merged solid rectangle in cell coordinates: `((x0, x1), (y0, y1))` with exclusive ends.
type CellRect = ((i64, i64), (i64, i64));

/// Merges solid cells `(row, column)`, sorted by row then column, into as few axis-aligned rectangles as possible:
/// horizontal runs first, then identical runs in adjacent rows. Collision baking and the shadow occluders of
/// `draw.tilemap` both use this one merge.
fn merge_cells(cells: &[(i64, i64)]) -> Result<Vec<CellRect>, String> {
    let mut rects = Vec::new();
    let mut active = BTreeMap::<(i64, i64), (i64, i64)>::new();
    for row in cells.chunk_by(|a, b| a.0 == b.0) {
        let y = row[0].0;
        let y1 = y.checked_add(1).ok_or("row is too large")?;
        let mut next = BTreeMap::new();
        for run in row.chunk_by(|a, b| a.1.checked_add(1) == Some(b.1)) {
            let key = (run[0].1, run[run.len() - 1].1.checked_add(1).ok_or("column is too large")?);
            let mut start = y;
            if let Some(old) = active.remove(&key) {
                if old.1 == y {
                    start = old.0
                } else {
                    rects.push((key, old));
                }
            }
            next.insert(key, (start, y1));
        }
        for (x, ys) in active {
            rects.push((x, ys));
        }
        active = next;
    }
    for (x, ys) in active {
        rects.push((x, ys));
    }
    Ok(rects)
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

    fn is_solid(&self, c: i64, r: i64) -> bool {
        !self.solid.is_empty() && self.runtime_layers(None).any(|l| self.solid.contains(&self.get(l, c, r)))
    }

    /// Merge horizontal runs of solid cells, then join identical runs in adjacent rows. Graphics flips,
    /// parallax and tileset artwork offsets never affect the grid. Layer/group offsets do.
    fn collider_parts(&self, layers: impl Iterator<Item = usize>, scale: f32) -> Result<Vec<ColliderPart2d>, String> {
        let mut parts = Vec::new();
        for l in layers {
            let offset = self.layer_meta.get(l).copied().unwrap_or_default().offset;
            let solid = |id| self.solid.contains(&(id & TILE_ID_MASK));
            let cells: Vec<(i64, i64)> = if let Some(Some(sparse)) = self.sparse.get(l) {
                let mut cells: Vec<_> = sparse.iter().filter_map(|(&(x, y), &id)| solid(id).then_some((y, x))).collect();
                cells.sort_unstable();
                cells
            } else {
                self.layers[l]
                    .1
                    .iter()
                    .enumerate()
                    .filter(|&(_, &id)| solid(id))
                    .map(|(i, _)| ((i / self.columns) as i64, (i % self.columns) as i64))
                    .collect()
            };
            for (x, ys) in merge_cells(&cells)? {
                let center = |a: i64, b: i64, tile: f32, offset: f32| {
                    ((a as f64 * 0.5 + b as f64 * 0.5) * f64::from(tile) + f64::from(offset)) * f64::from(scale)
                };
                let size =
                    self.tile * scale * Vec2::new((i128::from(x.1) - i128::from(x.0)) as f32, (i128::from(ys.1) - i128::from(ys.0)) as f32);
                let position = Vec2::new(center(x.0, x.1, self.tile.x, offset.x) as f32, center(ys.0, ys.1, self.tile.y, offset.y) as f32);
                let shape = Shape2d::Box { size };
                let (min, max) = (position - size * 0.5, position + size * 0.5);
                if !shape.is_valid() || !min.is_finite() || !max.is_finite() || !max.cmpgt(min).all() {
                    return Err("tile collision rectangles cannot be represented at this scale and offset".into());
                }
                if parts.len() == MAX_COLLISION_PARTS {
                    return Err(format!("over {MAX_COLLISION_PARTS} tile collision rectangles; bake smaller maps or separate layers"));
                }
                parts.push(ColliderPart2d { shape, position, rotation: 0.0 });
            }
        }
        Ok(parts)
    }

    /// A solid tile touches the open box.
    fn blocked(&self, min: Vec2, max: Vec2) -> bool {
        self.runtime_layers(None).any(|layer| {
            let offset = self.layer_meta.get(layer).copied().unwrap_or_default().offset;
            let lo = ((min - offset) / self.tile).floor();
            let hi = ((max - offset) / self.tile).ceil();
            (lo.y as i64..hi.y as i64).any(|r| (lo.x as i64..hi.x as i64).any(|c| self.solid.contains(&self.get(layer, c, r))))
        })
    }

    /// Boundary of the first tile hit by an axis-aligned step, including layer offsets.
    fn blocking_edge(&self, p: Vec2, size: Vec2, delta: f32, axis: usize) -> Option<f32> {
        let mut next = p;
        next[axis] += delta;
        let mut edge: Option<f32> = None;
        for layer in self.runtime_layers(None) {
            let offset = self.layer_meta.get(layer).copied().unwrap_or_default().offset;
            let lo = ((next - offset) / self.tile).floor();
            let hi = ((next + size - offset) / self.tile).ceil();
            for r in lo.y as i64..hi.y as i64 {
                for c in lo.x as i64..hi.x as i64 {
                    if !self.solid.contains(&self.get(layer, c, r)) {
                        continue;
                    }
                    let tile_min = offset + Vec2::new(c as f32 * self.tile.x, r as f32 * self.tile.y);
                    let candidate = if delta > 0.0 { tile_min[axis] - size[axis] } else { tile_min[axis] + self.tile[axis] };
                    if (candidate - p[axis]) * delta < -1e-4 || (candidate - p[axis]).abs() > delta.abs() + 1e-3 {
                        continue;
                    }
                    edge = Some(match edge {
                        Some(previous) if delta > 0.0 => previous.min(candidate),
                        Some(previous) => previous.max(candidate),
                        None => candidate,
                    });
                }
            }
        }
        edge
    }

    /// Moves a box (top-left `at`) by `by`, one axis after the other, and stops at solid tiles.
    fn slide(&self, at: Vec2, size: Vec2, by: Vec2) -> Result<(Vec2, Hits), String> {
        let (mut p, mut hits) = (at, Hits::default());
        // Never further than half a tile at once: nothing is skipped. A move of thousands of tiles in one call (or a box
        // of thousands of tiles) is a mistake, not something to do slowly or to cut short.
        let steps = ((by.abs() / self.tile).max_element() * 2.0).ceil().max(1.0);
        let cells = ((size / self.tile).ceil() + 1.0).element_product();
        if steps > MAX_MOVE_STEPS || steps * cells * self.layers.len().max(1) as f32 > MAX_MOVE_WORK {
            return Err(format!(
                "tilemap:move: moving {} x {} by ({}, {}) on tiles of {} x {} is too much for one call; move less at once",
                size.x, size.y, by.x, by.y, self.tile.x, self.tile.y
            ));
        }
        let d = by / steps;
        for _ in 0..steps as usize {
            let x = Vec2::new(p.x + d.x, p.y);
            if d.x != 0.0 && self.blocked(x, x + size) {
                // Flush with the tile.
                let edge = self.blocking_edge(p, size, d.x, 0).unwrap_or(p.x);
                let flush = Vec2::new(edge, p.y);
                if !self.blocked(flush, flush + size) && (edge - p.x).abs() <= d.x.abs() + 1e-3 {
                    p = flush;
                }
                if d.x > 0.0 { hits.right = true } else { hits.left = true }
            } else {
                p = x;
            }
            let y = Vec2::new(p.x, p.y + d.y);
            if d.y != 0.0 && self.blocked(y, y + size) {
                let edge = self.blocking_edge(p, size, d.y, 1).unwrap_or(p.y);
                let flush = Vec2::new(p.x, edge);
                if !self.blocked(flush, flush + size) && (edge - p.y).abs() <= d.y.abs() + 1e-3 {
                    p = flush;
                }
                if d.y > 0.0 { hits.down = true } else { hits.up = true }
            } else {
                p = y;
            }
        }
        Ok((p, hits))
    }

    /// A Tiled JSON map with uncompressed tile layers and embedded image tilesets.
    fn from_tiled(json: &Json) -> Result<(Self, Vec<String>), String> {
        let num = |v: &Json, k: &str| v.get(k).and_then(Json::as_u64).ok_or_else(|| format!("'{k}' is missing"));
        if json.get("orientation").and_then(Json::as_str).is_some_and(|s| s != "orthogonal") {
            return Err("only orthogonal Tiled maps are currently supported".into());
        }
        let infinite = json.get("infinite").and_then(Json::as_bool) == Some(true);
        let (mut columns, mut rows) = (
            usize::try_from(num(json, "width")?).map_err(|_| "map width is too large")?,
            usize::try_from(num(json, "height")?).map_err(|_| "map height is too large")?,
        );
        let dim = |value: u64| u32::try_from(value).map_err(|_| "tile dimensions are too large");
        let tile = Vec2::new(dim(num(json, "tilewidth")?)? as f32, dim(num(json, "tileheight")?)? as f32);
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
                object_layers.push(ObjectLayer::read(l, name, meta));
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
                        id | (raw & (FLIP_H | FLIP_V | FLIP_D))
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
        if let Some((x, y, end_x, end_y)) = bounds {
            columns = usize::try_from(end_x.saturating_sub(x)).map_err(|_| "map width too large")?;
            rows = usize::try_from(end_y.saturating_sub(y)).map_err(|_| "map height too large")?;
        }
        Ok((
            Self {
                columns,
                rows,
                tile,
                set_columns: 0,
                layers,
                object_layers,
                solid,
                sets,
                layer_meta,
                sparse,
                render_order,
                parallax_origin,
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
        f.add_field_method_get("width", |_, t| Ok(t.tiles.columns as f32 * t.tiles.tile.x));
        f.add_field_method_get("height", |_, t| Ok(t.tiles.rows as f32 * t.tiles.tile.y));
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
        m.add_method("cell", |_, t, (Num(x), Num(y)): (Num, Num)| {
            let p = (Vec2::new(x, y) / t.tiles.tile).floor();
            Ok(((p.x as i64).saturating_add(1), (p.y as i64).saturating_add(1)))
        });
        m.add_method("solid", |_, t, (c, r): (i64, i64)| {
            Ok(match (c.checked_sub(1), r.checked_sub(1)) {
                (Some(c), Some(r)) => t.tiles.is_solid(c, r),
                _ => false,
            })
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
        // `variants[mask]` maps an eight-neighbour mask to an atlas tile. The
        // changed cell and its neighbours are recomputed from one snapshot.
        m.add_method_mut("autotile", |_, t, (c, r, connected, variants, layer): (i64, i64, Table, Table, Option<String>)| {
            let l = layer_index(&t.tiles, layer, "tilemap:autotile")?;
            let x = c.checked_sub(1).ok_or_else(|| rt("tilemap:autotile: column is too small"))?;
            let y = r.checked_sub(1).ok_or_else(|| rt("tilemap:autotile: row is too small"))?;
            let mut family: HashSet<u32> = connected.sequence_values::<u32>().collect::<LuaResult<_>>()?;
            if family.iter().any(|&id| id == 0 || !t.tiles.valid_id(id)) {
                return Err(rt("tilemap:autotile: connected tile ids must be nonzero and in the tilesets"));
            }
            let mut rules = HashMap::new();
            for entry in variants.pairs::<u32, u32>() {
                let (mask, id) = entry?;
                if mask > 255 || id == 0 || !t.tiles.valid_id(id) {
                    return Err(rt("tilemap:autotile: masks must be 0..255 and tile ids must be nonzero and in the tilesets"));
                }
                family.insert(id);
                rules.insert(mask, id);
            }
            let offsets = [(0i64, -1i64), (1, 0), (0, 1), (-1, 0), (1, -1), (1, 1), (-1, 1), (-1, -1)];
            let mut edits = Vec::new();
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (Some(cx), Some(cy)) = (x.checked_add(dx), y.checked_add(dy)) else { continue };
                    if !family.contains(&t.tiles.get(l, cx, cy)) {
                        continue;
                    }
                    let mut mask = 0u32;
                    for (bit, (ox, oy)) in offsets.iter().enumerate() {
                        if let (Some(nx), Some(ny)) = (cx.checked_add(*ox), cy.checked_add(*oy))
                            && family.contains(&t.tiles.get(l, nx, ny))
                        {
                            mask |= 1 << bit;
                        }
                    }
                    let tile = *rules.get(&mask).ok_or_else(|| rt(format!("tilemap:autotile: no variant for mask {mask}")))?;
                    edits.push((cx, cy, tile));
                }
            }
            for &(cx, cy, tile) in &edits {
                if let Some(Some(sparse)) = t.tiles.sparse.get_mut(l) {
                    sparse.insert((cx, cy), tile);
                } else {
                    t.tiles.layers[l].1[cy as usize * t.tiles.columns + cx as usize] = tile;
                }
            }
            Ok(edits.len())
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
    let mut t = Tiles { tile: Vec2::splat(16.0), ..Default::default() };
    let (mut texture, mut data, mut layers) = (None, None, Vec::new());
    for pair in opts.pairs::<String, Value>() {
        let (k, v) = pair?;
        let at = format!("Tilemap.new: {k}");
        match (k.as_str(), v) {
            ("texture", v) => texture = Some(with(lua, |w| crate::draw::texture_of(w, &v, &at))?),
            ("tile", v) => t.tile = Vec2::splat(positive(to_num(&v, &at)?, &at)?),
            ("columns", v) => t.columns = positive(to_num(&v, &at)?, &at)? as usize,
            ("set_columns", v) => t.set_columns = positive(to_num(&v, &at)?, &at)? as usize,
            ("solid", Value::Table(s)) => t.solid = s.sequence_values::<u32>().collect::<LuaResult<_>>()?,
            ("data", Value::Table(d)) => data = Some(d),
            ("layers", Value::Table(l)) => layers = layer_list(&l)?,
            (k, _) => return Err(rt(format!("Tilemap.new: bad option '{k}' (texture, tile, columns, set_columns, solid, data, layers)"))),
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
        let (art_min, art_max) = t
            .sets
            .iter()
            .flat_map(|set| [set.artwork(t.tile, false), set.artwork(t.tile, true)])
            .fold((Vec2::ZERO, t.tile), |(lo, hi), (pos, size)| (lo.min(pos), hi.max(pos + size)));
        let sizes: Vec<_> =
            map.textures.iter().map(|&tex| w.assets.texture(tex).map(|img| Vec2::new(img.width as f32, img.height as f32))).collect();
        let nearest = nearest.unwrap_or(w.canvas.nearest);
        for l in t.runtime_layers(layer) {
            let meta = t.layer_meta.get(l).copied().unwrap_or_default();
            if !meta.visible || meta.opacity <= 0.0 {
                continue;
            }
            let origin = anchor + meta.offset * scale + (camera - parallax_origin) * (Vec2::ONE - meta.parallax);
            let mut lo = (((view_min - origin) / scale - art_max) / t.tile).floor() + 1.0;
            let mut hi = (((view_max - origin) / scale - art_min) / t.tile).ceil();
            if !origin.is_finite() || !lo.is_finite() || !hi.is_finite() {
                return Err(rt("draw.tilemap: view exceeds the coordinate range"));
            }
            if !matches!(t.sparse.get(l), Some(Some(_))) {
                lo = lo.max(Vec2::ZERO);
                hi = hi.min(Vec2::new(t.columns as f32, t.rows as f32));
            }
            let (left, top, right, bottom) = (lo.x as i64, lo.y as i64, hi.x as i64, hi.y as i64);
            let area = (right.saturating_sub(left).max(0) as u64).saturating_mul(bottom.saturating_sub(top).max(0) as u64);
            if area == 0 {
                continue;
            }
            // Shadow lights: the solid cells of this layer block them. Cells are merged into long rectangles first,
            // the same way `collide2d` merges them, so a wall is a few edges instead of four per cell.
            if w.canvas.has_shadow_lights() {
                let mut cells = Vec::new();
                for r in top..bottom {
                    for c in left..right {
                        if t.solid.contains(&t.get(l, c, r)) {
                            cells.push((r, c));
                        }
                    }
                }
                let rects = merge_cells(&cells).map_err(rt)?;
                let mut edges = Vec::with_capacity(rects.len() * 4);
                for ((x0, x1), (y0, y1)) in rects {
                    let min = origin + Vec2::new(x0 as f32, y0 as f32) * t.tile * scale;
                    let max = origin + Vec2::new(x1 as f32, y1 as f32) * t.tile * scale;
                    edges.extend([
                        [min, Vec2::new(max.x, min.y)],
                        [Vec2::new(max.x, min.y), max],
                        [max, Vec2::new(min.x, max.y)],
                        [Vec2::new(min.x, max.y), min],
                    ]);
                    if edges.len() >= spark_core::canvas::MAX_OCCLUDERS_2D {
                        break;
                    }
                }
                if !edges.is_empty() {
                    w.canvas.add_occluders(&edges);
                }
            }
            let tint = multiply(color, meta.tint);
            let tint = tint.with_alpha(tint.a * meta.opacity).to_linear();
            let mut emit = |c: i64, r: i64| {
                let raw = t.raw(l, c, r);
                let id = raw & TILE_ID_MASK;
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
                let tile_size = set.map_or(t.tile, |set| set.tile);
                let margin = set.map_or(0, |set| set.margin) as f32;
                let spacing = set.map_or(0, |set| set.spacing) as f32;
                let columns = set.map_or(t.set_columns, |set| set.columns);
                let columns = if columns > 0 { columns } else { (size.x / tile_size.x).floor().max(1.0) as usize };
                let region = Vec2::new(
                    margin + (i % columns) as f32 * (tile_size.x + spacing),
                    margin + (i / columns) as f32 * (tile_size.y + spacing),
                );
                let (offset, art_size) = set.map_or((Vec2::ZERO, t.tile), |s| s.artwork(t.tile, raw & FLIP_D != 0));
                let at = Vec2::new(c as f32, r as f32) * t.tile + offset;
                let pos = origin + at * scale;
                let corners = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
                let positions = corners.map(|corner| pos + corner * art_size * scale);
                if !positions[0].is_finite() || !positions[2].is_finite() {
                    return;
                }
                let uvs = corners.map(|mut corner| {
                    // Inverse mapping: Tiled applies diagonal first, then H and V.
                    if raw & FLIP_H != 0 {
                        corner.x = 1.0 - corner.x;
                    }
                    if raw & FLIP_V != 0 {
                        corner.y = 1.0 - corner.y;
                    }
                    if raw & FLIP_D != 0 {
                        corner = Vec2::new(corner.y, corner.x);
                    }
                    (region + corner * tile_size) / size
                });
                w.canvas.quad_linear(positions, uvs, tint, CanvasTexture::Texture(map.textures[set_index]), nearest);
            };
            if let Some(Some(sparse)) = t.sparse.get(l).filter(|s| s.as_ref().is_some_and(|s| area > s.len() as u64)) {
                let mut visible: Vec<_> =
                    sparse.keys().filter(|&&(c, r)| c >= left && c < right && r >= top && r < bottom).copied().collect();
                visible.sort_unstable_by_key(|&cell| t.render_order.key(cell));
                for (c, r) in visible {
                    emit(c, r);
                }
            } else {
                let axis = |lo: i64, hi: i64, reverse: bool| (lo..hi).map(move |i| if reverse { hi - 1 - (i - lo) } else { i });
                for r in axis(top, bottom, t.render_order.up) {
                    for c in axis(left, right, t.render_order.left) {
                        emit(c, r);
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn map(rows: &[&str]) -> Tiles {
        let data = rows.iter().flat_map(|r| r.chars()).map(|c| u32::from(c == '#')).collect();
        Tiles {
            columns: rows[0].len(),
            rows: rows.len(),
            tile: Vec2::splat(10.0),
            set_columns: 1,
            layers: vec![("main".into(), data)],
            solid: HashSet::from([1]),
            ..Default::default()
        }
    }

    #[test]
    fn boxes_stop_flush_at_tiles_and_slide() {
        let m = map(&["....", "...#", "####"]);
        let size = Vec2::splat(8.0);
        let (p, h) = m.slide(Vec2::new(1.0, 0.0), size, Vec2::new(0.0, 50.0)).unwrap();
        assert_eq!((p, h), (Vec2::new(1.0, 12.0), Hits { down: true, ..Default::default() }));
        // Along the floor against the wall.
        let (p, h) = m.slide(p, size, Vec2::new(100.0, 3.0)).unwrap();
        assert_eq!(p, Vec2::new(22.0, 12.0));
        assert!(h.right && h.down && !h.left && !h.up);
        let (p, h) = m.slide(p, size, Vec2::new(-5.0, -5.0)).unwrap();
        assert_eq!((p, h), (Vec2::new(17.0, 7.0), Hits::default()));
        // Fast: nothing is skipped.
        assert!(m.slide(Vec2::new(1.0, -500.0), size, Vec2::new(0.0, 5000.0)).unwrap().1.down);
        assert_eq!(m.slide(Vec2::new(1.0, 5.0), size, Vec2::ZERO).unwrap(), (Vec2::new(1.0, 5.0), Hits::default()));
        // Thousands of tiles in one call: an error, not a cut-short move that skips walls.
        assert!(m.slide(Vec2::ZERO, size, Vec2::new(1e7, 0.0)).unwrap_err().contains("too much"));
        // Up against a ceiling.
        let m = map(&["####", "...."]);
        assert_eq!(m.slide(Vec2::new(1.0, 11.5), size, Vec2::new(0.0, -5.0)).unwrap().0, Vec2::new(1.0, 10.0));
    }

    #[test]
    fn solid_cells_merge_into_rectangles() {
        // Two rows by three columns become one rectangle, not six cells.
        let cells: Vec<_> = (0..2).flat_map(|y| (0..3).map(move |x| (y, x))).collect();
        assert_eq!(merge_cells(&cells).unwrap(), vec![((0, 3), (0, 2))]);
        // Same rows, different columns: two rectangles.
        let cells = vec![(0, 0), (0, 1), (0, 3), (1, 0), (1, 1), (1, 3)];
        assert_eq!(merge_cells(&cells).unwrap(), vec![((0, 2), (0, 2)), ((3, 4), (0, 2))]);
        // A four-shape keeps the horizontal run and stacks the two remaining rows.
        let cells = vec![(0, 0), (0, 1), (0, 2), (1, 0), (2, 0)];
        assert_eq!(merge_cells(&cells).unwrap(), vec![((0, 3), (0, 1)), ((0, 1), (1, 3))]);
        assert!(merge_cells(&[]).unwrap().is_empty());
        assert_eq!(merge_cells(&[(0, 0)]).unwrap(), vec![((0, 1), (0, 1))]);
    }

    #[test]
    fn tiled_files() {
        let json = serde_json::json!({
            "width": 2, "height": 1, "tilewidth": 16, "tileheight": 16,
            "layers": [{ "type": "tilelayer", "name": "ground", "data": [0, 0x8000_0005u32] }, { "type": "objectgroup", "name": "x" }],
            "tilesets": [{ "firstgid": 4, "columns": 8, "image": "../tiles.png",
                "tiles": [{ "id": 1, "properties": [{ "name": "solid", "type": "bool", "value": true }] }] }],
        });
        let (t, image) = Tiles::from_tiled(&json).unwrap();
        assert_eq!(
            (t.layers.as_slice(), image.as_slice()),
            (&[("ground".to_string(), vec![0, FLIP_H | 2])][..], &["../tiles.png".to_string()][..])
        );
        assert!(t.is_solid(1, 0) && !t.is_solid(0, 0) && !t.is_solid(9, 9));
        // The same solid brush can tag a spawn without baking or rendering a second wall.
        let mut tagged = json.clone();
        tagged["layers"][1] = serde_json::json!({
            "type": "tilelayer", "name": "spawns", "data": [5, 0],
            "properties": [{"name": "spark.markers", "type": "bool", "value": true}]
        });
        let (marked, _) = Tiles::from_tiled(&tagged).unwrap();
        assert_eq!(marked.get(1, 0, 0), 2);
        assert_eq!(marked.runtime_layers(None).collect::<Vec<_>>(), [0]);
        assert!(!marked.is_solid(0, 0) && !marked.blocked(Vec2::ZERO, Vec2::splat(12.0)));
        assert!(marked.blocking_edge(Vec2::ZERO, Vec2::splat(5.0), 4.0, 0).is_none());
        let parts = |only| marked.collider_parts(marked.runtime_layers(only), 1.0).unwrap();
        assert_eq!(parts(None)[0].position.x, 24.0);
        assert_eq!(parts(Some(1))[0].position.x, 8.0);
        let mut bad = json.clone();
        bad["layers"][0]["data"] = serde_json::json!([1]);
        assert!(Tiles::from_tiled(&bad).is_err());
        bad["layers"][0]["data"] = serde_json::json!("base64");
        assert!(Tiles::from_tiled(&bad).unwrap_err().contains("CSV"));
        bad = json;
        bad["tilesets"][0] = serde_json::json!({ "firstgid": 1, "source": "a.tsj" });
        assert!(Tiles::from_tiled(&bad).unwrap_err().contains("Embed"));
        // What is not supported is refused, never drawn wrong.
        let mut two = serde_json::json!({ "width": 1, "height": 1, "tilewidth": 16, "tileheight": 16,
            "layers": [{ "type": "tilelayer", "name": "g", "data": [1] }],
            "tilesets": [{ "firstgid": 1, "columns": 1, "image": "a.png" }, { "firstgid": 2, "columns": 1, "image": "b.png" }] });
        assert_eq!(Tiles::from_tiled(&two).unwrap().0.sets.len(), 2);
        two["tilesets"] = serde_json::json!([{ "firstgid": 1, "columns": 1, "image": "a.png", "margin": 2 }]);
        assert_eq!(Tiles::from_tiled(&two).unwrap().0.sets[0].margin, 2);
        two["tilesets"] = serde_json::json!([{ "firstgid": 1, "columns": 1, "image": "a.png" }]);
        two["layers"] = serde_json::json!([{ "type": "group", "name": "walls", "layers": [] }]);
        assert!(Tiles::from_tiled(&two).unwrap().0.layers.is_empty());
        two["layers"] = serde_json::json!([{ "type": "tilelayer", "name": "g", "data": [1] }]);
        two["infinite"] = serde_json::json!(true);
        assert!(Tiles::from_tiled(&two).unwrap_err().contains("chunks"));
    }

    #[test]
    fn tiled_infinite_nested_layers_keep_coordinates_and_flips() {
        let json = serde_json::json!({
            "infinite": true, "width": 0, "height": 0, "tilewidth": 16, "tileheight": 16,
            "tilesets": [{"firstgid": 1, "columns": 1, "tilecount": 1, "image": "tiles.png"}],
            "layers": [{"type": "group", "name": "world", "opacity": 0.5, "offsetx": 3,
                "layers": [{"type": "tilelayer", "name": "ground", "chunks": [
                    {"x": -2, "y": -1, "width": 2, "height": 1, "data": [FLIP_H | FLIP_D | 1, 0]}
                ]}]}]
        });
        let (map, _) = Tiles::from_tiled(&json).unwrap();
        assert_eq!(map.layers[0].0, "world/ground");
        assert_eq!(map.raw(0, -2, -1), FLIP_H | FLIP_D | 1);
        assert_eq!(map.get(0, -2, -1), 1);
        assert_eq!(map.layer_meta[0].offset.x, 3.0);
        assert_eq!(map.layer_meta[0].opacity, 0.5);
    }

    #[test]
    fn named_tiled_objects_drive_a_runner_from_spawn_to_finish() {
        use spark_core::{Game, ImageData, World, run_frame};
        use std::fs;

        let dir = std::env::temp_dir().join(format!(
            "spark-tiled-route-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        ImageData::new(16, 16, vec![255; 16 * 16 * 4]).save_png(&dir.join("tiles.png")).unwrap();
        let level = r#"{
            "orientation": "orthogonal", "width": 8, "height": 4, "tilewidth": 16, "tileheight": 16,
            "tilesets": [{"firstgid": 1, "columns": 1, "tilecount": 1, "image": "tiles.png"}],
            "layers": [
                {"type": "group", "name": "Port", "x": 1, "offsetx": -6, "offsety": 3, "layers": [
                    {"type": "objectgroup", "name": "Route", "y": 1, "offsetx": 2, "offsety": -5, "objects": [
                        {"id": 7, "name": "Start", "type": "Spawn", "x": 4.5, "y": 20, "point": true, "properties": [
                            {"name": "goal", "type": "object", "value": 8},
                            {"name": "label", "type": "file", "value": "missing.txt"},
                            {"name": "tuning", "type": "class", "propertytype": "Runner", "value": {"speed": 90, "trail": false}},
                            {"name": "custom", "type": "class", "value": {"$vec": [1, 2, 3]}}
                        ]},
                        {"id": 8, "name": "Finish", "type": "Legacy", "class": "Dock", "x": 46, "y": 14, "width": 16, "height": 12},
                        {"id": 9, "name": "Turned", "x": 46, "y": 14, "width": 16, "height": 12, "rotation": 45},
                        {"id": 10, "x": 1, "y": 3, "width": 5, "height": 4, "ellipse": true},
                        {"id": 11, "x": 1, "y": 3, "width": 5, "height": 4, "gid": 1},
                        {"id": 12, "x": 1, "y": 3, "width": 5, "height": 4, "polygon": []},
                        {"id": 13, "x": 1, "y": 3, "width": 5, "height": 4, "template": "missing.tx"},
                        {"id": 14, "x": 1, "y": 3, "width": 5, "height": 4, "text": {"text": "Hi"}},
                        {"id": 15, "point": true, "x": "bad", "y": 0}
                    ]},
                    {"type": "tilelayer", "name": "Route", "width": 8, "height": 4, "data": [1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]},
                    {"type": "group", "name": "Archive", "visible": false, "layers": [
                        {"type": "objectgroup", "name": "Old", "objects": [{"name": "Hidden", "point": true, "x": -15, "y": -9}]}
                    ]},
                    {"type": "objectgroup", "name": "Coins", "objects": [
                        {"id": 17, "name": "Coin", "point": true, "x": 2, "y": 1},
                        {"id": 18, "name": "Coin", "point": true, "x": 3, "y": 1, "visible": false}
                    ]}
                ]},
                {"type": "objectgroup", "name": "Deep", "objects": [
                    {"point": true, "x": 2, "y": 3, "properties": [{"name": "deep", "value": [[[[[[[[[[[[[[[[[42]]]]]]]]]]]]]]]]]}]}
                ]},
                {"type": "objectgroup", "name": "Same", "objects": []},
                {"type": "objectgroup", "name": "Same", "objects": []}
            ]
        }"#;
        fs::write(dir.join("port.tmj"), level).unwrap();
        let mut blank = serde_json::json!({
            "width": 2, "height": 1, "tilewidth": 16, "tileheight": 16, "tilesets": [],
            "layers": [{"type": "tilelayer", "data": [0, 0]},
                       {"type": "objectgroup", "name": "Pins", "objects": [{"id": 3, "point": true, "x": 4, "y": 5}]}]
        });
        fs::write(dir.join("blank.tmj"), blank.to_string()).unwrap();
        blank["layers"][0]["data"][0] = Json::from(1);
        assert!(Tiles::from_tiled(&blank).is_err(), "occupied terrain still needs a tileset");
        let entry = dir.join("main.luau");
        fs::write(
            &entry,
            r#"
local map, player, finish, speed
local function rejects(part, call)
    local ok, err = pcall(call)
    assert(not ok and string.find(tostring(err), part, 1, true), part .. ": " .. tostring(err))
end
function start()
    local empty = Tilemap.load("blank.tmj")
    assert(#empty.layers == 0 and empty:object("Pins", 3).x == 4)
    rejects("no tile layers", function() empty:set(1, 1, 1) end)
    map = Tilemap.load("port.tmj")
    local path = "Port/Route"
    assert(#map.layers == 1 and map.layers[1] == path and map:get(1, 1) == 1)
    assert(#map.object_layers == 6 and map.object_layers[1] == path and map.object_layers[2] == "Port/Archive/Old")
    local entries = map:objects(path)
    assert(#entries == 2 and entries[1].id == 7 and entries[2].id == 8)
    assert(entries[1].name == "Start" and entries[1].type == "Spawn" and entries[1].shape == "point")
    assert(entries[1].visible and entries[1].layer == path and entries[1].x == 16.5 and entries[1].y == 34)
    assert(entries[1].width == 0 and entries[1].height == 0 and entries[1].properties.goal == 8)
    assert(entries[1].properties.label == "missing.txt" and entries[1].properties.custom["$vec"][3] == 3)
    assert(entries[1].properties.tuning.trail == false)
    entries[1].x = -1
    entries[1].properties.tuning.speed = 0
    local hidden = map:object("Port/Archive/Old", "Hidden")
    assert(hidden.id == nil and not hidden.visible and hidden.x == -5 and hidden.y == -6)
    assert(not map:object("Port/Coins", 18).visible)
    assert(map:object(path, "Turned") == nil and map:object(path, "Missing") == nil)
    rejects("ambiguous object", function() map:object("Port/Coins", "Coin") end)
    rejects("ambiguous object layer", function() map:objects("Same") end)
    rejects("map.object_layers", function() map:object("Route", "Finish") end)
    rejects("positive integer", function() map:object(path, 7.5) end)
    rejects("property nesting", function() map:objects("Deep") end)
    rejects("unknown key", function() map:objects(path, {scle = 2}) end)
    rejects("origin", function() map:objects(path, {origin = {x = 1}}) end)
    rejects("scale", function() map:object(path, 7, {scale = 0}) end)
    rejects("finite", function() map:object(path, 7, {scale = 0/0}) end)
    rejects("origin and scale", function() map:object(path, 8, {scale = 3e38}) end)

    -- Both group and layer offsets are applied in map pixels before scaling.
    local placement = {origin = {-7.25, 9.5}, scale = 2.5}
    local startPoint = map:object(path, "Start", placement)
    finish = map:object(path, startPoint.properties.goal, placement)
    assert(finish.type == "Dock" and finish.shape == "rectangle")
    assert(finish.x == 137.75 and finish.y == 79.5 and finish.width == 40 and finish.height == 30)
    assert(map:objects(path, {origin = vec3(-7.25, 9.5), scale = 2.5})[2].x == finish.x)
    assert(map:object(path, 7, {origin = {x = -7.25, y = 9.5}, scale = 2.5}).x == 34)
    assert(startPoint.x == 34 and startPoint.y == 94.5 and startPoint.properties.tuning.speed == 90)
    speed = startPoint.properties.tuning.speed
    player = group({name = "Runner", position = vec3(startPoint.x, startPoint.y, 0)})
end
function update(dt)
    player.x += speed * dt
    if player.x >= finish.x and player.x < finish.x + finish.width and player.y >= finish.y and player.y < finish.y + finish.height then
        quit()
    end
end
function render()
    draw.tilemap(map, -7.25, 9.5, {scale = 2.5})
    draw.rect(finish.x, finish.y, finish.width, finish.height, "green")
    draw.circle(player.x, player.y, 3, "white")
end
"#,
        )
        .unwrap();
        let mut game = crate::ScriptGame::new(entry).hot_reload(false);
        let mut world = World::new();
        game.start(&mut world);
        assert!(game.error().is_none(), "{:?}", game.error());
        assert_eq!(world.scene.objects().count(), 1, "object layers do not auto-spawn");
        for _ in 0..90 {
            run_frame(&mut game, &mut world, 1.0 / 60.0);
            if world.quit_requested() || game.error().is_some() {
                break;
            }
        }
        assert!(game.error().is_none(), "{:?}", game.error());
        assert!(world.quit_requested(), "the runner did not reach the scaled Finish rectangle");
        drop(game);
        fs::remove_dir_all(&dir).unwrap();
    }
}
