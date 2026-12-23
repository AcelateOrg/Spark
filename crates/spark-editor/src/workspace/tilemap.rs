//! Visual editing for a Tiled map of any orientation. The code tab owns the
//! original document, drafts, conflicts and save. Patch only the edited number tokens.

pub(super) mod create;
mod objects;

use objects::{Movement, ObjectLayer, Selection, Target};

use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use engine::tilegrid::{self, TileCell, TileGrid, TileLayout};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};

use crate::{
    i18n::{t, tf},
    theme,
};

pub(super) fn is_map(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tmj"))
}

fn is_tileset(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsj"))
}

const ID: u32 = tilegrid::TILE_ID;
const CELL_LIMIT: usize = 262_144;
const HISTORY_LIMIT: usize = 64;
const MAX_TILESET_BYTES: u64 = 8 << 20;
const PALETTE_STEP: f32 = 34.0;
// Bound the whole palette, not merely one texture: maps can share an image across sets.
const PALETTE_BYTES: u64 = 96 << 20;

#[derive(Deserialize)]
struct Source<'a> {
    orientation: String,
    staggeraxis: Option<String>,
    staggerindex: Option<String>,
    #[serde(default)]
    hexsidelength: f32,
    renderorder: Option<String>,
    #[serde(default)]
    infinite: bool,
    width: usize,
    height: usize,
    tilewidth: u32,
    tileheight: u32,
    #[serde(default)]
    tilesets: Vec<Value>,
    #[serde(borrow)]
    layers: Vec<SourceLayer<'a>>,
}

#[derive(Deserialize)]
struct SourceLayer<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    width: usize,
    #[serde(default)]
    height: usize,
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    #[serde(default)]
    offsetx: f32,
    #[serde(default)]
    offsety: f32,
    visible: Option<bool>,
    #[serde(default)]
    locked: bool,
    opacity: Option<f32>,
    tintcolor: Option<String>,
    properties: Option<Value>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
    #[serde(borrow)]
    chunks: Option<Vec<SourceChunk<'a>>>,
    #[serde(default, borrow)]
    objects: Vec<&'a RawValue>,
    #[serde(borrow)]
    layers: Option<Vec<SourceLayer<'a>>>,
}

/// A piece of a layer of an infinite map.
#[derive(Deserialize)]
struct SourceChunk<'a> {
    x: i64,
    y: i64,
    width: usize,
    height: usize,
    #[serde(borrow)]
    data: &'a RawValue,
}

#[derive(Clone, Deserialize)]
struct Atlas {
    firstgid: u32,
    /// Path as seen by the watcher. Images are relative to this file, not to the map.
    #[serde(skip)]
    external: Option<PathBuf>,
    columns: u32,
    tilecount: u32,
    tilewidth: u32,
    tileheight: u32,
    image: String,
    #[serde(default)]
    margin: u32,
    #[serde(default)]
    spacing: u32,
    tileoffset: Option<TileOffset>,
}

#[derive(Clone, Deserialize)]
struct TileOffset {
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
}

/// Group paths have the same depth-first order and slash-separated names as
/// the Luau loader. The editor additionally inherits Tiled's lock bit.
#[derive(Clone, Copy)]
struct GroupStyle {
    offset: Vec2,
    tint: Color32,
    locked: bool,
    markers: bool,
}

impl GroupStyle {
    const ROOT: Self = Self { offset: Vec2::ZERO, tint: Color32::WHITE, locked: false, markers: false };

    fn child(self, layer: &SourceLayer<'_>, tile: Vec2) -> Option<Self> {
        let local = Layer::tint(layer)?;
        // Both tints are premultiplied. Multiplying each channel (including
        // alpha) once also combines group visibility and opacity.
        let mul = |a: u8, b: u8| ((u16::from(a) * u16::from(b) + 127) / 255) as u8;
        let parent = self.tint;
        let tint = Color32::from_rgba_premultiplied(
            mul(parent.r(), local.r()),
            mul(parent.g(), local.g()),
            mul(parent.b(), local.b()),
            mul(parent.a(), local.a()),
        );
        let markers =
            self.markers
                || layer.properties.as_ref().and_then(Value::as_array).is_some_and(|properties| {
                    properties.iter().any(|p| p["name"] == "spark.markers" && p["value"].as_bool() == Some(true))
                });
        // Tiled x/y are tile units; offsetx/offsety are pixels. Match the runtime loader.
        let offset = self.offset + egui::vec2(layer.offsetx, layer.offsety) + egui::vec2(layer.x, layer.y) * tile;
        if !offset.is_finite() || offset.abs().max_elem() > objects::MAX_PIXEL {
            return None;
        }
        Some(Self { tint, locked: self.locked || layer.locked, markers, offset })
    }
}

struct Layer {
    offset: Vec2,
    name: String,
    locked: bool,
    markers: bool,
    cells: Vec<u32>,
    // Byte ranges in the immutable source, never in the growing/shrinking edited text. Empty where an infinite map has no
    // chunk: there is no number to change.
    spans: Vec<std::ops::Range<usize>>,
    tint: Color32,
}

impl Layer {
    /// Tiled uses #RRGGBB or #AARRGGBB. A zero tint alpha can hide a layer
    /// even when both its visibility flag and its opacity look editable.
    fn tint(layer: &SourceLayer<'_>) -> Option<Color32> {
        let tint = match layer.tintcolor.as_deref() {
            None => Color32::WHITE,
            Some(value) => {
                let hex = value.strip_prefix('#')?;
                let [a, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
                match hex.len() {
                    6 => Color32::from_rgb(r, g, b),
                    8 => Color32::from_rgba_unmultiplied(r, g, b, a),
                    _ => return None,
                }
            }
        };
        let opacity = if layer.visible == Some(false) { 0.0 } else { layer.opacity.unwrap_or(1.0).clamp(0.0, 1.0) };
        Some(tint.gamma_multiply(opacity))
    }

    fn hidden(&self) -> bool {
        self.tint.a() == 0
    }

    fn read_only(&self) -> Option<&'static str> {
        if self.hidden() {
            Some(t("tiles.hidden"))
        } else if self.locked {
            Some(t("tiles.locked"))
        } else {
            None
        }
    }

    fn title(&self, index: usize) -> String {
        let name = if self.name.is_empty() { format!("#{}", index + 1) } else { self.name.clone() };
        let glyph = if self.hidden() {
            theme::icon::EYE_SLASH
        } else if self.locked {
            theme::icon::LOCK
        } else if self.markers {
            theme::icon::MARKER
        } else {
            theme::icon::GRID
        };
        format!("{glyph}  {name}")
    }
}

#[derive(Clone, Copy)]
struct Edit {
    layer: usize,
    cell: usize,
    old: u32,
    new: u32,
}

enum Replacement {
    Gid(u32),
    Coordinate(Box<str>),
}

// Keep one history for the whole document, without bloating every cell in a flood fill.
enum Change {
    Paint(Vec<Edit>),
    Move(Movement),
}

impl Change {
    fn tiles(&self) -> &[Edit] {
        match self {
            Self::Paint(edits) => edits,
            Self::Move(_) => &[],
        }
    }
}

/// Things the canvas cannot show or edit. Count them during decoding, not
/// per frame, and make the limitation visible before the first brush stroke.
/// Saving still patches only changed number tokens in the original JSON.
#[derive(Default)]
struct Preserved {
    paths: usize,
    rotated: usize,
    other: usize,
    layers: usize,
    omitted: Vec<String>,
}

impl Preserved {
    fn notice(&self) -> Option<String> {
        if self.paths + self.rotated + self.other + self.layers == 0 {
            return None;
        }
        let mut parts = vec![format!("{} {}", theme::icon::WARN, t("tiles.preserved"))];
        for (n, title) in [
            (self.paths, t("tiles.paths")),
            (self.rotated, t("tiles.rotated")),
            (self.other, t("tiles.other")),
            (self.layers, t("tiles.omitted_layers")),
        ] {
            if n > 0 {
                parts.push(format!("{title}: {n}"));
            }
        }
        Some(parts.join(" · "))
    }
}

/// The geometry of the engine in points of egui.
fn at(p: engine::Vec2) -> Vec2 {
    egui::vec2(p.x, p.y)
}

fn glam(p: Vec2) -> engine::Vec2 {
    engine::Vec2::new(p.x, p.y)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Brush,
    Fill,
    Rect,
}

struct Board {
    grid: TileGrid,
    /// Cell of the upper left corner of the arrays: not (0, 0) on an infinite map.
    first: TileCell,
    /// Square maps can be drawn from any corner.
    from_right: bool,
    from_below: bool,
    preserved: Preserved,
    bounds: Rect,
    object_layers: Vec<ObjectLayer>,
    width: usize,
    height: usize,
    atlases: Atlases,
    layers: Vec<Layer>,
    original: String,
    changed: BTreeMap<usize, (usize, Replacement)>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    stroke: Vec<Edit>,
}

