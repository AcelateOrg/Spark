//! Tiled object layers are authoring overlays, not tile IDs or automatic scene nodes.
//! Coordinates in the JSON are local pixels. Group offsets are applied only in the view.

use super::{Board, Change, Color32, GroupStyle, Pos2, Preserved, RawValue, Rect, Replacement, Vec2, egui, t, theme};
use serde::Deserialize;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Tiles(usize),
    Objects(usize),
}

#[derive(Deserialize)]
struct SourceObject<'a> {
    #[serde(borrow)]
    x: &'a RawValue,
    #[serde(borrow)]
    y: &'a RawValue,
    #[serde(default)]
    name: String,
    id: Option<u32>,
    #[serde(default)]
    point: bool,
    #[serde(default)]
    width: f32,
    #[serde(default)]
    height: f32,
    #[serde(default)]
    rotation: f64,
    #[serde(default)]
    ellipse: bool,
    #[serde(default)]
    locked: bool,
    visible: Option<bool>,
    // A tile, text, template or path can also have positive width and height.
    // Don't infer a rectangle from those dimensions.
    #[serde(alias = "polyline")]
    polygon: Option<serde::de::IgnoredAny>,
    #[serde(alias = "gid", alias = "text", alias = "template", alias = "shape")]
    unsupported: Option<serde::de::IgnoredAny>,
}

/// Keep the immutable token and an integer translation. Adding f32 deltas to a
/// coordinate repeatedly would gradually corrupt subpixel placement. Fixed-point
/// addition preserves e.g. 2.50 → 3.50, even across a sign change or an exponent.
struct Coordinate {
    span: std::ops::Range<usize>,
    value: f32,
    units: i128,
    step: i128,
    precision: usize,
    suffix: usize,
}

impl Coordinate {
    fn parse(raw: &RawValue, text: &str) -> Option<Self> {
        let token = raw.get();
        let value: f32 = token.parse().ok()?;
        if value.abs() > MAX_PIXEL {
            return None;
        }
        let start = token.as_ptr() as usize - text.as_ptr() as usize;
        let suffix = token.find(['e', 'E']).unwrap_or(token.len());
        let mantissa = &token[..suffix];
        let exponent = if suffix == token.len() { 0 } else { token[suffix + 1..].parse::<i32>().ok()? };
        let fraction = mantissa.split_once('.').map_or(0, |(_, digits)| digits.len() as i32);
        // Bound both the i128 arithmetic and the number of printed digits.
        if !(-18..=18).contains(&exponent) || fraction > 18 {
            return None;
        }
        let scale = (fraction - exponent).max(0);
        if scale > 18 {
            return None;
        }
        let units = mantissa.replace('.', "").parse::<i128>().ok()?.checked_mul(10_i128.pow((exponent - fraction).max(0) as u32))?;
        let step = 10_i128.pow(scale as u32);
        Some(Self { span: start..start + token.len(), value, units, step, precision: (scale + exponent) as usize, suffix })
    }

    fn translated(&self, delta: i32, original: &str) -> Box<str> {
        let units = self.units + i128::from(delta) * self.step;
        let precision = self.precision;
        let divisor = 10_i128.pow(precision as u32);
        let mut token = if units < 0 { "-".to_owned() } else { String::new() };
        token.push_str(&(units.abs() / divisor).to_string());
        if precision > 0 {
            token.push_str(&format!(".{:0precision$}", units.abs() % divisor));
        }
        token.push_str(&original[self.span.clone()][self.suffix..]);
        token.into()
    }
}

// Past this limit, f32 no longer distinguishes neighbouring pixels.
pub(super) const MAX_PIXEL: f32 = 16_777_216.0;

struct Object {
    title: String,
    axes: [Coordinate; 2],
    delta: [i32; 2],
    size: Vec2,
    locked: bool,
}

