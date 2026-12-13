//! Visual editing for a finite orthogonal Tiled map. The code tab owns the
//! original document, drafts, conflicts and save. Patch only the edited number tokens.

mod objects;

use objects::{Movement, ObjectLayer, Selection, Target};

use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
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

const ID: u32 = 0x0fff_ffff;
const CELL_LIMIT: usize = 262_144;
const HISTORY_LIMIT: usize = 64;
const MAX_TILESET_BYTES: u64 = 8 << 20;
const PALETTE_STEP: f32 = 34.0;
// Bound the whole palette, not merely one texture: maps can share an image across sets.
const PALETTE_BYTES: u64 = 96 << 20;

#[derive(Deserialize)]
struct Source<'a> {
    orientation: String,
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
    #[serde(default, borrow)]
    objects: Vec<&'a RawValue>,
    #[serde(borrow)]
    layers: Option<Vec<SourceLayer<'a>>>,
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
    // Byte ranges in the immutable source, never in the growing/shrinking edited text.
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

struct Board {
    tile: Vec2,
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
    fn grid_size(&self) -> Vec2 {
        egui::vec2(self.width as f32, self.height as f32) * self.tile
    }

    fn update_bounds(&mut self) {
        let size = self.grid_size();
        let mut bounds = Rect::from_min_size(Pos2::ZERO, size);
        // An off-map object archived on a hidden layer must not shrink the visible map.
        for layer in self.layers.iter().filter(|l| !l.hidden()) {
            bounds = bounds.union(Rect::from_min_size(layer.offset.to_pos2(), size));
        }
        self.bounds = self.object_layers.iter().filter(|l| !l.hidden()).fold(bounds, |rect, layer| layer.extend(rect));
    }

    fn view_bounds(&self, solo: Option<Target>) -> Rect {
        let grid = Rect::from_min_size(Pos2::ZERO, self.grid_size());
        match solo {
            None => self.bounds,
            Some(Target::Tiles(i)) => grid.union(grid.translate(self.layers[i].offset)),
            Some(Target::Objects(i)) => self.object_layers[i].extend(grid),
        }
    }

    /// The editor labels the zero-based Tiled cell; the script wants one-based coordinates
    /// and looks up the first matching layer. Never offer code that would read a different layer.
    fn lookup(&self, layer: usize, x: usize, y: usize) -> Option<String> {
        let name = &self.layers[layer].name;
        if name.chars().any(char::is_control) || self.layers[..layer].iter().any(|prior| prior.name == *name) {
            return None;
        }
        let key = serde_json::to_string(name).ok()?;
        Some(format!("map:get({}, {}, {key})", x + 1, y + 1))
    }