impl Board {
    /// The box around all cells.
    fn area(&self) -> Rect {
        let last = (self.first.0 + self.width as i64 - 1, self.first.1 + self.height as i64 - 1);
        let (lo, hi) = self.grid.span(self.first, last);
        Rect::from_min_max(at(lo).to_pos2(), at(hi).to_pos2())
    }

    fn cell(&self, index: usize) -> TileCell {
        (self.first.0 + (index % self.width) as i64, self.first.1 + (index / self.width) as i64)
    }

    fn index(&self, (c, r): TileCell) -> Option<usize> {
        let x = usize::try_from(c - self.first.0).ok().filter(|&x| x < self.width)?;
        let y = usize::try_from(r - self.first.1).ok().filter(|&y| y < self.height)?;
        Some(y * self.width + x)
    }

    /// The indices of the cells whose pictures may touch a part of the map, from the back to the front.
    fn visible(&self, part: Rect) -> Vec<usize> {
        let tile = self.grid.tile();
        let (lo, hi) = self.atlases.0.iter().fold((engine::Vec2::ZERO, tile), |(lo, hi), set| {
            let (min, max) = self.grid.reach_of(set.size(), set.offset());
            (lo.min(min), hi.max(max))
        });
        let last = (self.first.0 + self.width as i64 - 1, self.first.1 + self.height as i64 - 1);
        let mut runs = self.grid.visible(glam(part.min.to_vec2()) - hi + tile, glam(part.max.to_vec2()) - lo, Some((self.first, last)));
        let square = self.grid.layout() == TileLayout::Orthogonal;
        if square && self.from_below {
            runs.reverse();
        }
        let mut out = Vec::with_capacity(runs.iter().map(|run| run.count as usize).sum());
        for run in runs {
            let start = out.len();
            out.extend(run.cells().filter_map(|c| self.index(c)));
            if square && self.from_right {
                out[start..].reverse();
            }
        }
        out
    }

    /// The outline of a cell in pixels of the map.
    fn outline(&self, index: usize) -> Vec<Vec2> {
        self.grid.outline(self.cell(index)).into_iter().map(at).collect()
    }

    fn update_bounds(&mut self) {
        let area = self.area();
        let mut bounds = area;
        // An off-map object archived on a hidden layer must not shrink the visible map.
        for layer in self.layers.iter().filter(|l| !l.hidden()) {
            bounds = bounds.union(area.translate(layer.offset));
        }
        self.bounds = self.object_layers.iter().filter(|l| !l.hidden()).fold(bounds, |rect, layer| layer.extend(rect, &self.grid));
    }

    fn view_bounds(&self, solo: Option<Target>) -> Rect {
        let grid = self.area();
        match solo {
            None => self.bounds,
            Some(Target::Tiles(i)) => grid.union(grid.translate(self.layers[i].offset)),
            Some(Target::Objects(i)) => self.object_layers[i].extend(grid, &self.grid),
        }
    }

    /// The editor labels the zero-based Tiled cell; the script wants one-based coordinates
    /// and looks up the first matching layer. Never offer code that would read a different layer.
    fn lookup(&self, layer: usize, (c, r): TileCell) -> Option<String> {
        let name = &self.layers[layer].name;
        if name.chars().any(char::is_control) || self.layers[..layer].iter().any(|prior| prior.name == *name) {
            return None;
        }
        let key = serde_json::to_string(name).ok()?;
        Some(format!("map:get({}, {}, {key})", c + 1, r + 1))
    }