impl Object {
    fn parse(src: SourceObject<'_>, text: &str, index: usize) -> Option<Self> {
        let size = egui::vec2(src.width, src.height);
        if src.unsupported.is_some()
            || src.visible == Some(false)
            || src.ellipse
            || (src.point && size != Vec2::ZERO)
            || (!src.point && size.min_elem() <= 0.0)
            || size.max_elem() > MAX_PIXEL
        {
            return None;
        }
        let axes = [Coordinate::parse(src.x, text)?, Coordinate::parse(src.y, text)?];
        let id = src.id.map_or(index + 1, |id| id as usize);
        let title = if src.name.is_empty() { format!("#{id}") } else { format!("{} · #{id}", src.name) };
        Some(Self { title, axes, delta: [0; 2], size, locked: src.locked })
    }

    fn position(&self, delta: [i32; 2]) -> Vec2 {
        egui::vec2(self.axes[0].value + delta[0] as f32, self.axes[1].value + delta[1] as f32)
    }

    fn shape(&self) -> &'static str {
        if self.size == Vec2::ZERO { t("tile_objects.point") } else { t("tile_objects.rect") }
    }
}

pub(super) struct ObjectLayer {
    name: String,
    style: GroupStyle,
    items: Vec<Object>,
    skipped: usize,
}

impl ObjectLayer {
    pub(super) fn parse(name: String, style: GroupStyle, source: &[&RawValue], text: &str, preserved: &mut Preserved) -> Self {
        let mut items = Vec::new();
        for (i, raw) in source.iter().enumerate() {
            let Ok(src) = serde_json::from_str::<SourceObject<'_>>(raw.get()) else {
                preserved.other += 1;
                continue;
            };
            // A rotated polygon is still one object, never a rectangle and
            // never two warnings. Preserve its unparsed coordinates verbatim.
            if src.polygon.is_some() {
                preserved.paths += 1;
            } else if src.rotation != 0.0 {
                preserved.rotated += 1;
            } else if let Some(item) = Object::parse(src, text, i) {
                items.push(item);
            } else {
                preserved.other += 1;
            }
        }
        Self { name, style, skipped: source.len() - items.len(), items }
    }

    pub(super) fn offset(&self) -> Vec2 {
        self.style.offset
    }

    pub(super) fn hidden(&self) -> bool {
        self.style.tint.a() == 0
    }

    pub(super) fn read_only(&self) -> Option<&'static str> {
        if self.hidden() {
            Some(t("tiles.hidden"))
        } else if self.style.locked {
            Some(t("tiles.locked"))
        } else if self.items.is_empty() {
            Some(t("tile_objects.empty"))
        } else if self.items.iter().all(|o| o.locked) {
            Some(t("tile_objects.locked"))
        } else {
            None
        }
    }

    pub(super) fn title(&self, index: usize) -> String {
        let glyph = if self.hidden() {
            theme::icon::EYE_SLASH
        } else if self.style.locked {
            theme::icon::LOCK
        } else {
            theme::icon::SQUARES
        };
        let name = if self.name.is_empty() { format!("#{}", index + 1) } else { self.name.clone() };
        format!("{glyph}  {name}  ·  {}", self.items.len())
    }

    pub(super) fn extend(&self, mut bounds: Rect) -> Rect {
        for item in &self.items {
            let at = (item.position(item.delta) + self.style.offset).to_pos2();
            bounds = bounds.union(Rect::from_min_size(at, item.size));
        }
        bounds
    }
}

#[derive(Clone, Copy)]
pub(super) struct Movement {
    layer: usize,
    item: usize,
    before: [i32; 2],
    after: [i32; 2],
}

impl Board {
    pub(super) fn move_object(&mut self, movement: Movement) -> bool {
        let layer = &self.object_layers[movement.layer];
        let object = &layer.items[movement.item];
        if layer.read_only().is_some()
            || object.locked
            || object.delta != movement.before
            || movement.before == movement.after
            || object.position(movement.after).abs().max_elem() > MAX_PIXEL
        {
            return false;
        }
        self.finish();
        self.set_position(movement, true);
        self.record(Change::Move(movement));
        true
    }