    fn parse(text: &str, path: &Path, root: &Path) -> Result<Self, String> {
        let map: Source<'_> = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let unsupported = t("tiles.unsupported");
        let count = map.width.saturating_mul(map.height);
        if map.orientation != "orthogonal" || map.infinite || !(1..=CELL_LIMIT).contains(&count) {
            return Err(unsupported.into());
        }
        let sets = map.tilesets.into_iter().map(|set| Atlas::read(set, path, root)).collect::<Result<Vec<_>, _>>()?;
        let tile = egui::vec2(map.tilewidth as f32, map.tileheight as f32);
        if tile.min_elem() == 0.0 || tile.max_elem() > 4096.0 {
            return Err(unsupported.into());
        }
        // Object-only maps have a pixel grid, but don't need a dummy image.
        let atlases = if sets.is_empty() { Atlases(sets) } else { Atlases::checked(sets, map.tilewidth, map.tileheight)? };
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
            if (layer.width, layer.height) != (map.width, map.height) || (layers.len() + 1) * count > CELL_LIMIT {
                return Err(unsupported.into());
            }
            let data = layer.data.ok_or(unsupported)?.get();
            if !data.starts_with('[') {
                return Err(unsupported.into());
            }
            // Tiled can retain a blank starter layer before a tileset has been
            // chosen. Preserve it, but never offer a paint tool with no atlas.
            if atlases.0.is_empty() {
                if !data[1..data.len() - 1].split(',').map(str::trim).eq(std::iter::repeat_n("0", count)) {
                    return Err(unsupported.into());
                }
                continue;
            }
            let mut cells = Vec::with_capacity(count);
            let mut spans = Vec::with_capacity(count);
            // RawValue borrows an already validated JSON array from text. Walk
            // its unsigned integer tokens without parsing or rewriting other fields.
            let offset = data.as_ptr() as usize - text.as_ptr() as usize;
            for token in data[1..data.len() - 1].split(',').map(str::trim) {
                let gid: u32 = token.parse().map_err(|_| unsupported)?;
                if cells.len() >= count || !atlases.contains(gid) || (gid & 0x2000_0000 != 0 && map.tilewidth != map.tileheight) {
                    return Err(unsupported.into());
                }
                let start = offset + (token.as_ptr() as usize - data.as_ptr() as usize);
                spans.push(start..start + token.len());
                cells.push(gid);
            }
            if cells.len() != count {
                return Err(unsupported.into());
            }
            layers.push(Layer { offset: style.offset, tint: style.tint, name, locked: style.locked, markers: style.markers, cells, spans });
        }
        if layers.is_empty() && object_layers.is_empty() {
            return Err(unsupported.into());
        }
        let mut board = Self {
            tile,
            preserved,
            bounds: Rect::NOTHING,
            object_layers,
            width: map.width,
            height: map.height,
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

    fn paint(&mut self, layer: usize, from: (usize, usize), to: (usize, usize), brush: u32) -> bool {
        if self.layers[layer].read_only().is_some() {
            return false;
        }
        let n = from.0.abs_diff(to.0).max(from.1.abs_diff(to.1)).max(1);
        let before = self.stroke.len();
        for i in 0..=n {
            let lerp = |a: usize, b: usize| (a * (n - i) + b * i + n / 2) / n;
            let cell = lerp(from.1, to.1) * self.width + lerp(from.0, to.0);
            let old = self.layers[layer].cells[cell];
            if old != brush {
                let edit = Edit { layer, cell, old, new: brush };
                self.set(edit, brush);
                self.stroke.push(edit);
            }
        }
        self.stroke.len() != before
    }

    /// Flood only edge-connected cells with the same GID and transform. Mark a
    /// cell when queued so a large blank map cannot queue the same cell twice.
    fn fill(&mut self, layer: usize, (x, y): (usize, usize), brush: u32) -> bool {
        let start = y * self.width + x;
        let old = self.layers[layer].cells[start];
        if self.layers[layer].read_only().is_some() || old == brush {
            return false;
        }
        self.finish();
        let mut pending = vec![start];
        self.layers[layer].cells[start] = brush;
        while let Some(cell) = pending.pop() {
            let edit = Edit { layer, cell, old, new: brush };
            self.set(edit, brush);
            self.stroke.push(edit);
            let cells = &mut self.layers[layer].cells;
            let width = self.width;
            let height = self.height;
            let mut queue = |i: usize| {
                if cells[i] == old {
                    cells[i] = brush;
                    pending.push(i);
                }
            };
            if !cell.is_multiple_of(width) {
                queue(cell - 1);
            }
            if cell % width + 1 < width {
                queue(cell + 1);
            }
            if cell >= width {
                queue(cell - width);
            }
            if cell / width + 1 < height {
                queue(cell + width);
            }
        }
        self.finish();
        true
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

    fn validate(&self, width: u32, height: u32) -> Result<(), String> {
        if let Some(offset) = &self.tileoffset
            && (offset.x != 0.0 || offset.y != 0.0)
        {
            return Err(tf("tiles.set_offset", &[("x", &offset.x), ("y", &offset.y)]));
        }
        if self.firstgid == 0
            || self.columns == 0
            || self.tilecount == 0
            || self.firstgid.saturating_add(self.tilecount - 1) > ID
            || self.tilewidth != width
            || self.tileheight != height
            || width == 0
            || height == 0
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

    fn tile(&self, mesh: &mut egui::Mesh, size: Vec2, cell: Rect, gid: u32, color: Color32) {
        if gid & ID == 0 {
            return;
        }
        let id = (gid & ID) - self.firstgid;
        let offset = egui::vec2((id % self.columns) as f32, (id / self.columns) as f32);
        let tile = egui::vec2(self.tilewidth as f32, self.tileheight as f32);
        let origin = Vec2::splat(self.margin as f32) + offset * (tile + Vec2::splat(self.spacing as f32));
        let first = mesh.vertices.len() as u32;
        for mut p in [Vec2::ZERO, Vec2::X, Vec2::splat(1.0), Vec2::Y] {
            let pos = cell.min + p * cell.size();
            if gid & 0x8000_0000 != 0 {
                p.x = 1.0 - p.x;
            }
            if gid & 0x4000_0000 != 0 {
                p.y = 1.0 - p.y;
            }
            if gid & 0x2000_0000 != 0 {
                std::mem::swap(&mut p.x, &mut p.y);
            }
            let uv = ((origin + p * tile) / size).to_pos2();
            mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
        }
        mesh.indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
    }
}

/// Ordered, disjoint GID ranges. Empty only on object-only maps. Gaps are legal but not paintable.
#[derive(Clone)]
struct Atlases(Vec<Atlas>);

impl Atlases {
    fn checked(sets: Vec<Atlas>, width: u32, height: u32) -> Result<Self, String> {
        if sets.is_empty() {
            return Err(t("tiles.unsupported").into());
        }
        let mut next = 1;
        for set in &sets {
            set.validate(width, height)?;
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
        let Some(first) = self.0.first() else {
            return Ok(self);
        };
        let (w, h) = (first.tilewidth, first.tileheight);
        for set in &mut self.0 {
            if let Some(path) = &set.external {
                *set = Atlas::read_external(path, set.firstgid, root)?;
            }
        }
        Self::checked(self.0, w, h)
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
    last: Option<(usize, usize)>,
    cursor: Option<(usize, usize)>,
    solo: bool,
    fill: bool,
    #[cfg(test)]
    grid: Rect,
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
            fill: false,
            #[cfg(test)]
            grid: Rect::NOTHING,
        }
    }

    fn target(&self) -> Target {
        self.objects.as_ref().map_or(Target::Tiles(self.layer), |s| Target::Objects(s.layer))
    }

    fn select_target(&mut self, target: Target) {
        if target != self.target() {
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
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{} · {}", t("tiles.layers"), count));
            if count > 1 || hidden {
                ui.checkbox(&mut self.solo, t("tiles.solo"));
            }
        });
        if !objects.is_empty() {
            ui.weak(t("tile_objects.title"));
            for (index, layer) in objects.iter().enumerate().rev() {
                let title = layer.title(index);
                let button = egui::Button::selectable(selected == Target::Objects(index), &title).truncate();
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
            let button = egui::Button::selectable(selected == Target::Tiles(index), &title).truncate();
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
        let atlas = &board.atlases.0[self.palette];
        let image = &self.sheets[self.palette].image;
        if let Some(reason) = board.layers[self.layer].read_only() {
            ui.label(format!("{}  {reason}", theme::icon::LOCK));
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.fill, false, t("tiles.brush"));
            ui.selectable_value(&mut self.fill, true, t("tiles.fill"));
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
            atlas.tile(&mut mesh, image.size_vec2(), rect.shrink(2.0), self.brush, Color32::WHITE);
            ui.painter().add(mesh);
            ui.vertical(|ui| {
                if self.brush == 0 {
                    ui.strong(t("tiles.erase"));
                } else {
                    ui.strong(format!("#{}   ·   {}×{} px", self.brush & ID, atlas.tilewidth, atlas.tileheight));
                }
                if let Some((x, y)) = self.cursor {
                    let gid = board.layers[self.layer].cells[y * board.width + x] & ID;
                    ui.add(egui::Label::new(format!("Tiled {x}, {y}   ·   #{gid}")).truncate());
                } else {
                    ui.add(egui::Label::new(&atlas.image).truncate()).on_hover_text(&atlas.image);
                }
            });
        });
        ui.separator();
        ui.weak(t("tiles.controls"));
    }

    fn palette_ui(&mut self, ui: &mut egui::Ui) {
        let map = &self.board;
        ui.horizontal(|ui| {
            if map.atlases.0.len() > 1 {
                let width = (ui.available_width() * 0.32).clamp(72.0, 148.0);
                ui.scope(|ui| {
                    // ComboBox::width is only a minimum. Long names must leave room for Erase and the brushes.
                    ui.set_max_width(width);
                    egui::ComboBox::from_id_salt("tile-atlas")
                        .width(width)
                        .selected_text(map.atlases.0[self.palette].label())
                        .truncate()
                        .show_ui(ui, |ui| {
                            for (i, set) in map.atlases.0.iter().enumerate() {
                                if ui.selectable_value(&mut self.palette, i, set.label()).on_hover_text(&set.image).changed() {
                                    self.brush = set.firstgid;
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
            if ui.selectable_label(self.brush == 0, t("tiles.erase")).clicked() {
                self.brush = 0;
            }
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
                    }
                    let border = if self.brush & ID == gid {
                        theme::ACCENT
                    } else if response.hovered() {
                        theme::TEXT
                    } else {
                        theme::BORDER
                    };
                    ui.painter().rect_stroke(r, 3.0, (1.5, border), egui::StrokeKind::Inside);
                    atlas.tile(&mut mesh, image_size, r.shrink(3.0), gid, Color32::WHITE);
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
            ui.strong(format!("{}×{}", map.width, map.height));
            let (layer_title, tip) = match selected {
                Target::Tiles(i) => (map.layers[i].title(i), t("tiles.layer")),
                Target::Objects(i) => (map.object_layers[i].title(i), t("tile_objects.title")),
            };
            ui.scope(|ui| {
                ui.set_max_width(97.0);
                egui::ComboBox::from_id_salt("tile-layer")
                    .width(97.0)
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
            if ui.button("JSON").on_hover_text(t("asset.open_text")).clicked() {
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
        let tile = map.tile;
        let viewport = map.view_bounds(self.solo.then_some(selected));
        let full = viewport.size();
        let space = (ui.available_size() - Vec2::splat(4.0)).max(Vec2::splat(1.0));
        let fit = (space / full).min_elem().min(2.0);
        if zoom_step != 1.0 {
            self.zoom = Some((self.zoom.unwrap_or(fit) * zoom_step).clamp(fit.min(0.1), 8.0));
        }
        let zoom = self.zoom.unwrap_or(fit);
        let step = tile * zoom;
        let size = full * zoom;
        let mut current = None;
        let mut movement = None;
        let filling = self.fill || ui.input(|i| i.modifiers.shift);
        egui::ScrollArea::both().id_salt("tile-board").auto_shrink([false, false]).show(ui, |ui| {
            let (bounds, response) = ui.allocate_exact_size(space.max(size), egui::Sense::click_and_drag());
            let origin = bounds.center() - viewport.center().to_vec2() * zoom;
            let grid = |offset: Vec2| Rect::from_min_size(origin + offset * zoom, map.grid_size() * zoom);
            let rect = grid(if self.objects.is_some() { Vec2::ZERO } else { map.layers[self.layer].offset });
            #[cfg(test)]
            {
                self.grid = rect;
            }
            let clip = ui.clip_rect().intersect(bounds);
            let visible = |rect: Rect| {
                let first = ((clip.min - rect.min) / step).floor();
                let last = ((clip.max - rect.min) / step).ceil();
                (first.y as usize..(last.y as usize).min(map.height), first.x as usize..(last.x as usize).min(map.width))
            };
            let cell = |rect: Rect, x: usize, y: usize| Rect::from_min_size(rect.min + egui::vec2(x as f32, y as f32) * step, step);
            ui.painter().rect_filled(grid(Vec2::ZERO), 0.0, Color32::from_rgb(28, 38, 53));
            // Grid-aligned cells never overlap within a layer. Batch visible cells by atlas
            // there, then submit that layer before drawing the next one (even for alpha).
            for (i, layer) in map.layers.iter().enumerate() {
                if (self.solo && (self.objects.is_some() || i != self.layer)) || (!self.solo && layer.hidden()) {
                    continue;
                }
                let rect = grid(layer.offset);
                let (rows, cols) = visible(rect);
                let tint = if self.solo && layer.hidden() { Color32::WHITE } else { layer.tint };
                let mut meshes = BTreeMap::new();
                for y in rows {
                    for x in cols.clone() {
                        let gid = layer.cells[y * map.width + x];
                        let Some(index) = map.atlases.index(gid) else { continue };
                        let sheet = &self.sheets[index].image;
                        // TextureHandle::size takes the texture-manager lock. Query once per batch, not per cell.
                        let (mesh, pixels) =
                            meshes.entry(index).or_insert_with(|| (egui::Mesh::with_texture(sheet.id()), sheet.size_vec2()));
                        map.atlases.0[index].tile(mesh, *pixels, cell(rect, x, y), gid, tint);
                    }
                }
                for (mesh, _) in meshes.into_values() {
                    ui.painter().add(mesh);
                }
            }
            let cell = |x, y| cell(rect, x, y);
            let (rows, cols) = visible(rect);
            if step.min_elem() > 8.0 {
                for y in rows {
                    for x in cols.clone() {
                        ui.painter().rect_stroke(cell(x, y), 0.0, (0.5, Color32::from_white_alpha(32)), egui::StrokeKind::Inside);
                    }
                }
            }
            ui.painter().rect_stroke(rect, 0.0, (1.0, theme::TEXT_DIM), egui::StrokeKind::Outside);
            // Tiled objects are an authoring overlay, never a paint target. Draw the
            // active layer last and only let that layer own a primary-button drag.
            if !self.solo {
                for (i, layer) in map.object_layers.iter().enumerate() {
                    if !layer.hidden() && self.objects.as_ref().is_none_or(|s| s.layer != i) {
                        layer.draw(ui, layer.view(origin, zoom), None);
                    }
                }
            }
            if let Some(selection) = &mut self.objects {
                let layer = &map.object_layers[selection.layer];
                if self.solo || !layer.hidden() {
                    let view = layer.view(origin, zoom);
                    movement = selection.interact(ui, &response, layer, view);
                    layer.draw(ui, view, Some(selection));
                    if movement.is_some() {
                        selection.cancel();
                    }
                }
                return;
            }
            if let Some(p) = response.hover_pos().or_else(|| response.interact_pointer_pos())
                && rect.contains(p)
                && ui.clip_rect().contains(p)
            {
                let q = (p - rect.min) / step;
                let (x, y) = ((q.x as usize).min(map.width - 1), (q.y as usize).min(map.height - 1));
                self.cursor = Some((x, y));
                ui.painter().rect_stroke(cell(x, y), 0.0, (1.5, theme::ACCENT), egui::StrokeKind::Inside);
                let pointer =
                    |b| response.clicked_by(b) || (response.is_pointer_button_down_on() && ui.input(|i| i.pointer.button_down(b)));
                let active = &map.layers[self.layer];
                response.clone().on_hover_ui(|ui| {
                    if let Some(reason) = active.read_only() {
                        ui.label(reason);
                    }
                    let gid = active.cells[y * map.width + x] & ID;
                    ui.label(format!("{} ({x}, {y})  ·  GID {gid}", t("tiles.cell")));
                    if let Some(code) = map.lookup(self.layer, x, y) {
                        ui.code(format!("{code}  -- {}", map.atlases.script_id(gid)));
                        ui.weak(t("tiles.copy_lookup"));
                    } else {
                        ui.label(t("tiles.ambiguous"));
                    }
                });
                if response.middle_clicked() && ui.input(|i| i.modifiers.command) {
                    if let Some(code) = map.lookup(self.layer, x, y) {
                        ui.ctx().copy_text(code);
                    }
                } else if response.middle_clicked() && (self.solo || !active.hidden()) {
                    // Eyedropper samples the orientation as well as the atlas cell.
                    self.brush = active.cells[y * map.width + x];
                    if let Some(index) = map.atlases.index(self.brush) {
                        self.palette = index;
                        self.reveal_brush = true;
                        ui.ctx().request_repaint();
                    }
                } else if active.read_only().is_none() {
                    let erase = if filling { response.secondary_clicked() } else { pointer(egui::PointerButton::Secondary) };
                    let paint = if filling { response.clicked() } else { pointer(egui::PointerButton::Primary) };
                    if erase {
                        current = Some(((x, y), 0));
                    } else if paint {
                        current = Some(((x, y), self.brush));
                    }
                }
            }
        });
        if movement.is_some_and(|m| map.move_object(m)) {
            map.write_text(text);
            ui.ctx().request_repaint();
        }
        if let Some((point, brush)) = current {
            let changed =
                if filling { map.fill(self.layer, point, brush) } else { map.paint(self.layer, self.last.unwrap_or(point), point, brush) };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::documents::Document;
    use engine::{Game, World, run_frame, script::ScriptGame};
    use spark_project::template::{Template, write_template_kind};

    /// Paint a platform, move the start and put a pickup in the runner's path.
    /// Play must use the saved brushes, not a second set of coded positions.
    #[test]
    fn a_stroke_in_the_platformer_changes_the_playable_floor() {
        use egui::PointerButton::{Middle, Primary, Secondary};

        let root = std::env::temp_dir().join(format!(
            "spark-tile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        write_template_kind(&root, "Cliffside", Template::Platformer).unwrap();
        let path = root.join("assets/terrain/valley.tmj");
        let mut doc = Document::load(&path).unwrap();
        let original = doc.text.clone();
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let mut editor = TileEditor::default();
        let initial = editor.request(&doc.text).decode(&path, &root);
        editor.accept(&ctx, initial);
        let mut canvas = editor.canvas.take().unwrap();
        assert_eq!(canvas.sheets.len(), 2);
        assert_eq!(canvas.board.layers[0].name, "terrain");
        assert_eq!(canvas.board.layers[1].name, "markers");
        let frame = |canvas: &mut Canvas, text: &mut String, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(440.0, 270.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                canvas.ui(ui, text);
            });
            out.textures_delta.clear();
        };
        // Let egui apply the 150% zoom before measuring the clickable cells.
        frame(&mut canvas, &mut doc.text, vec![]);
        frame(&mut canvas, &mut doc.text, vec![]);
        let grid = canvas.grid;
        let width = canvas.board.width;
        let step = grid.size() / egui::vec2(width as f32, canvas.board.height as f32);
        let cell = |x: usize, y: usize| grid.min + step * egui::vec2(x as f32 + 0.5, y as f32 + 0.5);
        let (start, end) = (cell(1, 18), cell(4, 18));
        let button = |pos, button, pressed| egui::Event::PointerButton { pos, pressed, button, modifiers: Default::default() };
        frame(&mut canvas, &mut doc.text, vec![egui::Event::PointerMoved(start), button(start, Primary, true)]);
        frame(&mut canvas, &mut doc.text, vec![egui::Event::PointerMoved(end)]);
        frame(&mut canvas, &mut doc.text, vec![button(end, Primary, false)]);
        assert!(doc.is_dirty());
        assert_eq!(&canvas.board.layers[0].cells[18 * width + 1..18 * width + 5], &[1, 1, 1, 1]);
        canvas.board.history(false, &mut doc.text);
        assert_eq!(doc.text, original, "one undo must restore the exact original bytes");
        canvas.board.history(true, &mut doc.text);

        canvas.select_layer(1);
        assert_eq!((canvas.palette, canvas.brush), (1, 4));
        canvas.brush = 0;
        canvas.select_layer(0);
        assert_eq!((canvas.palette, canvas.brush), (0, 0));
        canvas.select_layer(1);
        assert_eq!((canvas.palette, canvas.brush), (1, 0), "erasing a coin must not paint a second runner");
        let mut click = |canvas: &mut Canvas, pos, key| {
            frame(canvas, &mut doc.text, vec![egui::Event::PointerMoved(pos), button(pos, key, true)]);
            frame(canvas, &mut doc.text, vec![button(pos, key, false)]);
        };
        click(&mut canvas, cell(2, 15), Middle);
        assert_eq!((canvas.palette, canvas.brush), (1, 4));
        click(&mut canvas, cell(2, 15), Secondary);
        click(&mut canvas, cell(3, 15), Primary);
        click(&mut canvas, cell(6, 19), Middle);
        assert_eq!((canvas.palette, canvas.brush), (1, 5));
        click(&mut canvas, cell(3, 17), Primary);
        assert_eq!(&canvas.board.layers[1].cells[15 * width + 2..15 * width + 4], &[0, 4]);
        assert_eq!(canvas.board.layers[1].cells[17 * width + 3], 5);
        canvas.board.history(false, &mut doc.text);
        assert_eq!(canvas.board.layers[1].cells[17 * width + 3], 0);
        canvas.board.history(true, &mut doc.text);
        doc.save().unwrap();
        assert_eq!(Document::load(&path).unwrap().text, doc.text);
        let saved: serde_json::Value = serde_json::from_str(&doc.text).unwrap();
        let properties = saved["layers"][1]["properties"].as_array().unwrap();
        assert!(properties.iter().any(|p| p["name"] == "spark.markers" && p["value"].as_bool() == Some(true)));
        let mut world = World::new();
        engine::physics::install(&mut world);
        let mut game = ScriptGame::new(root.join("main.luau")).hot_reload(false);
        game.start(&mut world);
        assert!(game.error().is_none(), "{:?}", game.error());
        let pickups = |world: &World| world.scene.objects().filter(|(_, o)| o.name.starts_with("Coin ")).count();
        assert_eq!(pickups(&world), 4, "the new pickup must come from the painted cell");
        for _ in 0..60 {
            run_frame(&mut game, &mut world, 1.0 / 60.0);
        }
        assert!(game.error().is_none(), "{:?}", game.error());
        let (_, player) = world.scene.objects().find(|(_, o)| o.name == "Runner").unwrap();
        assert!((player.transform.position.x - 112.0).abs() < 0.01, "the runner must start in the new column");
        assert!((player.transform.position.y - 556.0).abs() < 2.0, "landed at {:?}", player.transform.position);
        assert_eq!(pickups(&world), 3, "the falling runner should collect only the new pickup");
        // A map edited by Tiled between Play and Save must not be overwritten.
        let drafts = crate::drafts::Drafts::at(Some(root.join("recovery")));
        let edited = doc.text.clone();
        doc.text.push('\n');
        doc.write_draft(&drafts, true).unwrap();
        std::fs::write(&path, &original).unwrap();
        assert!(doc.save().is_err() && doc.conflict);
        let mut recovered = Document::load(&path).unwrap();
        recovered.offer_draft(&drafts);
        recovered.restore_draft(&drafts);
        assert_eq!(recovered.text, format!("{edited}\n"));
        assert!(recovered.conflict && recovered.save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        drop(game);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn grouped_layers_keep_tiled_paths_and_inherited_state_through_edit_and_undo() {
        let original = r##"{"orientation":"orthogonal","width":2,"height":1,"tilewidth":1,"tileheight":1,
            "tilesets":[{"firstgid":1,"tilewidth":1,"tileheight":1,"columns":1,"tilecount":1,"image":"tiles.png"}],
            "layers":[{"type":"group","name":"Порт","tintcolor":"#80ffffff","layers":[
              {"type":"objectgroup","objects":[{"id":7,"x":1.00,"y":0}]},
              {"type":"group","name":"Замок","locked":true,"layers":[
                {"type":"tilelayer","name":"Вода","width":2,"height":1,"data":[0,1]}]},
              {"type":"group","name":"Скрыто","visible":false,"layers":[
                {"type":"tilelayer","name":"Вода","width":2,"height":1,"data":[1,1]}]},
              {"type":"group","name":"Игра","opacity":0.5,"properties":[{"name":"spark.markers","value":true}],"layers":[
                {"type":"tilelayer","name":"Вода","width":2,"height":1,"data":[2147483649,   0]}]}]}]}"##;
        let root = Path::new(".");
        let parse = |text: &str| Board::parse(text, Path::new("harbor.tmj"), root).unwrap();
        let mut board = parse(original);
        assert_eq!(board.layers.len(), 3);
        assert!(board.layers[0].locked && board.layers[1].hidden());
        assert!(!board.fill(0, (0, 0), 1) && !board.paint(1, (0, 0), (0, 0), 0));
        assert_eq!(board.layers[2].tint.a(), 64);
        assert!(board.layers[2].markers);
        assert_eq!(board.lookup(2, 1, 0).as_deref(), Some(r#"map:get(2, 1, "Порт/Игра/Вода")"#));
        assert!(board.paint(2, (1, 0), (1, 0), 1));
        let mut saved = String::new();
        board.write_text(&mut saved);
        assert_eq!(saved, original.replace("2147483649,   0", "2147483649,   1"));
        assert_eq!(parse(&saved).layers[2].cells, [2147483649, 1]);
        board.history(false, &mut saved);
        assert_eq!(saved, original);
        board.history(true, &mut saved);
        assert_eq!(parse(&saved).layers[2].cells, [2147483649, 1]);
    }

    #[test]
    fn replacing_an_atlas_keeps_hidden_layers_read_only_and_preserves_the_painted_board() {
        let root = std::env::temp_dir().join(format!(
            "spark-map-atlas-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let map = root.join("maps/board.tmj");
        let png = root.join("tiles.png");
        let changes = HashSet::from([png.clone()]);
        let original = r##"{"orientation":"orthogonal","width":1,"height":1,"tilewidth":1,"tileheight":1,
            "tilesets":[{"firstgid":1,"tilewidth":1,"tileheight":1,"columns":1,"tilecount":1,"image":"../tiles.png"}],
            "layers":[{"type":"tilelayer","width":1,"height":1,"visible":false,"data":[1]},
                      {"type":"tilelayer","width":1,"height":1,"opacity":0,"data":[1]},
                      {"type":"tilelayer","width":1,"height":1,"tintcolor":"#00ffffff","data":[1]},
                      {"type":"tilelayer","width":1,"height":1,"locked":true,"data":[1]},
                      {"type":"tilelayer","width":1,"height":1,"data":[0]}]}"##;
        image::RgbaImage::new(1, 1).save(&png).unwrap();
        let ctx = egui::Context::default();
        let mut editor = TileEditor::default();
        let initial = editor.request(original).decode(&map, &root);
        editor.accept(&ctx, initial);
        let canvas = editor.canvas.as_mut().unwrap();
        assert_eq!(canvas.layer, 4);
        for i in 0..4 {
            assert!(!canvas.board.paint(i, (0, 0), (0, 0), 0));
            assert!(!canvas.board.fill(i, (0, 0), 0));
        }
        assert!(canvas.board.paint(4, (0, 0), (0, 0), 1));
        let mut text = String::new();
        canvas.board.write_text(&mut text);
        let edited = text.clone();
        editor.files_changed(&HashSet::from([root.join("other.png")]));
        assert!(!editor.loading());
        editor.files_changed(&changes);
        let stale = editor.request(&text).decode(&map, &root);
        assert!(stale.as_ref().is_ok_and(|decoded| decoded.board.is_none()));
        // A second notification supersedes the first result, even if the image
        // is briefly invalid during replacement. Neither operation drops undo.
        std::fs::write(&png, b"partial image").unwrap();
        editor.files_changed(&changes);
        editor.accept(&ctx, stale);
        assert!(editor.loading());
        let failed = editor.request(&text).decode(&map, &root);
        editor.accept(&ctx, failed);
        assert!(editor.error.is_some() && editor.canvas.is_some());
        image::RgbaImage::new(2, 1).save(&png).unwrap();
        editor.files_changed(&changes);
        let replacement = editor.request(&text).decode(&map, &root);
        editor.accept(&ctx, replacement);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        assert!(editor.error.is_none());
        assert_eq!(editor.canvas.as_ref().unwrap().sheets[0].image.size(), [2, 1]);
        editor.history(false, &mut text);
        assert_eq!(text, original);
        editor.history(true, &mut text);
        assert_eq!(text, edited);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn shared_tileset_loads_relative_to_its_owner_and_preserves_gids_history_and_play() {
        let root = std::env::temp_dir().join(format!(
            "spark-shared-tileset-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let map = root.join("maps/shore.tmj");
        let set = root.join("sets/terrain.tsj");
        let png = root.join("art/sand.png");
        for path in [&map, &set, &png] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let original = r#"{"orientation":"orthogonal","width":2,"height":1,"tilewidth":8,"tileheight":8,
            "tilesets":[{"firstgid":7,"source":"../sets/terrain.tsj"},
                        {"firstgid":12,"tilewidth":8,"tileheight":8,"columns":1,"tilecount":1,"image":"island.png"}],
            "layers":[{"type":"tilelayer","width":2,"height":1,"data":[2147483655,   0]},
                      {"type":"tilelayer","name":"detail","width":2,"height":1,"data":[2147483660,7]}],"custom":1.00}"#;
        let descriptor = r#"{"tilewidth":8,"tileheight":8,"columns":2,"tilecount":2,"margin":1,"spacing":2,
            "image":"../art/sand.png","tiles":[{"id":1,"properties":[{"name":"solid","value":true}]}]}"#;
        std::fs::write(&map, original).unwrap();
        std::fs::write(&set, format!("\u{feff}{descriptor}")).unwrap();
        image::RgbaImage::new(20, 10).save(&png).unwrap();
        let island = map.with_file_name("island.png");
        image::RgbaImage::new(8, 8).save(&island).unwrap();
        let mut doc = Document::load(&map).unwrap();
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let mut editor = TileEditor::default();
        let initial = editor.request(&doc.text).decode(&map, &root).unwrap();
        assert_eq!(initial.sources, [png.clone(), island]);
        // A gap between firstgid ranges is legal. A cell cannot refer to a gap or to overlapping sets.
        let gap = original.replace("2147483660", "10");
        assert!(Board::parse(&gap, &map, &root).is_err());
        let overlap = original.replace(r#""firstgid":12"#, r#""firstgid":8"#).replace("2147483660", "2147483656");
        assert_eq!(Board::parse(&overlap, &map, &root).err().as_deref(), Some(t("tiles.overlap")));
        editor.accept(&ctx, Ok(initial));
        let canvas = editor.canvas.as_mut().unwrap();
        assert_eq!(canvas.brush, 7);
        let island_texture = canvas.sheets[1].image.id();
        let mut mesh = egui::Mesh::default();
        let cell = Rect::from_min_size(Pos2::ZERO, Vec2::splat(1.0));
        canvas.board.atlases.0[0].tile(&mut mesh, canvas.sheets[0].image.size_vec2(), cell, 8, Color32::WHITE);
        assert_eq!(mesh.vertices[0].uv, egui::pos2(11.0 / 20.0, 1.0 / 10.0));
        assert_eq!(mesh.vertices[2].uv, egui::pos2(19.0 / 20.0, 9.0 / 10.0));
        let dock = Rect::from_min_size(Pos2::ZERO, egui::vec2(260.0, 148.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            child.set_clip_rect(dock);
            canvas.inspector_ui(&mut child);
        });
        out.textures_delta.clear();
        for label in ["terrain.tsj", t("tiles.fill"), t("tiles.controls")] {
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text)
                if text.galley.text() == label && dock.contains_rect(text.visual_bounding_rect()))),
                "clipped: {label}"
            );
        }
        // Middle-click should select the second set and keep the horizontal flip. Painting
        // another layer must use the same raw GID and preserve the original spacing on undo.
        canvas.select_layer(1);
        let mut frame = |canvas: &mut Canvas, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(690.0, 340.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                canvas.ui(ui, &mut doc.text);
            });
            out.textures_delta.clear();
        };
        frame(canvas, vec![]);
        let pos = canvas.grid.min + canvas.grid.size() * egui::vec2(0.25, 0.5);
        let sample =
            |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Middle, modifiers: Default::default() };
        frame(canvas, vec![egui::Event::PointerMoved(pos), sample(true)]);
        frame(canvas, vec![sample(false)]);
        assert_eq!((canvas.palette, canvas.brush), (1, 2147483660));
        assert!(canvas.board.atlases.tile_hint(canvas.brush).ends_with("→ 6"));
        assert_eq!(canvas.board.lookup(1, 0, 0).as_deref(), Some(r#"map:get(1, 1, "detail")"#));
        assert_eq!(canvas.board.atlases.script_id(canvas.board.layers[1].cells[0]), 6);
        canvas.select_layer(0);
        assert_eq!((canvas.palette, canvas.brush), (1, 2147483660));
        assert!(canvas.board.paint(0, (1, 0), (1, 0), canvas.brush));
        canvas.board.write_text(&mut doc.text);
        assert_eq!(doc.text, original.replace("   0]", "   2147483660]"));
        canvas.board.history(false, &mut doc.text);
        assert_eq!(doc.text, original);
        assert!(canvas.board.paint(0, (1, 0), (1, 0), 8));
        editor.history(false, &mut doc.text);
        assert_eq!(doc.text, original);
        // Even a tile used only by redo must not become an invalid UV or GID.
        std::fs::write(&set, descriptor.replace("\"tilecount\":2", "\"tilecount\":1")).unwrap();
        let changed = HashSet::from([set.clone()]);
        editor.files_changed(&changed);
        let smaller = editor.request(&doc.text).decode(&map, &root);
        editor.accept(&ctx, smaller);
        assert_eq!(editor.error.as_deref(), Some(t("tiles.set_shrunk")));
        let snow = root.join("sets/snow.png");
        let moved = descriptor.replace("../art/sand.png", "snow.png");
        std::fs::write(&set, &moved).unwrap();
        image::RgbaImage::new(20, 10).save(&snow).unwrap();
        editor.files_changed(&changed);
        let replacement = editor.request(&doc.text).decode(&map, &root);
        editor.accept(&ctx, replacement);
        assert!(editor.error.is_none());
        assert_eq!(editor.canvas.as_ref().unwrap().sheets[1].image.id(), island_texture);
        editor.files_changed(&HashSet::from([png]));
        assert!(!editor.loading());
        let sand = editor.canvas.as_ref().unwrap().sheets[0].image.id();
        editor.files_changed(&HashSet::from([snow]));
        assert!(editor.loading());
        let refreshed = editor.request(&doc.text).decode(&map, &root);
        editor.accept(&ctx, refreshed);
        let sheets = &editor.canvas.as_ref().unwrap().sheets;
        assert_ne!(sheets[0].image.id(), sand);
        assert_eq!(sheets[1].image.id(), island_texture);
        editor.history(true, &mut doc.text);
        doc.save().unwrap();
        assert_eq!(std::fs::read_to_string(&map).unwrap(), original.replace("   0]", "   8]"));
        assert_eq!(std::fs::read_to_string(&set).unwrap(), moved);

        let entry = root.join("main.luau");
        std::fs::write(
            &entry,
            r#"function start()
            local map = Tilemap.load("maps/shore.tmj")
            assert(map:get(1,1) == 1 and map:get(2,1) == 2 and map:solid(2,1))
            assert(map:get(1,1,"detail") == 6 and map:get(2,1,"detail") == 1)
        end"#,
        )
        .unwrap();
        let mut game = ScriptGame::new(entry).hot_reload(false);
        game.start(&mut World::new());
        assert!(game.error().is_none(), "{:?}", game.error());
        drop(game);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn painting_preserves_flips_unknown_fields_and_other_layers() {
        let source = r#"{"orientation":"orthogonal","width":2,"height":1,"tilewidth":8,"tileheight":8,
            "tilesets":[{"firstgid":1,"tilewidth":8,"tileheight":8,"columns":12,"tilecount":12,"image":"tiles.png"}],
            "layers":[{"type":"tilelayer","width":2,"height":1,"data":[2147483650,   0]},
                      {"type":"tilelayer","width":2,"height":1,"data":[2,1]}],"custom":1.00}"#;
        let parse = |text: &str| Board::parse(text, Path::new("level.tmj"), Path::new("."));
        let mut board = parse(source).unwrap();
        board.paint(0, (1, 0), (1, 0), 12);
        board.finish();
        board.paint(1, (0, 0), (0, 0), 0);
        let mut text = String::new();
        board.write_text(&mut text);
        assert_eq!(text, source.replace("   0]", "   12]").replace("[2,1]", "[0,1]"));
        board.history(false, &mut text);
        assert_eq!(text, source.replace("   0]", "   12]"));
        assert!(board.fill(1, (0, 0), 1));
        assert!(board.fill(1, (1, 0), 12));
        assert_eq!(board.layers[1].cells, [12, 12]);
        board.history(false, &mut text);
        assert_eq!(board.layers[1].cells, [1, 1]);
        assert_eq!(board.layers[0].cells, [2147483650, 12]);
        let mut locked = parse(&source.replace(r#""data":[2,1]"#, r#""locked":true,"data":[2,1]"#)).unwrap();
        assert!(!locked.paint(1, (0, 0), (1, 0), 0));
        assert!(!locked.fill(1, (1, 0), 2));
        assert_eq!(locked.layers[1].cells, [2, 1]);
        assert!(parse(&source.replace("orthogonal", "isometric")).is_err());
    }
}