    fn parse(text: &str, path: &Path, root: &Path) -> Result<Self, String> {
        let map: Source<'_> = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let unsupported = t("tiles.unsupported");
        // The size an infinite map names is only where an isometric one begins; its cells are where its chunks are.
        let (first, width, height) =
            if map.infinite { chunk_bounds(&map.layers).ok_or(unsupported)? } else { ((0, 0), map.width, map.height) };
        let count = width.saturating_mul(height);
        if !(1..=CELL_LIMIT).contains(&count) {
            return Err(unsupported.into());
        }
        let sets = map.tilesets.into_iter().map(|set| Atlas::read(set, path, root)).collect::<Result<Vec<_>, _>>()?;
        let tile = egui::vec2(map.tilewidth as f32, map.tileheight as f32);
        if tile.min_elem() == 0.0 || tile.max_elem() > 4096.0 {
            return Err(unsupported.into());
        }
        // Object-only maps have a pixel grid, but don't need a dummy image.
        let atlases = if sets.is_empty() { Atlases(sets) } else { Atlases::checked(sets)? };
        let grid = TileGrid::from_tiled(
            Some(&map.orientation),
            glam(tile),
            map.height,
            map.staggeraxis.as_deref(),
            map.staggerindex.as_deref(),
            map.hexsidelength,
        )?;
        let order = map.renderorder.as_deref().unwrap_or("right-down");
        let mut layers = Vec::new();
        let mut object_layers = Vec::new();
        let mut object_budget = 16_384usize;
        let mut preserved = Preserved::default();
        let mut pending = vec![(map.layers.into_iter(), String::new(), GroupStyle::ROOT)];
        // A shared long prefix must not expand into gigabytes of copied paths.
        let mut path_budget = 8usize << 20;
        while let Some((children, prefix, parent)) = pending.last_mut() {
            let Some(layer) = children.next() else {
                pending.pop();
                continue;
            };
            if !matches!(layer.kind.as_str(), "group" | "tilelayer" | "objectgroup") {
                preserved.layers += 1;
                let name = if prefix.is_empty() { layer.name } else { format!("{prefix}/{}", layer.name) };
                path_budget = path_budget.checked_sub(name.len()).ok_or(unsupported)?;
                preserved.omitted.push(name);
                continue;
            }
            let style = parent.child(&layer, tile).ok_or(unsupported)?;
            let name = if prefix.is_empty() { layer.name } else { format!("{prefix}/{}", layer.name) };
            path_budget = path_budget.checked_sub(name.len()).ok_or(unsupported)?;
            if layer.kind == "group" {
                pending.push((layer.layers.ok_or(unsupported)?.into_iter(), name, style));
                continue;
            }
            if layer.kind == "objectgroup" {
                object_budget = object_budget.checked_sub(1 + layer.objects.len()).ok_or(unsupported)?;
                object_layers.push(ObjectLayer::parse(name, style, &layer.objects, text, &mut preserved));
                continue;
            }
            // Hidden layers still participate in runtime get(), collisions and layer ordering.
            if !map.infinite && (layer.width, layer.height) != (map.width, map.height) || (layers.len() + 1) * count > CELL_LIMIT {
                return Err(unsupported.into());
            }
            let whole = [SourceChunk { x: 0, y: 0, width, height, data: layer.data.unwrap_or(RawValue::NULL) }];
            let pieces = if map.infinite { layer.chunks.as_deref().ok_or(unsupported)? } else { &whole[..] };
            // Tiled can retain a blank starter layer before a tileset has been
            // chosen. Preserve it, but never offer a paint tool with no atlas.
            if atlases.0.is_empty() {
                let blank = |piece: &SourceChunk<'_>| {
                    let data = piece.data.get();
                    data.starts_with('[')
                        && data[1..data.len() - 1].split(',').map(str::trim).eq(std::iter::repeat_n("0", piece.width * piece.height))
                };
                if !pieces.iter().all(blank) {
                    return Err(unsupported.into());
                }
                continue;
            }
            let mut cells = vec![0; count];
            let mut spans = vec![0..0; count];
            for piece in pieces {
                let data = piece.data.get();
                if !data.starts_with('[') {
                    return Err(unsupported.into());
                }
                // RawValue borrows an already validated JSON array from text. Walk
                // its unsigned integer tokens without parsing or rewriting other fields.
                let offset = data.as_ptr() as usize - text.as_ptr() as usize;
                let (left, top) = ((piece.x - first.0) as usize, (piece.y - first.1) as usize);
                let mut n = 0;
                for token in data[1..data.len() - 1].split(',').map(str::trim) {
                    let gid: u32 = token.parse().map_err(|_| unsupported)?;
                    if n >= piece.width * piece.height || !atlases.contains(gid) {
                        return Err(unsupported.into());
                    }
                    let start = offset + (token.as_ptr() as usize - data.as_ptr() as usize);
                    let i = (top + n / piece.width) * width + left + n % piece.width;
                    spans[i] = start..start + token.len();
                    cells[i] = gid;
                    n += 1;
                }
                if n != piece.width * piece.height {
                    return Err(unsupported.into());
                }
            }
            layers.push(Layer { offset: style.offset, tint: style.tint, name, locked: style.locked, markers: style.markers, cells, spans });
        }
        if layers.is_empty() && object_layers.is_empty() {
            return Err(unsupported.into());
        }
        let mut board = Self {
            grid,
            first,
            from_right: order.starts_with("left"),
            from_below: order.ends_with("up"),
            preserved,
            bounds: Rect::NOTHING,
            object_layers,
            width,
            height,
            atlases,
            layers,
            original: text.to_owned(),
            changed: BTreeMap::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            stroke: Vec::new(),
        };
        board.update_bounds();
        Ok(board)
    }

    /// A smaller replacement set must still represent every GID the user can
    /// restore. Do not silently drop undo or redo to make a new set fit.
    fn fits(&self, atlases: &Atlases) -> bool {
        // Refresh never changes a firstgid. If none shrank, all old IDs still fit.
        self.atlases.0.iter().zip(&atlases.0).all(|(old, new)| old.tilecount <= new.tilecount)
            || self.layers.iter().all(|l| l.cells.iter().all(|&gid| atlases.contains(gid)))
                && self
                    .undo
                    .iter()
                    .chain(&self.redo)
                    .flat_map(Change::tiles)
                    .chain(&self.stroke)
                    .all(|edit| atlases.contains(edit.old) && atlases.contains(edit.new))
    }

    fn set(&mut self, edit: Edit, value: u32) {
        let layer = &mut self.layers[edit.layer];
        layer.cells[edit.cell] = value;
        let span = layer.spans[edit.cell].clone();
        if self.original[span.clone()].parse::<u32>() == Ok(value) {
            self.changed.remove(&span.start);
        } else {
            self.changed.insert(span.start, (span.end, Replacement::Gid(value)));
        }
    }

    fn write_text(&self, text: &mut String) {
        use std::fmt::Write;
        text.clear();
        let mut start = 0;
        for (&at, (end, value)) in &self.changed {
            text.push_str(&self.original[start..at]);
            match value {
                Replacement::Gid(gid) => {
                    let _ = write!(text, "{gid}");
                }
                Replacement::Coordinate(token) => text.push_str(token),
            }
            start = *end;
        }
        text.push_str(&self.original[start..]);
    }

    /// Puts a tile on some cells as a part of the stroke.
    fn put(&mut self, layer: usize, cells: impl IntoIterator<Item = usize>, brush: u32) -> bool {
        if self.layers[layer].read_only().is_some() {
            return false;
        }
        let before = self.stroke.len();
        for cell in cells {
            let old = self.layers[layer].cells[cell];
            if old != brush && !self.layers[layer].spans[cell].is_empty() {
                let edit = Edit { layer, cell, old, new: brush };
                self.set(edit, brush);
                self.stroke.push(edit);
            }
        }
        self.stroke.len() != before
    }

    fn paint(&mut self, layer: usize, from: usize, to: usize, brush: u32) -> bool {
        let line = self.grid.line(self.cell(from), self.cell(to));
        let cells: Vec<usize> = line.into_iter().filter_map(|c| self.index(c)).collect();
        self.put(layer, cells, brush)
    }

    /// The cells between two corners: a rectangle of columns and rows, which is a diamond on an isometric map.
    fn block(&self, a: usize, b: usize) -> impl Iterator<Item = usize> + use<> {
        let width = self.width;
        let (x0, x1) = ((a % width).min(b % width), (a % width).max(b % width));
        let (y0, y1) = ((a / width).min(b / width), (a / width).max(b / width));
        (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| y * width + x))
    }

    /// Flood only cells joined by their sides with the same GID and transform. Mark a
    /// cell when queued so a large blank map cannot queue the same cell twice.
    fn fill(&mut self, layer: usize, start: usize, brush: u32) -> bool {
        let old = self.layers[layer].cells[start];
        if old == brush {
            return false;
        }
        self.finish();
        let mut found = vec![start];
        let mut seen = vec![false; self.layers[layer].cells.len()];
        seen[start] = true;
        let mut next = 0;
        while let Some(&cell) = found.get(next) {
            next += 1;
            for i in self.grid.neighbors(self.cell(cell)).into_iter().filter_map(|c| self.index(c)) {
                if !seen[i] && self.layers[layer].cells[i] == old && !self.layers[layer].spans[i].is_empty() {
                    seen[i] = true;
                    found.push(i);
                }
            }
        }
        let changed = self.put(layer, found, brush);
        self.finish();
        changed
    }

    fn finish(&mut self) {
        if !self.stroke.is_empty() {
            let edits = std::mem::take(&mut self.stroke);
            self.record(Change::Paint(edits));
        }
    }

    fn record(&mut self, change: Change) {
        self.redo.clear();
        self.undo.push(change);
        // A fill can change the entire map in a single stroke.
        while self.undo.len() > HISTORY_LIMIT
            || self.undo.len() > 1 && self.undo.iter().map(|c| c.tiles().len()).sum::<usize>() > CELL_LIMIT * 2
        {
            self.undo.remove(0);
        }
    }

    fn history(&mut self, redo: bool, text: &mut String) {
        self.finish();
        let source = if redo { &mut self.redo } else { &mut self.undo };
        if let Some(change) = source.pop() {
            match &change {
                Change::Move(movement) => self.set_position(*movement, redo),
                Change::Paint(edits) if redo => {
                    for &e in edits {
                        self.set(e, e.new);
                    }
                }
                Change::Paint(edits) => {
                    for &e in edits.iter().rev() {
                        self.set(e, e.old);
                    }
                }
            }
            let target = if redo { &mut self.undo } else { &mut self.redo };
            target.push(change);
        }
        self.write_text(text);
    }
}