    pub(super) fn set_position(&mut self, movement: Movement, forward: bool) {
        let item = &mut self.object_layers[movement.layer].items[movement.item];
        item.delta = if forward { movement.after } else { movement.before };
        for (axis, delta) in item.axes.iter().zip(item.delta) {
            if delta == 0 {
                self.changed.remove(&axis.span.start);
            } else {
                let value = Replacement::Coordinate(axis.translated(delta, &self.original));
                self.changed.insert(axis.span.start, (axis.span.end, value));
            }
        }
        self.update_bounds();
    }
}

struct Drag {
    press: Pos2,
    movement: Movement,
}

pub(super) struct Selection {
    pub(super) layer: usize,
    selected: Option<usize>,
    drag: Option<Drag>,
}

impl Selection {
    pub(super) fn new(layer: usize) -> Self {
        Self { layer, selected: None, drag: None }
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    fn delta(&self, index: usize, item: &Object) -> [i32; 2] {
        self.drag.as_ref().filter(|d| d.movement.item == index).map_or(item.delta, |d| d.movement.after)
    }

    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, layer: &ObjectLayer) {
        ui.horizontal(|ui| {
            if layer.items.is_empty() {
                ui.add(egui::Label::new(t("tile_objects.empty")).truncate());
                return;
            }
            let width = (ui.available_width() * 0.5).clamp(72.0, 245.0);
            let name = self.selected.map_or(t("tile_objects.pick"), |index| layer.items[index].title.as_str());
            ui.scope(|ui| {
                ui.set_max_width(width);
                egui::ComboBox::from_id_salt(("tile-objects", self.layer))
                    .width(width)
                    .selected_text(name)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, item) in layer.items.iter().enumerate() {
                            if ui.selectable_value(&mut self.selected, Some(index), &item.title).changed() {
                                self.cancel();
                            }
                        }
                    })
                    .response
                    .on_hover_text(name);
            });
            let status = if let Some(reason) = layer.read_only() {
                reason.to_owned()
            } else if let Some(index) = self.selected {
                let item = &layer.items[index];
                let pos = item.position(self.delta(index, item));
                if item.locked { t("tile_objects.locked").to_owned() } else { format!("X {}   Y {} px", pos.x, pos.y) }
            } else {
                t("tile_objects.hint").to_owned()
            };
            ui.add(egui::Label::new(&status).truncate()).on_hover_text(status);
        });
    }

    pub(super) fn inspector(&self, ui: &mut egui::Ui, layer: &ObjectLayer) {
        ui.strong(format!("{} · {}", t("tile_objects.title"), layer.items.len()));
        let mut reason = layer.read_only();
        if let Some(index) = self.selected {
            let item = &layer.items[index];
            let local = item.position(self.delta(index, item));
            ui.add(egui::Label::new(&item.title).truncate()).on_hover_text(&item.title);
            if item.size == Vec2::ZERO {
                ui.label(item.shape());
            } else {
                ui.label(format!("{}  ·  {} × {} px", item.shape(), item.size.x, item.size.y));
            }
            ui.monospace(format!("X {}   Y {} px", local.x, local.y));
            if layer.style.offset != Vec2::ZERO {
                let world = local + layer.style.offset;
                ui.label(format!("{}: {}, {} px", t("tile_objects.map"), world.x, world.y));
            }
            if item.locked {
                reason = reason.or(Some(t("tile_objects.locked")));
            }
        }
        ui.separator();
        ui.label(reason.unwrap_or(t("tile_objects.hint")));
        if layer.skipped > 0 {
            ui.weak(format!("{}: {}", t("tile_objects.skipped"), layer.skipped));
        }
        ui.weak(t("tile_objects.note"));
    }
}

/// A single projection for the overlay, hit testing and drag deltas. Only this
/// layer's own offsets enter the projection, never the active paint layer's.
#[derive(Clone, Copy)]
pub(super) struct View {
    origin: Pos2,
    zoom: f32,
}

