//! Tiled object layers are authoring overlays, not tile IDs or automatic scene nodes.
//! Coordinates in the JSON are local pixels. Group offsets are applied only in the view.

use super::{Board, Change, Color32, GroupStyle, Pos2, Preserved, RawValue, Rect, Replacement, TileGrid, Vec2, at, egui, glam, t, theme};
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

    /// Its corners in pixels of the map. Tiled keeps the objects of an isometric map along the sides of its tiles.
    fn corners(&self, delta: [i32; 2], grid: &TileGrid) -> [Vec2; 4] {
        let (p, s) = (self.position(delta), self.size);
        [p, p + egui::vec2(s.x, 0.0), p + s, p + egui::vec2(0.0, s.y)].map(|p| at(grid.project(glam(p))))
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

    pub(super) fn extend(&self, mut bounds: Rect, grid: &TileGrid) -> Rect {
        for corner in self.items.iter().flat_map(|item| item.corners(item.delta, grid)) {
            bounds.extend_with((corner + self.style.offset).to_pos2());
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
pub(super) struct View<'a> {
    origin: Pos2,
    zoom: f32,
    grid: &'a TileGrid,
}

impl View<'_> {
    fn corners(self, item: &Object, delta: [i32; 2]) -> [Pos2; 4] {
        item.corners(delta, self.grid).map(|p| self.origin + p * self.zoom)
    }

    /// The box around an object.
    fn rect(self, item: &Object, delta: [i32; 2]) -> Rect {
        let corners = self.corners(item, delta);
        if item.size == Vec2::ZERO { Rect::from_center_size(corners[0], Vec2::splat(11.0)) } else { Rect::from_points(&corners) }
    }

    fn hit(self, item: &Object, p: Pos2) -> bool {
        if item.size == Vec2::ZERO {
            return self.rect(item, item.delta).expand(2.0).contains(p);
        }
        // In the axes of the map, where every rectangle is one.
        let local = at(self.grid.unproject(glam((p - self.origin) / self.zoom)));
        Rect::from_min_size(item.position(item.delta).to_pos2(), item.size).expand(2.0 / self.zoom).contains(local.to_pos2())
    }

    /// A drag on the screen as a move along the axes of the map.
    fn moved(self, d: Vec2) -> Vec2 {
        at(self.grid.unproject(glam(d / self.zoom)) - self.grid.unproject(engine::Vec2::ZERO)).round()
    }
}

impl Selection {
    pub(super) fn interact(&mut self, ui: &egui::Ui, response: &egui::Response, layer: &ObjectLayer, view: View<'_>) -> Option<Movement> {
        let pointer = response.interact_pointer_pos().or_else(|| response.hover_pos());
        let target = pointer.filter(|&p| ui.clip_rect().contains(p) && response.rect.contains(p)).and_then(|p| {
            let hit = |item: &Object| view.hit(item, p);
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
                let d = view.moved(p - drag.press);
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
    pub(super) fn view<'a>(&self, map_origin: Pos2, zoom: f32, grid: &'a TileGrid) -> View<'a> {
        View { origin: map_origin + self.style.offset * zoom, zoom, grid }
    }

    pub(super) fn draw(&self, ui: &egui::Ui, view: View<'_>, selection: Option<&Selection>) {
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
                let corners = view.corners(item, delta).to_vec();
                painter.rect_filled(Rect::from_center_size(corners[0], Vec2::splat(5.0)), 1.0, color);
                let line = (if selected { 2.0 } else { 1.0 }, color);
                painter.add(egui::Shape::convex_polygon(corners, color.gamma_multiply(0.16), line));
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