/// First cell and size of everything the chunks of an infinite map cover.
fn chunk_bounds(layers: &[SourceLayer<'_>]) -> Option<(TileCell, usize, usize)> {
    fn grow(layers: &[SourceLayer<'_>], bounds: &mut Option<[i64; 4]>, depth: usize) -> Option<()> {
        for layer in layers {
            if let Some(children) = layer.layers.as_deref().filter(|_| depth < 256) {
                grow(children, bounds, depth + 1)?;
            }
            for chunk in layer.chunks.iter().flatten() {
                let end = |at: i64, size: usize| at.checked_add(i64::try_from(size).ok()?);
                let (x, y) = (end(chunk.x, chunk.width)?, end(chunk.y, chunk.height)?);
                let [a, b, c, d] = bounds.unwrap_or([chunk.x, chunk.y, x, y]);
                *bounds = Some([a.min(chunk.x), b.min(chunk.y), c.max(x), d.max(y)]);
            }
        }
        Some(())
    }
    let mut bounds = None;
    grow(layers, &mut bounds, 0)?;
    // An infinite map without a tile still has its object layers.
    let [a, b, c, d] = bounds.unwrap_or([0, 0, 16, 16]);
    Some(((a, b), usize::try_from(c.checked_sub(a)?).ok()?, usize::try_from(d.checked_sub(b)?).ok()?))
}

// Use the runtime's path rules. Keep this spelling for watcher events:
// canonicalize() can add a verbatim prefix on Windows.
fn dependency(owner: &Path, name: &str, root: &Path) -> Result<PathBuf, String> {
    let owner = owner.strip_prefix(root).ok().and_then(Path::to_str).ok_or(t("tiles.atlas_error"))?;
    let relative = engine::vfs::asset_relative(owner, name)?;
    let mut path = root.to_path_buf();
    path.extend(relative.split('/'));
    Ok(path)
}

fn project_file(path: &Path, root: &Path) -> Result<PathBuf, String> {
    let file = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
    if !file.starts_with(root.canonicalize().map_err(|e| e.to_string())?) || !file.is_file() {
        return Err(format!("{}: {}", t("tiles.atlas_error"), path.display()));
    }
    Ok(file)
}

impl Atlas {
    fn read(set: Value, path: &Path, root: &Path) -> Result<Self, String> {
        let Some(source) = set.get("source") else {
            return serde_json::from_value(set).map_err(|e| format!("{}: {e}", t("tiles.unsupported")));
        };
        let bad = t("tiles.set_error");
        let external = dependency(path, source.as_str().ok_or(bad)?, root)?;
        let first = set.get("firstgid").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or(bad)?;
        Self::read_external(&external, first, root)
    }

    fn read_external(path: &Path, first: u32, root: &Path) -> Result<Self, String> {
        let bad = t("tiles.set_error");
        if !is_tileset(path) {
            return Err(bad.into());
        }
        let file = std::fs::File::open(project_file(path, root)?).map_err(|e| e.to_string())?;
        let mut text = String::new();
        let len = file.take(MAX_TILESET_BYTES + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
        if len as u64 > MAX_TILESET_BYTES {
            return Err(bad.into());
        }
        let detail = |e| format!("{bad} ({}): {e}", path.display());
        let mut set: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(detail)?;
        let object = set.as_object_mut().ok_or(bad)?;
        if object.contains_key("source") {
            return Err(bad.into());
        }
        // Tilemap.load owns the GID range at the reference, not in the shared file.
        object.insert("firstgid".into(), first.into());
        let mut atlas: Self = serde_json::from_value(set).map_err(detail)?;
        atlas.external = Some(path.to_owned());
        Ok(atlas)
    }

    fn size(&self) -> engine::Vec2 {
        engine::Vec2::new(self.tilewidth as f32, self.tileheight as f32)
    }

    fn offset(&self) -> engine::Vec2 {
        self.tileoffset.as_ref().map_or(engine::Vec2::ZERO, |o| engine::Vec2::new(o.x, o.y))
    }

    fn validate(&self) -> Result<(), String> {
        if self.firstgid == 0
            || self.columns == 0
            || self.tilecount == 0
            || self.firstgid.saturating_add(self.tilecount - 1) > ID
            || !(1..=4096).contains(&self.tilewidth)
            || !(1..=4096).contains(&self.tileheight)
            || !self.offset().is_finite()
        {
            return Err(t("tiles.unsupported").into());
        }
        Ok(())
    }

    fn label(&self) -> String {
        let path = self.external.as_deref().unwrap_or_else(|| Path::new(&self.image));
        format!("#{}  {}", self.firstgid, path.file_name().unwrap_or_default().to_string_lossy())
    }

    fn decode(image: &Path, remaining: u64) -> Result<egui::ColorImage, String> {
        use image::ImageDecoder;
        let bad = t("tiles.atlas_error");
        let mut reader = image::ImageReader::open(image).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string())?;
        if !reader.format().is_some_and(engine::ImageData::supports_format) {
            return Err(bad.into());
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(PALETTE_BYTES);
        reader.limits(limits.clone());
        let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
        let (w, h) = decoder.dimensions();
        if u64::from(w) * u64::from(h) * 4 > remaining {
            return Err(t("tiles.budget").into());
        }
        // Keep ImageReader::decode's original allocation check for formats wider than RGBA8.
        limits.reserve(decoder.total_bytes()).map_err(|e| e.to_string())?;
        decoder.set_limits(limits).map_err(|e| e.to_string())?;
        let bitmap = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?.into_rgba8();
        Ok(egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], bitmap.as_raw()))
    }

    fn check_grid(&self, [w, h]: [usize; 2]) -> Result<(), String> {
        // Tiled leaves margin on both edges but spacing only between cells.
        let slots = |pixels, tile| {
            let inner = (pixels as u64).saturating_sub(2 * u64::from(self.margin));
            let spacing = u64::from(self.spacing);
            (inner + spacing) / (u64::from(tile) + spacing)
        };
        if u64::from(self.columns) > slots(w, self.tilewidth)
            || u64::from(self.tilecount.div_ceil(self.columns)) > slots(h, self.tileheight)
        {
            return Err(format!("{}: {}", t("tiles.atlas_error"), self.image));
        }
        Ok(())
    }

    /// The picture of a tile on its cell. `cell` is the corner of the box of the cell.
    fn tile(&self, mesh: &mut egui::Mesh, size: Vec2, grid: &TileGrid, (cell, zoom): (Pos2, f32), gid: u32, color: Color32) {
        let picture = grid.picture(self.size(), self.offset(), gid);
        self.quad(mesh, size, picture.corners.map(|p| cell + at(p) * zoom), picture.parts, gid, color);
    }

    /// The picture alone, as large as fits into a box: the palette and the brush.
    fn sample(&self, mesh: &mut egui::Mesh, size: Vec2, frame: Rect, grid: &TileGrid, gid: u32) {
        let picture = grid.picture(self.size(), engine::Vec2::ZERO, gid);
        let (lo, hi) = picture.corners.iter().fold((engine::Vec2::INFINITY, engine::Vec2::NEG_INFINITY), |(a, b), &p| (a.min(p), b.max(p)));
        let zoom = (frame.size() / at(hi - lo)).min_elem();
        let middle = (lo + hi) * 0.5;
        self.quad(mesh, size, picture.corners.map(|p| frame.center() + at(p - middle) * zoom), picture.parts, gid, Color32::WHITE);
    }

    fn quad(&self, mesh: &mut egui::Mesh, size: Vec2, corners: [Pos2; 4], parts: [engine::Vec2; 4], gid: u32, color: Color32) {
        if gid & ID == 0 {
            return;
        }
        let id = (gid & ID) - self.firstgid;
        let offset = egui::vec2((id % self.columns) as f32, (id / self.columns) as f32);
        let tile = at(self.size());
        let origin = Vec2::splat(self.margin as f32) + offset * (tile + Vec2::splat(self.spacing as f32));
        let first = mesh.vertices.len() as u32;
        for (pos, part) in corners.into_iter().zip(parts) {
            // Half a texel inside, so that the next picture does not show at the edge.
            let uv = ((origin + (at(part) * tile).clamp(egui::Vec2::splat(0.5), tile - egui::Vec2::splat(0.5))) / size).to_pos2();
            mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
        }
        mesh.indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
    }
}

/// Ordered, disjoint GID ranges. Empty only on object-only maps. Gaps are legal but not paintable.
#[derive(Clone)]
struct Atlases(Vec<Atlas>);

impl Atlases {
    fn checked(sets: Vec<Atlas>) -> Result<Self, String> {
        if sets.is_empty() {
            return Err(t("tiles.unsupported").into());
        }
        let mut next = 1;
        for set in &sets {
            set.validate()?;
            if set.firstgid < next {
                return Err(t("tiles.overlap").into());
            }
            next = set.firstgid + set.tilecount;
        }
        Ok(Self(sets))
    }

    fn index(&self, gid: u32) -> Option<usize> {
        let id = gid & ID;
        let i = self.0.partition_point(|set| set.firstgid <= id).checked_sub(1)?;
        let set = &self.0[i];
        (id < set.firstgid + set.tilecount).then_some(i)
    }

    fn contains(&self, gid: u32) -> bool {
        gid & ID == 0 || self.index(gid).is_some()
    }

    fn tile_hint(&self, gid: u32) -> String {
        let id = gid & ID;
        if id == 0 {
            return t("tiles.erase").into();
        }
        // Tilemap:get uses a single ID space, not local offsets within each set.
        format!("Tiled GID: {id}  ·  Tilemap:get → {}", self.script_id(id))
    }

    fn script_id(&self, gid: u32) -> u32 {
        match gid & ID {
            0 => 0,
            id => id - self.0[0].firstgid + 1,
        }
    }

    fn refresh(mut self, root: &Path) -> Result<Self, String> {
        if self.0.is_empty() {
            return Ok(self);
        }
        for set in &mut self.0 {
            if let Some(path) = &set.external {
                *set = Atlas::read_external(path, set.firstgid, root)?;
            }
        }
        Self::checked(self.0)
    }
}

struct Sheet {
    source: PathBuf,
    image: egui::TextureHandle,
    // Invalidated on the UI thread, cleared only when the entire replacement succeeds.
    stale: bool,
}

struct Canvas {
    board: Board,
    sheets: Vec<Sheet>,
    palette: usize,
    // Preserve the last paint layer and brush while manipulating objects.
    objects: Option<Selection>,
    layer: usize,
    brush: u32,
    reveal_brush: bool,
    zoom: Option<f32>,
    last: Option<usize>,
    cursor: Option<usize>,
    /// Where a rectangle was begun and whether it erases.
    corner: Option<(usize, bool)>,
    solo: bool,
    sampling: bool,
    tool: Tool,
}

enum Load {
    Map(String),
    Textures(Atlases, BTreeMap<PathBuf, egui::TextureHandle>),
}

// Revalidating a descriptor or updating another sheet must not re-decode the entire palette.
enum Raster {
    Cached(egui::TextureHandle),
    New(egui::ColorImage),
}

impl Raster {
    fn size(&self) -> [usize; 2] {
        match self {
            Self::Cached(image) => image.size(),
            Self::New(bitmap) => bitmap.size,
        }
    }
}

struct Decoded {
    board: Option<Board>,
    atlases: Atlases,
    sources: Vec<PathBuf>,
    bitmaps: BTreeMap<PathBuf, Raster>,
}

impl Load {
    fn decode(self, path: &Path, root: &Path) -> Result<Decoded, String> {
        let (board, atlases, mut cached) = match self {
            Self::Map(text) => {
                let board = Board::parse(&text, path, root)?;
                let atlases = board.atlases.clone();
                (Some(board), atlases, BTreeMap::new())
            }
            Self::Textures(atlases, cached) => (None, atlases.refresh(root)?, cached),
        };
        let mut sources = Vec::with_capacity(atlases.0.len());
        let mut bitmaps = BTreeMap::new();
        let mut remaining = PALETTE_BYTES;
        for atlas in &atlases.0 {
            let source = dependency(atlas.external.as_deref().unwrap_or(path), &atlas.image, root)?;
            let bitmap = match bitmaps.entry(source.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let raster = match cached.remove(&source) {
                        Some(handle) => Raster::Cached(handle),
                        None => Raster::New(Atlas::decode(&project_file(&source, root)?, remaining)?),
                    };
                    let [w, h] = raster.size();
                    remaining = remaining.checked_sub(w as u64 * h as u64 * 4).ok_or(t("tiles.budget"))?;
                    e.insert(raster)
                }
            };
            atlas.check_grid(bitmap.size())?;
            sources.push(source);
        }
        Ok(Decoded { board, atlases, sources, bitmaps })
    }
}