impl View {
    fn rect(self, item: &Object, delta: [i32; 2]) -> Rect {
        let start = self.origin + item.position(delta) * self.zoom;
        if item.size == Vec2::ZERO {
            Rect::from_center_size(start, Vec2::splat(11.0))
        } else {
            Rect::from_min_size(start, item.size * self.zoom)
        }
    }
}

impl Selection {
    pub(super) fn interact(&mut self, ui: &egui::Ui, response: &egui::Response, layer: &ObjectLayer, view: View) -> Option<Movement> {
        let pointer = response.interact_pointer_pos().or_else(|| response.hover_pos());
        let target = pointer.filter(|&p| ui.clip_rect().contains(p) && response.rect.contains(p)).and_then(|p| {
            let hit = |item: &Object| view.rect(item, item.delta).expand(2.0).contains(p);
            // The picker can deliberately select an object behind another one.
            self.selected.filter(|&index| hit(&layer.items[index])).or_else(|| layer.items.iter().rposition(hit))
        });
        if let Some(index) = target
            && self.drag.is_none()
        {
            let item = &layer.items[index];
            let hint = response.clone().on_hover_text(format!("{} · {}", item.title, item.shape()));
            if layer.read_only().is_none() && !item.locked {
                hint.on_hover_cursor(egui::CursorIcon::Grab);
            }
        }
        let (pressed, down, cancel) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.key_pressed(egui::Key::Escape) || !i.focused));
        if cancel {
            self.cancel();
            return None;
        }
        if (pressed && response.is_pointer_button_down_on() || response.clicked_by(egui::PointerButton::Primary))
            && let Some(press) = pointer
        {
            self.selected = target;
            self.drag = None;
            if let Some(item) = target
                && down
                && layer.read_only().is_none()
                && !layer.items[item].locked
            {
                let before = layer.items[item].delta;
                self.drag = Some(Drag { press, movement: Movement { layer: self.layer, item, before, after: before } });
            }
            ui.ctx().request_repaint();
        }
        // Preview the drag, committing just once on a valid release. No half
        // move can leak into Ctrl+S, recovery drafts, refresh or Escape.
        let drag = self.drag.as_mut()?;
        let dropped = response.drag_stopped_by(egui::PointerButton::Primary);
        if response.dragged_by(egui::PointerButton::Primary) || dropped {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(p) = pointer.filter(|&p| response.rect.contains(p) && ui.clip_rect().contains(p)) {
                let d = ((p - drag.press) / view.zoom).round();
                let [x, y] = drag.movement.before;
                drag.movement.after = [x.saturating_add(d.x as i32), y.saturating_add(d.y as i32)];
                if dropped {
                    // Keep the preview for this final paint pass. The board
                    // receives the change immediately after the canvas draws.
                    return Some(drag.movement);
                }
            }
        }
        if !down {
            self.cancel();
            ui.ctx().request_repaint();
        }
        None
    }
}

impl ObjectLayer {
    pub(super) fn view(&self, map_origin: Pos2, zoom: f32) -> View {
        View { origin: map_origin + self.style.offset * zoom, zoom }
    }