type Job = std::thread::JoinHandle<Result<Decoded, String>>;

#[derive(Default)]
pub(super) struct TileEditor {
    pub as_text: bool,
    job: Option<Job>,
    canvas: Option<Canvas>,
    error: Option<String>,
    /// Coalesce changes while decoding. Never install an obsolete result.
    refresh: bool,
}

impl TileEditor {
    pub fn files_changed(&mut self, changes: &HashSet<PathBuf>) {
        let image_changed = || changes.iter().any(|p| matches!(super::assets::kind(p), Some(super::assets::Kind::Image)));
        if let Some(canvas) = &mut self.canvas {
            let changed = |path: &Path| {
                changes.contains(path) || cfg!(windows) && changes.iter().any(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            };
            // While a new descriptor is loading (or its image is still missing),
            // the old canvas may not yet know the new image's name.
            let mut external = canvas.board.atlases.0.iter().filter_map(|atlas| atlas.external.as_deref());
            let mut dirty = false;
            for sheet in &mut canvas.sheets {
                if changed(&sheet.source) {
                    sheet.stale = true;
                    dirty = true;
                }
            }
            if !(dirty
                || external.clone().any(changed)
                || external.next().is_some() && (self.job.is_some() || self.error.is_some()) && image_changed())
            {
                return;
            }
            canvas.board.finish();
            canvas.last = None;
            if let Some(selection) = &mut canvas.objects {
                selection.cancel();
            }
        } else if self.job.is_none() || !(image_changed() || changes.iter().any(|p| is_tileset(p))) {
            // Until the first parse finishes we don't know either dependency.
            return;
        }
        self.refresh = true;
        self.error = None;
    }

    fn request(&mut self, text: &str) -> Load {
        self.refresh = false;
        match &self.canvas {
            Some(canvas) => {
                let fresh =
                    canvas.sheets.iter().filter(|sheet| !sheet.stale).map(|sheet| (sheet.source.clone(), sheet.image.clone())).collect();
                Load::Textures(canvas.board.atlases.clone(), fresh)
            }
            None => Load::Map(text.to_owned()),
        }
    }

    fn accept(&mut self, ctx: &egui::Context, result: Result<Decoded, String>) {
        if self.refresh {
            return;
        }
        match result {
            Ok(Decoded { board, atlases, sources, bitmaps }) => {
                if board.is_none() && self.canvas.as_ref().is_some_and(|canvas| !canvas.board.fits(&atlases)) {
                    self.error = Some(t("tiles.set_shrunk").into());
                    return;
                }
                // Validate the entire update first. Shared images get one GPU texture.
                let images: BTreeMap<_, _> = bitmaps
                    .into_iter()
                    .map(|(path, bitmap)| {
                        let image = match bitmap {
                            Raster::Cached(handle) => handle,
                            Raster::New(raw) => ctx.load_texture(path.to_string_lossy(), raw, egui::TextureOptions::NEAREST),
                        };
                        (path, image)
                    })
                    .collect();
                let sheets = sources.into_iter().map(|source| Sheet { image: images[&source].clone(), source, stale: false }).collect();
                if let Some(board) = board {
                    self.canvas = Some(Canvas::new(board, sheets));
                } else if let Some(canvas) = &mut self.canvas {
                    if !atlases.contains(canvas.brush) {
                        canvas.brush = atlases.0[canvas.palette].firstgid;
                    }
                    canvas.board.atlases = atlases;
                    canvas.sheets = sheets;
                }
            }
            Err(e) if self.canvas.is_none() => self.error = Some(format!("{}: {e}", t("tiles.text_only"))),
            Err(e) => self.error = Some(format!("{}: {e}", t("tiles.refresh_failed"))),
        }
    }

    pub fn panel(&mut self, ui: &mut egui::Ui, inspector: bool) {
        if self.loading() {
            ui.spinner();
            return;
        }
        if inspector && self.error.is_some() {
            ui.colored_label(theme::WARN, t("tiles.refresh_failed"));
            return;
        }
        let Some(canvas) = &mut self.canvas else {
            ui.spinner();
            return;
        };
        egui::ScrollArea::vertical().id_salt(("tile-tools", inspector)).show(ui, |ui| {
            if inspector {
                canvas.inspector_ui(ui);
            } else {
                canvas.layers_ui(ui);
            }
        });
    }

    pub fn loading(&self) -> bool {
        !self.as_text && self.error.is_none() && (self.canvas.is_none() || self.refresh || self.job.is_some())
    }

    pub fn history(&mut self, redo: bool, text: &mut String) {
        if let Some(canvas) = &mut self.canvas {
            canvas.board.history(redo, text);
            canvas.last = None;
            if let Some(selection) = &mut canvas.objects {
                selection.cancel();
            }
        }
    }

    /// False means the ordinary code editor should draw this frame.
    pub fn ui(&mut self, ui: &mut egui::Ui, root: &Path, path: &Path, text: &mut String) -> bool {
        if self.as_text {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(theme::WARN, t("studio.tile_history"));
                if ui.button(t("tiles.show")).clicked() {
                    self.as_text = false;
                    if self.error.take().is_some() {
                        self.refresh = true;
                    }
                }
                if let Some(e) = &self.error {
                    ui.colored_label(theme::WARN, e);
                }
            });
            if self.as_text {
                return false;
            }
        }
        if self.loading() {
            if self.job.is_none() {
                let (root, path) = (root.to_owned(), path.to_owned());
                let input = self.request(text);
                match std::thread::Builder::new().name("spark-tilemap".into()).spawn(move || input.decode(&path, &root)) {
                    Ok(job) => self.job = Some(job),
                    Err(e) => self.accept(ui.ctx(), Err(e.to_string())),
                }
            }
            if self.job.as_ref().is_some_and(Job::is_finished) {
                let result = self.job.take().unwrap().join().unwrap_or_else(|_| Err(t("tiles.atlas_error").into()));
                self.accept(ui.ctx(), result);
            }
        }
        if self.error.is_some() && self.canvas.is_none() {
            self.as_text = true;
            ui.ctx().request_repaint();
            return false;
        }
        if let Some(error) = &self.error {
            // Retain the old board and undo stack through transient image errors.
            // Never let the user paint against an out-of-date palette.
            ui.colored_label(theme::WARN, error);
            ui.horizontal(|ui| {
                if ui.button(t("tiles.retry")).clicked() {
                    self.error = None;
                    self.refresh = true;
                    ui.ctx().request_repaint();
                }
                if ui.button("JSON").clicked() {
                    self.as_text = true;
                }
            });
        } else if self.loading() {
            ui.spinner();
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(32));
        } else if let Some(canvas) = &mut self.canvas {
            self.as_text = canvas.ui(ui, text);
        }
        true
    }
}

impl Canvas {
    fn new(board: Board, sheets: Vec<Sheet>) -> Self {
        Self {
            brush: board.atlases.0.first().map_or(0, |set| set.firstgid),
            objects: board
                .layers
                .is_empty()
                .then(|| Selection::new(board.object_layers.iter().position(|layer| layer.read_only().is_none()).unwrap_or(0))),
            reveal_brush: false,
            layer: board
                .layers
                .iter()
                .position(|layer| layer.read_only().is_none())
                .or_else(|| board.layers.iter().position(|layer| !layer.hidden()))
                .unwrap_or(0),
            board,
            sheets,
            palette: 0,
            zoom: None,
            last: None,
            cursor: None,
            solo: false,
            corner: None,
            sampling: false,
            tool: Tool::Brush,
        }
    }

    fn target(&self) -> Target {
        self.objects.as_ref().map_or(Target::Tiles(self.layer), |s| Target::Objects(s.layer))
    }