    pub(super) fn draw(&self, ui: &egui::Ui, view: View, selection: Option<&Selection>) {
        let alpha = if self.hidden() { 1.0 } else { f32::from(self.style.tint.a()) / 255.0 };
        let draw = |index: usize, item: &Object, selected: bool| {
            let delta = selection.map_or(item.delta, |s| s.delta(index, item));
            let bounds = view.rect(item, delta);
            if !ui.is_rect_visible(bounds.expand(3.0)) {
                return;
            }
            let color = if selected {
                theme::ACCENT
            } else if item.locked || self.style.locked {
                theme::TEXT_DIM
            } else {
                theme::INFO
            };
            let color = color.gamma_multiply(if selection.is_some() { alpha } else { alpha * 0.55 });
            let painter = ui.painter();
            if item.size == Vec2::ZERO {
                painter.circle_filled(bounds.center(), 5.5, theme::BG.gamma_multiply(alpha));
                painter.circle_stroke(bounds.center(), 5.0, (2.0, color));
                painter.circle_filled(bounds.center(), 1.5, color);
            } else {
                painter.rect_filled(bounds, 0.0, color.gamma_multiply(0.16));
                painter.rect_stroke(bounds, 0.0, (if selected { 2.0 } else { 1.0 }, color), egui::StrokeKind::Middle);
                painter.rect_filled(Rect::from_center_size(bounds.min, Vec2::splat(5.0)), 1.0, color);
            }
            if selected {
                painter.rect_stroke(bounds.expand(3.0), 2.0, (1.0, Color32::WHITE), egui::StrokeKind::Outside);
            }
        };
        let selected = selection.and_then(|s| s.selected);
        for (index, item) in self.items.iter().enumerate() {
            if Some(index) != selected {
                draw(index, item, false);
            }
        }
        if let Some(index) = selected {
            draw(index, &self.items[index], true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::TileEditor;
    use super::*;
    use crate::workspace::documents::Document;
    use std::path::Path;

    // Root group (10, 3) px; the object layer adds (2, 11) px. The UI must
    // transform input once and write the local position, not the world position.
    const SET: &str = r#"{"columns":1,"tilecount":1,"tilewidth":16,"tileheight":16,"image":"tiles.png","custom":7.000}"#;
    const PORT: &str = r#"{"orientation":"orthogonal","width":8,"height":4,"tilewidth":16,"tileheight":16,
 "tilesets":[{"firstgid":1,"source":"dock.tsj"}],
 "layers":[{"type":"imagelayer","image":"background.png"},{"type":"group","name":"Port","x":1,"offsetx":-6,"offsety":3,"layers":[
  {"type":"tilelayer","name":"Ground","width":8,"height":4,"data":[0,   0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]},
  {"type":"objectgroup","name":"Spawns","offsetx":2,"y":1,"offsety":-5,"objects":[
   {"id":7,"name":"Старт","point":true, "x" : 4.50, "y":2.00e+1,
    "properties":[{"name":"dock","type":"object","value":8},{"name":"x","value":4.50}]},
   {"id":8,"name":"Dock","class":"Goal","x":46,"y":14,"width":16,"height":12,"rotation":0},
   {"id":9,"name":"Ring","ellipse":true,"x":90,"y":15,"width":12,"height":12},
   {"id":10,"x":31.50,"y":41,"rotation":10,"width":9,"height":8,"polygon":[{"x":0,"y":0},{"x":9,"y":0},{"x":6,"y":8}]},
   {"id":11,"x":76,"y":40,"width":9,"height":11,"rotation":27.0}
  ]}]}],"custom":1.00}"#;

    #[test]
    fn drag_spawn_and_goal_then_undo_save_and_reopen() {
        let root = std::env::temp_dir().join(format!(
            "spark-map-objects-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("port.tmj");
        let set = root.join("dock.tsj");
        std::fs::write(&set, SET).unwrap();
        std::fs::write(&path, PORT.replace('\n', "\r\n")).unwrap();
        image::RgbaImage::new(16, 16).save(root.join("tiles.png")).unwrap();
        let mut doc = Document::load(&path).unwrap();
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let mut editor = TileEditor::default();
        let initial = editor.request(&doc.text).decode(&path, &root);
        editor.accept(&ctx, initial);
        let seen_before_edit = std::cell::Cell::new(false);
        let frame = |editor: &mut TileEditor, text: &mut String, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(870.0, 360.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let left = Rect::from_min_size(Pos2::ZERO, egui::vec2(215.0, 340.0));
                let mut hierarchy = ui.new_child(egui::UiBuilder::new().max_rect(left));
                hierarchy.set_clip_rect(left);
                editor.panel(&mut hierarchy, false);
                let center = Rect::from_min_size(egui::pos2(225.0, 0.0), egui::vec2(620.0, 340.0));
                let mut map = ui.new_child(egui::UiBuilder::new().max_rect(center));
                map.set_clip_rect(center);
                assert!(editor.ui(&mut map, &root, &path, text));
            });
            out.textures_delta.clear();
            // The map opens on its tile layer. Limitations must be visible
            // there already, not just after selecting a particular object.
            if !seen_before_edit.get() {
                seen_before_edit.set(out.shapes.iter().any(|s| {
                    let egui::Shape::Text(label) = &s.shape else { return false };
                    let title = label.galley.text();
                    title.contains(t("tiles.preserved"))
                        && title.contains(t("tiles.paths"))
                        && title.contains(t("tiles.rotated"))
                        && s.clip_rect.contains(label.visual_bounding_rect().center())
                        && label.visual_bounding_rect().center().x > 225.0
                }));
            }
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(label)
                    if label.galley.text().contains("Port/Spawns") && label.visual_bounding_rect().center().x < 215.0 =>
                {
                    Some(label.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
        frame(&mut editor, &mut doc.text, vec![]);
        frame(&mut editor, &mut doc.text, vec![]);
        assert!(seen_before_edit.get(), "the initial tile canvas must identify skipped shapes");
        let board = &editor.canvas.as_ref().unwrap().board;
        let omitted = &board.preserved;
        assert_eq!((omitted.paths, omitted.rotated, omitted.other, omitted.layers), (1, 1, 1, 1));
        assert_eq!(board.atlases.0[0].external.as_deref(), Some(set.as_path()));
        let grid = editor.canvas.as_ref().unwrap().grid;
        let mut click = |x: usize, key, fill: bool| {
            let pos = grid.min + grid.size() * egui::vec2((x as f32 + 0.5) / 8.0, 0.5 / 4.0);
            let modifiers = if fill { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
            let event = |pressed| egui::Event::PointerButton { pos, pressed, button: key, modifiers };
            frame(&mut editor, &mut doc.text, vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(pos), event(true)]);
            frame(&mut editor, &mut doc.text, vec![event(false)]);
            editor.canvas.as_ref().unwrap().brush
        };
        click(0, egui::PointerButton::Primary, false);
        assert_eq!(click(1, egui::PointerButton::Middle, false), 0);
        assert_eq!(click(0, egui::PointerButton::Middle, false), 1);
        click(1, egui::PointerButton::Primary, true);
        frame(&mut editor, &mut doc.text, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert!(editor.canvas.as_ref().unwrap().board.layers[0].cells.iter().all(|gid| *gid == 1));
        editor.history(false, &mut doc.text);
        assert_eq!(doc.text, PORT.replace("[0,   0", "[1,   0"));
        editor.history(false, &mut doc.text);
        assert_eq!(doc.text, PORT);
        let row = frame(&mut editor, &mut doc.text, vec![]).expect("object layer in the hierarchy");
        frame(&mut editor, &mut doc.text, vec![egui::Event::PointerMoved(row), button(row, true)]);
        frame(&mut editor, &mut doc.text, vec![button(row, false)]);
        frame(&mut editor, &mut doc.text, vec![]);
        let canvas = editor.canvas.as_ref().unwrap();
        assert_eq!(canvas.objects.as_ref().unwrap().layer, 0);
        assert_eq!(canvas.board.layers[0].offset, egui::vec2(10.0, 3.0));
        assert_eq!(canvas.board.object_layers[0].skipped, 3);
        assert_eq!(canvas.board.object_layers[0].offset(), egui::vec2(12., 14.));
        let grid = canvas.grid;
        let zoom = grid.width() / 128.0;
        let drag = |editor: &mut TileEditor, text: &mut String, start: Vec2, by: Vec2, cancel: bool| {
            let a = grid.min + start * zoom;
            let b = a + by * zoom;
            let before = text.clone();
            frame(editor, text, vec![egui::Event::PointerMoved(a), button(a, true)]);
            frame(editor, text, vec![egui::Event::PointerMoved(a.lerp(b, 0.5))]);
            frame(editor, text, vec![egui::Event::PointerMoved(b)]);
            assert_eq!(text, &before, "drag previews do not write to the document");
            if cancel {
                frame(
                    editor,
                    text,
                    vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    }],
                );
            }
            frame(editor, text, vec![button(b, false)]);
        };
        let spawn = egui::vec2(16.5, 34.0);
        drag(&mut editor, &mut doc.text, spawn, egui::vec2(10.0, -3.0), true);
        assert!(!doc.is_dirty());
        drag(&mut editor, &mut doc.text, spawn, egui::vec2(10.0, -3.0), false);
        let first = PORT.replace(r#""x" : 4.50, "y":2.00e+1"#, r#""x" : 14.50, "y":1.70e+1"#);
        assert_eq!(doc.text, first);
        assert!(doc.is_dirty());
        // Grab the rectangle off-centre; its top-left must move by the delta only.
        drag(&mut editor, &mut doc.text, egui::vec2(61.0, 33.0), egui::vec2(8.0, 7.0), false);
        let both = first.replace(r#""x":46,"y":14"#, r#""x":54,"y":21"#);
        assert_eq!(doc.text, both);
        drag(&mut editor, &mut doc.text, egui::vec2(108.0, 35.0), egui::vec2(5.0, 0.0), false);
        assert_eq!(doc.text, both, "an ellipse is not a rectangle or a paint target");
        for at in [egui::vec2(47.0, 58.0), egui::vec2(91.0, 58.0)] {
            drag(&mut editor, &mut doc.text, at, egui::vec2(-7.0, 0.0), false);
            assert_eq!(doc.text, both, "a polygon or rotated object must remain untouched");
        }
        editor.history(false, &mut doc.text);
        assert_eq!(doc.text, first);
        editor.history(false, &mut doc.text);
        assert_eq!(doc.text, PORT);
        editor.history(true, &mut doc.text);
        editor.history(true, &mut doc.text);
        assert_eq!(doc.text, both);
        doc.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), both.replace('\n', "\r\n"));
        let reopened = Document::load(&path).unwrap();
        let mut board = Board::parse(&reopened.text, &path, &root).unwrap();
        let layer = &board.object_layers[0];
        assert_eq!(layer.items[0].position([0; 2]) + layer.style.offset, egui::vec2(26.5, 31.0));
        assert_eq!(layer.items[1].position([0; 2]), egui::vec2(54.0, 21.0));
        // A tile stroke and a second move share one chronological undo/redo stack.
        assert!(board.paint(0, (0, 0), (0, 0), 1));
        assert!(board.move_object(Movement { layer: 0, item: 0, before: [0; 2], after: [-4, 0] }));
        let mut text = String::new();
        board.history(false, &mut text);
        assert_eq!(text, both.replace("[0,   0", "[1,   0"));
        board.history(false, &mut text);
        assert_eq!(text, both);
        board.history(true, &mut text);
        board.history(true, &mut text);
        assert_eq!(text, both.replace("[0,   0", "[1,   0").replace("14.50", "10.50"));
        assert_eq!(std::fs::read_to_string(&set).unwrap(), SET);
        // Tileset offsets differ from supported per-layer offsets. Explain
        // the text-only fallback before offering an inaccurate paint target.
        let shifted = SET.replacen('{', r#"{"tileoffset":{"x":2,"y":-3},"#, 1);
        std::fs::write(&set, &shifted).unwrap();
        let mut fallback = TileEditor::default();
        let result = fallback.request(&doc.text).decode(&path, &root);
        fallback.accept(&ctx, result);
        let detail = crate::i18n::tf("tiles.set_offset", &[("x", &2), ("y", &-3)]);
        assert!(fallback.error.as_deref().is_some_and(|message| message.contains(&detail)));
        assert!(fallback.canvas.is_none());
        assert_eq!(std::fs::read_to_string(&set).unwrap(), shifted);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), both.replace('\n', "\r\n"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn blank_starter_grid_and_hidden_off_map_objects_do_not_block_fit_or_editing() {
        let original = r#"{"orientation":"orthogonal","width":2,"height":1,"tilewidth":16,"tileheight":16,
            "layers":[{"type":"tilelayer","width":2,"height":1,"data":[0,   0]},
                {"type":"group","visible":false,"offsetx":-8192,"layers":[
                    {"type":"objectgroup","name":"Archive","objects":[{"point":true,"x":1,"y":1}]}]},
                {"type":"objectgroup","name":"Start","objects":[{"point":true,"x":16,"y":8}]}]}"#;
        let parse = |text: &str| Board::parse(text, Path::new("blank.tmj"), Path::new("."));
        let mut board = parse(original).unwrap();
        assert!(board.layers.is_empty());
        assert_eq!(board.view_bounds(None).size(), egui::vec2(32.0, 16.0));
        assert_eq!(board.view_bounds(Some(Target::Objects(0))).left(), -8191.0);
        assert!(board.move_object(Movement { layer: 1, item: 0, before: [0; 2], after: [2, 0] }));
        let mut text = String::new();
        board.write_text(&mut text);
        assert_eq!(text, original.replace(r#""x":16"#, r#""x":18"#));
        assert!(parse(&original.replace("[0,   0]", "[0,   1]")).is_err());
    }

    #[test]
    fn object_only_layers_enforce_locks_visibility_and_supported_shapes() {
        let original = r#"{"orientation":"orthogonal","width":10,"height":5,"tilewidth":16,"tileheight":16,"tilesets":[],
            "layers":[{"name":"outer","type":"group","locked":true,"layers":[
                {"type":"objectgroup","objects":[{"point":true,"x":1,"y":2}]}]},
                {"type":"group","opacity":0,"layers":[{"type":"objectgroup","objects":[{"x":3,"y":7,"width":3,"height":2}]}]},
                {"type":"objectgroup","objects":[
                    {"point":true,"locked":true,"x":1,"y":2},
                    {"point":true,"visible":false,"x":1,"y":2},
                    {"point":true,"x":1,"x":9,"y":2},
                    {"point":true,"x":1,"y":2,"template":"tree.tx"},
                    {"x":1,"y":2,"width":2,"height":2,"text":{"text":"Hello"}},
                    {"x":1,"y":2,"width":2,"height":2,"gid":7},
                    {"x":1,"y":2,"width":2,"height":2,"polygon":[]},
                    {"x":1,"y":2,"width":2,"height":2,"polyline":[]},
                    {"x":1,"y":2,"width":2,"height":2,"rotation":30},
                    {"x":1,"y":2,"width":0,"height":0},
                    {"point":true,"x":0.100,"y":-0.00}
                ]}]}"#;
        let mut board = Board::parse(original, Path::new("points.tmj"), Path::new(".")).unwrap();
        assert_eq!(board.object_layers[2].items.len(), 2);
        assert_eq!(board.object_layers[2].skipped, 9);
        let movement = |layer, item| Movement { layer, item, before: [0; 2], after: [-1, 0] };
        for layer in 0..3 {
            assert!(!board.move_object(movement(layer, 0)));
        }
        assert!(board.undo.is_empty());
        assert!(board.move_object(movement(2, 1)));
        let mut text = String::new();
        board.write_text(&mut text);
        assert_eq!(text, original.replace("0.100", "-0.900"));
        board.history(false, &mut text);
        assert_eq!(text, original);
        let mut canvas = super::super::Canvas::new(board, vec![]);
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            canvas.inspector_ui(ui);
            canvas.ui(ui, &mut text);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == t("tile_objects.hint"))));
        assert!(!out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == t("tiles.brush"))));
    }
}