    fn select_target(&mut self, target: Target) {
        if target != self.target() {
            self.sampling = false;
            self.board.finish();
            self.last = None;
            match target {
                Target::Tiles(index) => self.select_layer(index),
                Target::Objects(index) => self.objects = Some(Selection::new(index)),
            }
        }
    }

    fn select_layer(&mut self, index: usize) {
        self.objects = None;
        if self.layer == index {
            return;
        }
        let target = &self.board.layers[index];
        // Cross between terrain and spawn data using the sheet already painted on the target.
        // Normal layers keep their sampled brush (including flips) when painting across layers.
        if self.board.layers[self.layer].markers != target.markers
            && let Some(&first) = target.cells.iter().find(|&&gid| gid & ID != 0)
            && let Some(palette) = self.board.atlases.index(first)
            && palette != self.palette
        {
            self.palette = palette;
            // Erase is a tool, not a tile. Never turn it into a spawn brush on a layer switch.
            self.reveal_brush = self.brush & ID != 0;
            if self.reveal_brush {
                self.brush = self.board.atlases.0[palette].firstgid;
            }
        }
        self.layer = index;
        self.last = None;
    }

    fn layers_ui(&mut self, ui: &mut egui::Ui) {
        let layers = &self.board.layers;
        let objects = &self.board.object_layers;
        let mut selected = self.target();
        let hidden = match selected {
            Target::Tiles(i) => layers[i].hidden(),
            Target::Objects(i) => objects[i].hidden(),
        };
        let count = layers.len() + objects.len();
        theme::panel_header(ui, theme::icon::GRID, t("tiles.layers"), &count.to_string(), theme::INFO);
        if count > 1 || hidden {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.solo, t("tiles.solo"));
            });
        }
        if !objects.is_empty() {
            ui.weak(t("tile_objects.title"));
            for (index, layer) in objects.iter().enumerate().rev() {
                let title = layer.title(index);
                let button = egui::Button::selectable(selected == Target::Objects(index), format!("{}  {title}", theme::icon::CUBE))
                    .right_text("")
                    .truncate();
                let hint = format!("{title}\n{}", layer.read_only().unwrap_or(t("tile_objects.hint")));
                if ui.add_sized([ui.available_width(), 22.0], button).on_hover_text(hint).clicked() {
                    selected = Target::Objects(index);
                }
            }
            if !layers.is_empty() {
                ui.separator();
                ui.weak(t("tiles.layer"));
            }
        }
        for (index, layer) in layers.iter().enumerate().rev() {
            let title = layer.title(index);
            let button = egui::Button::selectable(selected == Target::Tiles(index), format!("{}  {title}", theme::icon::GRID))
                .right_text("")
                .truncate();
            let hint = match layer.read_only() {
                Some(reason) => format!("{title}\n{reason}"),
                None if layer.markers => format!("{title}\n{}", t("tiles.markers")),
                None => title.clone(),
            };
            if ui.add_sized([ui.available_width(), 22.0], button).on_hover_text(hint).clicked() {
                selected = Target::Tiles(index);
            }
        }
        self.select_target(selected);
    }

    fn inspector_ui(&mut self, ui: &mut egui::Ui) {
        let board = &self.board;
        let offset = match self.target() {
            Target::Tiles(i) => board.layers[i].offset,
            Target::Objects(i) => board.object_layers[i].offset(),
        };
        if offset != Vec2::ZERO {
            ui.small(tf("tiles.layer_offset", &[("x", &offset.x), ("y", &offset.y)]));
        }
        if let Some(selection) = &self.objects {
            selection.inspector(ui, &board.object_layers[selection.layer]);
            return;
        }
        theme::panel_header(
            ui,
            theme::icon::BRUSH,
            t("sections.tile_tools"),
            &format!("{} × {}", board.width, board.height),
            theme::ACCENT,
        );
        let atlas = &board.atlases.0[self.palette];
        let image = &self.sheets[self.palette].image;
        if let Some(reason) = board.layers[self.layer].read_only() {
            ui.label(format!("{}  {reason}", theme::icon::LOCK));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_value(&mut self.tool, Tool::Brush, t("tiles.brush")).clicked() {
                self.sampling = false;
                if self.brush == 0 {
                    self.brush = atlas.firstgid;
                }
            }
            for (tool, label) in [(Tool::Rect, t("tile_shapes.rect")), (Tool::Fill, t("tiles.fill"))] {
                if ui.selectable_value(&mut self.tool, tool, label).clicked() {
                    self.sampling = false;
                }
            }
            if let Some(set) = &atlas.external {
                // Reuse the tool row, not another full line in the short inspector.
                let name = set.file_name().unwrap_or_default().to_string_lossy();
                let label = egui::Label::new(egui::RichText::new(name).small().weak()).truncate();
                ui.add_sized([ui.available_size_before_wrap().x.max(28.0), 20.0], label).on_hover_ui(|ui| {
                    ui.label(t("tiles.external"));
                    ui.monospace(set.display().to_string());
                    ui.monospace(&atlas.image);
                });
            }
        });
        ui.horizontal(|ui| {
            let (rect, preview) = ui.allocate_exact_size(Vec2::splat(35.0), egui::Sense::hover());
            preview.on_hover_text(board.atlases.tile_hint(self.brush));
            ui.painter().rect_filled(rect, 3.0, theme::SURFACE);
            let mut mesh = egui::Mesh::with_texture(image.id());
            atlas.sample(&mut mesh, image.size_vec2(), rect.shrink(2.0), &board.grid, self.brush);
            ui.painter().add(mesh);
            ui.vertical(|ui| {
                if self.brush == 0 {
                    ui.strong(t("tiles.erase"));
                } else {
                    ui.strong(format!("#{}   ·   {}×{} px", self.brush & ID, atlas.tilewidth, atlas.tileheight));
                }
                if let Some(cell) = self.cursor {
                    let gid = board.layers[self.layer].cells[cell] & ID;
                    let (x, y) = board.cell(cell);
                    ui.add(egui::Label::new(format!("Tiled {x}, {y}   ·   #{gid}")).truncate());
                } else {
                    ui.add(egui::Label::new(&atlas.image).truncate()).on_hover_text(&atlas.image);
                }
            });
        });
        ui.separator();
        let grid = &board.grid;
        let mut kind = format!("{} · {}×{} px", create::layout_name(grid.layout()), grid.tile().x, grid.tile().y);
        if grid.layout().staggers() {
            kind += &format!(" · {}", create::stagger_name(grid.columns_move(), grid.even_moves()));
        }
        ui.add(egui::Label::new(egui::RichText::new(kind).small()).wrap());
        ui.weak(t("tiles.controls"));
        ui.weak(t("tile_shapes.keys"));
    }

    fn palette_ui(&mut self, ui: &mut egui::Ui) {
        let map = &self.board;
        ui.horizontal(|ui| {
            if map.atlases.0.len() > 1 {
                let width = (ui.available_width() * 0.32).clamp(72.0, 148.0);
                ui.scope(|ui| {
                    // ComboBox::width is only a minimum. Long names must leave room for brushes.
                    ui.set_max_width(width);
                    egui::ComboBox::from_id_salt("tile-atlas")
                        .width(width)
                        .selected_text(map.atlases.0[self.palette].label())
                        .truncate()
                        .show_ui(ui, |ui| {
                            for (i, set) in map.atlases.0.iter().enumerate() {
                                if ui.selectable_value(&mut self.palette, i, set.label()).on_hover_text(&set.image).changed() {
                                    self.brush = set.firstgid;
                                    self.sampling = false;
                                    self.reveal_brush = true;
                                    self.last = None;
                                }
                            }
                        })
                        .response
                        .on_hover_text(t("tiles.atlas"));
                });
            }
            let atlas = &map.atlases.0[self.palette];
            let image = &self.sheets[self.palette].image;
            let image_size = image.size_vec2();
            let mut strip =
                egui::ScrollArea::horizontal().id_salt(("tile-palette", self.palette)).min_scrolled_width(35.0).max_height(35.0);
            let content = PALETTE_STEP * atlas.tilecount as f32;
            if std::mem::take(&mut self.reveal_brush) && self.brush != 0 {
                let width = ui.available_width().max(35.0);
                let center = ((self.brush & ID) - atlas.firstgid) as f32 * PALETTE_STEP + 16.0;
                strip = strip.horizontal_scroll_offset((center - width / 2.0).clamp(0.0, (content - width).max(0.0)));
            }
            strip.show_viewport(ui, |ui, visible| {
                let (bounds, _) = ui.allocate_exact_size(egui::vec2(content, 32.0), egui::Sense::hover());
                let mut mesh = egui::Mesh::with_texture(image.id());
                let start = (visible.left() / PALETTE_STEP).floor() as u32;
                let end = ((visible.right() / PALETTE_STEP).ceil() as u32).min(atlas.tilecount);
                for i in start..end {
                    let gid = atlas.firstgid + i;
                    let r = Rect::from_min_size(bounds.min + egui::vec2(i as f32 * PALETTE_STEP, 0.0), Vec2::splat(32.0));
                    let response = ui.interact(r, ui.id().with(gid), egui::Sense::click()).on_hover_ui(|ui| {
                        ui.label(map.atlases.tile_hint(gid));
                    });
                    if response.clicked() {
                        self.brush = gid;
                        self.sampling = false;
                    }
                    let border = if self.brush & ID == gid {
                        theme::ACCENT
                    } else if response.hovered() {
                        theme::TEXT
                    } else {
                        theme::BORDER
                    };
                    ui.painter().rect_stroke(r, 3.0, (1.5, border), egui::StrokeKind::Inside);
                    atlas.sample(&mut mesh, image_size, r.shrink(3.0), &map.grid, gid);
                }
                ui.painter().add(mesh);
            });
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, text: &mut String) -> bool {
        let mut selected = self.target();
        let map = &mut self.board;
        let mut as_text = false;
        let mut zoom_step = 1.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let wide = ui.available_width() >= 940.;
            if wide {
                ui.strong(format!("{}×{}", map.width, map.height));
            }
            let (layer_title, tip) = match selected {
                Target::Tiles(i) => (map.layers[i].title(i), t("tiles.layer")),
                Target::Objects(i) => (map.object_layers[i].title(i), t("tile_objects.title")),
            };
            let layer_width = (ui.available_width() * 0.18).clamp(97., 154.);
            ui.scope(|ui| {
                ui.set_max_width(layer_width);
                egui::ComboBox::from_id_salt("tile-layer")
                    .width(layer_width)
                    .selected_text(&layer_title)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (idx, layer) in map.layers.iter().enumerate() {
                            ui.selectable_value(&mut selected, Target::Tiles(idx), layer.title(idx));
                        }
                        if !map.object_layers.is_empty() {
                            ui.weak(t("tile_objects.title"));
                        }
                        for (idx, layer) in map.object_layers.iter().enumerate() {
                            ui.selectable_value(&mut selected, Target::Objects(idx), layer.title(idx));
                        }
                    })
                    .response
                    .on_hover_text(format!("{tip}: {layer_title}"));
            });
            if matches!(selected, Target::Tiles(_)) {
                theme::divider(ui);
                let mut tool =
                    |glyph: &str, label: &str, active: bool| theme::command_button(ui, glyph, if wide { label } else { "" }, active, label);
                if tool(theme::icon::BRUSH, t("tiles.brush"), self.tool == Tool::Brush && !self.sampling && self.brush != 0).clicked() {
                    self.sampling = false;
                    self.tool = Tool::Brush;
                    if self.brush == 0 {
                        self.brush = map.atlases.0[self.palette].firstgid;
                    }
                }
                if tool(theme::icon::PLANE, t("tile_shapes.rect"), self.tool == Tool::Rect && !self.sampling).clicked() {
                    self.sampling = false;
                    self.tool = Tool::Rect;
                }
                if tool(theme::icon::FILL, t("tiles.fill"), self.tool == Tool::Fill && !self.sampling).clicked() {
                    self.sampling = false;
                    self.tool = Tool::Fill;
                }
                if tool(theme::icon::PICK, t("studio.sample_tile"), self.sampling).clicked() {
                    self.sampling = !self.sampling;
                }
                if tool(theme::icon::ERASER, t("tiles.erase"), self.brush == 0 && !self.sampling).clicked() {
                    self.brush = 0;
                    self.sampling = false;
                }
                if theme::icon_button(ui, theme::icon::ROTATE, false, t("tile_shapes.turn")).clicked() {
                    self.brush = map.grid.turned(self.brush);
                }
                if theme::icon_button(ui, theme::icon::MIRROR, false, t("tile_shapes.mirror")).clicked() {
                    self.brush = map.grid.mirrored(self.brush, false);
                }
                if self.sampling && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                    self.sampling = false;
                }
            }
            theme::divider(ui);
            for (redo, icon, key, enabled) in [
                (false, theme::icon::UNDO, "scene.undo", !map.undo.is_empty()),
                (true, theme::icon::REDO, "scene.redo", !map.redo.is_empty()),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(icon)).on_hover_text(t(key)).clicked() {
                    if let Some(selection) = &mut self.objects {
                        selection.cancel();
                    }
                    map.history(redo, text);
                }
            }
            if ui.button("−").clicked() {
                zoom_step = 0.8;
            }
            if ui.selectable_label(self.zoom.is_none(), t("asset.fit")).clicked() {
                self.zoom = None;
            }
            if ui.button("+").clicked() {
                zoom_step = 1.25;
            }
            ui.menu_button(t("studio.coverage"), |ui| {
                ui.set_max_width(320.);
                egui::ScrollArea::vertical().max_height(280.).show(ui, |ui| {
                    let mut line = |name: String, reason: Option<&str>| {
                        if let Some(reason) = reason {
                            ui.label(format!("{name} · {reason}"));
                        } else {
                            ui.colored_label(theme::TEXT, format!("{name} · {}", t("studio.editable")));
                        }
                    };
                    for (n, layer) in map.layers.iter().enumerate() {
                        line(layer.title(n), layer.read_only());
                    }
                    for (n, layer) in map.object_layers.iter().enumerate() {
                        line(layer.title(n), layer.read_only());
                    }
                    for name in &map.preserved.omitted {
                        line(name.clone(), Some(t("studio.only_json")));
                    }
                    ui.separator();
                    ui.label(t("tiles.preserved_hint"));
                });
            });
            let json_label = if wide { t("studio.tile_json") } else { "JSON" };
            if theme::command_button(ui, theme::icon::CODE, json_label, false, t("studio.tile_json"))
                .on_hover_text(t("studio.tile_history"))
                .clicked()
            {
                as_text = true;
            }
        });
        self.select_target(selected);
        if let Some(notice) = self.board.preserved.notice() {
            let label = egui::Label::new(egui::RichText::new(&notice).small().color(theme::WARN)).truncate();
            ui.add(label).on_hover_text(format!("{notice}\n{}", t("tiles.preserved_hint")));
        }
        if let Some(selection) = &mut self.objects {
            if as_text {
                selection.cancel();
            }
            selection.toolbar(ui, &self.board.object_layers[selection.layer]);
        } else {
            self.palette_ui(ui);
        }
        let map = &mut self.board;
        let viewport = map.view_bounds(self.solo.then_some(selected));
        let full = viewport.size();
        let space = (ui.available_size() - Vec2::splat(4.0)).max(Vec2::splat(1.0));
        let fit = (space / full).min_elem().min(2.0);
        if zoom_step != 1.0 {
            self.zoom = Some((self.zoom.unwrap_or(fit) * zoom_step).clamp(fit.min(0.1), 8.0));
        }
        let zoom = self.zoom.unwrap_or(fit);
        let step = at(map.grid.tile()) * zoom;
        let size = full * zoom;
        let mut current = None;
        let mut movement = None;
        let tool = if ui.input(|i| i.modifiers.shift) { Tool::Fill } else { self.tool };
        let mut block = None;
        egui::ScrollArea::both().id_salt("tile-board").auto_shrink([false, false]).show(ui, |ui| {
            let (bounds, response) = ui.allocate_exact_size(space.max(size), egui::Sense::click_and_drag());
            let origin = bounds.center() - viewport.center().to_vec2() * zoom;
            let offset = if self.objects.is_some() { Vec2::ZERO } else { map.layers[self.layer].offset };
            let clip = ui.clip_rect().intersect(bounds);
            // The visible part of the map, seen from a layer.
            let part = |offset: Vec2| {
                let start = origin + offset * zoom;
                Rect::from_min_max(((clip.min - start) / zoom).to_pos2(), ((clip.max - start) / zoom).to_pos2())
            };
            let shape = |offset: Vec2, index: usize| -> Vec<Pos2> {
                map.outline(index).into_iter().map(|p| origin + (offset + p) * zoom).collect()
            };
            let base = Color32::from_rgb(28, 38, 53);
            if map.grid.layout() == TileLayout::Orthogonal {
                ui.painter().rect_filled(
                    Rect::from_min_size(origin + map.area().min.to_vec2() * zoom, map.area().size() * zoom),
                    0.0,
                    base,
                );
            } else {
                for i in map.visible(part(Vec2::ZERO)) {
                    ui.painter().add(egui::Shape::convex_polygon(shape(Vec2::ZERO, i), base, (1.0, base)));
                }
            }
            for (i, layer) in map.layers.iter().enumerate() {
                if (self.solo && (self.objects.is_some() || i != self.layer)) || (!self.solo && layer.hidden()) {
                    continue;
                }
                let tint = if self.solo && layer.hidden() { Color32::WHITE } else { layer.tint };
                let start = origin + layer.offset * zoom;
                // Pictures that stay in their cells can be batched by atlas in any order. Taller ones cover their
                // neighbours, so a batch ends where the next tile comes from another image.
                let apart = map.grid.layout() == TileLayout::Orthogonal
                    && map.atlases.0.iter().all(|set| set.size() == map.grid.tile() && set.offset() == engine::Vec2::ZERO);
                let mut meshes: Vec<(usize, egui::Mesh, Vec2)> = Vec::new();
                for cell in map.visible(part(layer.offset)) {
                    let gid = layer.cells[cell];
                    let Some(index) = map.atlases.index(gid) else { continue };
                    let from = if apart { 0 } else { meshes.len().saturating_sub(1) };
                    let batch = match meshes[from..].iter().position(|m| m.0 == index) {
                        Some(n) => from + n,
                        None => {
                            // TextureHandle::size takes the texture-manager lock. Query once per batch, not per cell.
                            let sheet = &self.sheets[index].image;
                            meshes.push((index, egui::Mesh::with_texture(sheet.id()), sheet.size_vec2()));
                            meshes.len() - 1
                        }
                    };
                    let (_, mesh, pixels) = &mut meshes[batch];
                    let place = start + at(map.grid.origin(map.cell(cell))) * zoom;
                    map.atlases.0[index].tile(mesh, *pixels, &map.grid, (place, zoom), gid, tint);
                }
                for (_, mesh, _) in meshes {
                    ui.painter().add(mesh);
                }
            }
            if step.min_elem() > 8.0 {
                let line = egui::Stroke::new(0.5, Color32::from_white_alpha(32));
                for i in map.visible(part(offset)) {
                    ui.painter().add(egui::Shape::closed_line(shape(offset, i), line));
                }
            }
            if map.grid.layout() == TileLayout::Orthogonal {
                let rect = Rect::from_min_size(origin + (offset + map.area().min.to_vec2()) * zoom, map.area().size() * zoom);
                ui.painter().rect_stroke(rect, 0.0, (1.0, theme::TEXT_DIM), egui::StrokeKind::Outside);
            }
            // Tiled objects are an authoring overlay, never a paint target. Draw the
            // active layer last and only let that layer own a primary-button drag.
            if !self.solo {
                for (i, layer) in map.object_layers.iter().enumerate() {
                    if !layer.hidden() && self.objects.as_ref().is_none_or(|s| s.layer != i) {
                        layer.draw(ui, layer.view(origin, zoom, &map.grid), None);
                    }
                }
            }
            if let Some(selection) = &mut self.objects {
                let layer = &map.object_layers[selection.layer];
                if self.solo || !layer.hidden() {
                    let view = layer.view(origin, zoom, &map.grid);
                    movement = selection.interact(ui, &response, layer, view);
                    layer.draw(ui, view, Some(selection));
                    if movement.is_some() {
                        selection.cancel();
                    }
                }
                return;
            }
            if let Some(p) = response.hover_pos().or_else(|| response.interact_pointer_pos())
                && ui.clip_rect().contains(p)
                && let Some(cell) = map.index(map.grid.cell_at(glam((p - origin) / zoom - offset)))
            {
                self.cursor = Some(cell);
                if ui.input(|i| i.focused) && !ui.ctx().egui_wants_keyboard_input() {
                    let key = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
                    if key(egui::Key::Z) {
                        self.brush = map.grid.turned(self.brush);
                    }
                    if key(egui::Key::X) {
                        self.brush = map.grid.mirrored(self.brush, false);
                    }
                    if key(egui::Key::Y) {
                        self.brush = map.grid.mirrored(self.brush, true);
                    }
                }
                let covered: Vec<usize> = match self.corner {
                    Some((corner, _)) => map.block(corner, cell).collect(),
                    None => vec![cell],
                };
                let erasing = self.brush & ID == 0 || self.corner.is_some_and(|c| c.1);
                // What a click would put there. Past a few hundred tiles the outline says enough.
                if !self.sampling
                    && !erasing
                    && map.layers[self.layer].read_only().is_none()
                    && covered.len() <= 1024
                    && let Some(index) = map.atlases.index(self.brush)
                {
                    let sheet = &self.sheets[index].image;
                    let mut mesh = egui::Mesh::with_texture(sheet.id());
                    let mut order = covered.clone();
                    order.sort_by_key(|&i| map.grid.depth(map.cell(i)));
                    for i in order {
                        let place = origin + (offset + at(map.grid.origin(map.cell(i)))) * zoom;
                        let tint = Color32::from_white_alpha(170);
                        map.atlases.0[index].tile(&mut mesh, sheet.size_vec2(), &map.grid, (place, zoom), self.brush, tint);
                    }
                    ui.painter().add(mesh);
                }
                let color = if erasing && !self.sampling { theme::WARN } else { theme::ACCENT };
                let fill = if covered.len() > 1 { color.gamma_multiply(0.18) } else { Color32::TRANSPARENT };
                for &i in &covered {
                    ui.painter().add(egui::Shape::convex_polygon(shape(offset, i), fill, (1.5, color)));
                }
                let (x, y) = map.cell(cell);
                let pointer =
                    |b| response.clicked_by(b) || (response.is_pointer_button_down_on() && ui.input(|i| i.pointer.button_down(b)));
                let active = &map.layers[self.layer];
                response.clone().on_hover_ui(|ui| {
                    if let Some(reason) = active.read_only() {
                        ui.label(reason);
                    }
                    let gid = active.cells[cell] & ID;
                    ui.label(format!("{} ({x}, {y})  ·  GID {gid}", t("tiles.cell")));
                    if active.spans[cell].is_empty() {
                        ui.label(t("tile_shapes.no_chunk"));
                    }
                    if let Some(code) = map.lookup(self.layer, (x, y)) {
                        ui.code(format!("{code}  -- {}", map.atlases.script_id(gid)));
                        ui.weak(t("tiles.copy_lookup"));
                    } else {
                        ui.label(t("tiles.ambiguous"));
                    }
                });
                if response.middle_clicked() && ui.input(|i| i.modifiers.command) {
                    if let Some(code) = map.lookup(self.layer, (x, y)) {
                        ui.ctx().copy_text(code);
                    }
                } else if (response.middle_clicked() || self.sampling && response.clicked()) && (self.solo || !active.hidden()) {
                    self.sampling = false;
                    // Eyedropper samples the orientation as well as the atlas cell.
                    self.brush = active.cells[cell];
                    if let Some(index) = map.atlases.index(self.brush) {
                        self.palette = index;
                        self.reveal_brush = true;
                        ui.ctx().request_repaint();
                    }
                } else if !self.sampling && active.read_only().is_none() {
                    use egui::PointerButton::{Primary, Secondary};
                    if tool == Tool::Rect {
                        let pressed = |b| response.is_pointer_button_down_on() && ui.input(|i| i.pointer.button_pressed(b));
                        if pressed(Primary) || pressed(Secondary) {
                            self.corner = Some((cell, !pressed(Primary)));
                        } else if ui.input(|i| i.pointer.any_released())
                            && let Some((corner, erase)) = self.corner.take()
                        {
                            block = Some((corner, cell, if erase { 0 } else { self.brush }));
                        }
                    } else {
                        let filling = tool == Tool::Fill;
                        let erase = if filling { response.secondary_clicked() } else { pointer(Secondary) };
                        let paint = if filling { response.clicked() } else { pointer(Primary) };
                        if erase {
                            current = Some((cell, 0));
                        } else if paint {
                            current = Some((cell, self.brush));
                        }
                    }
                }
            }
            if self.corner.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape) || !i.pointer.any_down()) {
                self.corner = None;
            }
        });
        if let Some((a, b, brush)) = block {
            let cells = map.block(a, b);
            if map.put(self.layer, cells, brush) {
                map.write_text(text);
                ui.ctx().request_repaint();
            }
            map.finish();
        }
        if movement.is_some_and(|m| map.move_object(m)) {
            map.write_text(text);
            ui.ctx().request_repaint();
        }
        if let Some((point, brush)) = current {
            let changed = if tool == Tool::Fill {
                map.fill(self.layer, point, brush)
            } else {
                map.paint(self.layer, self.last.unwrap_or(point), point, brush)
            };
            if changed {
                map.write_text(text);
                ui.ctx().request_repaint();
            }
            self.last = Some(point);
        } else {
            self.last = None;
        }
        if !ui.input(|i| i.pointer.any_down()) {
            map.finish();
            self.last = None;
        }
        as_text
    }
}
