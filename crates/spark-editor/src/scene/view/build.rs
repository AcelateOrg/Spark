//! Building a level of pieces in the scene view: paint, erase, fill boxes and pick on a floor or on the pieces themselves.
//!
//! A stroke changes the live component; when the button goes up it becomes one undoable edit.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};
use engine::blocks::{Block, BlockGrid, Blocks, Cell, Palette, PieceShape, build, turns};
use engine::command::{Command, ComponentState};
use engine::{Camera, Color, Mat4, MeshId, NodeId, Object, ObjectId, Vec2, Vec3};

use spark_reflect::ReflectEnum;

use super::{SceneView, clip_segment};
use crate::i18n::{t, tf};
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

/// Side of a picture in the palette.
const PREVIEW: f32 = 64.0;
/// Triangles a picture shows at most.
const PREVIEW_TRIANGLES: usize = 4000;
/// Cells one box may cover.
const BOX_LIMIT: i64 = 1_000_000;
/// Lines of the grid around the pointer.
const GRID_LINES: i32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Paint,
    Erase,
    Box,
    Pick,
}

/// The layer of cells a stroke stays in, so that it does not climb over what it has just built.
#[derive(Clone, Copy)]
struct Layer {
    axis: usize,
    /// The number of the layer, and the side of it the pointer slides on in cells.
    index: i32,
    side: f32,
}

struct Stroke3 {
    layer: Layer,
    from: Cell,
    last: Cell,
    erase: bool,
    boxed: bool,
    /// Shown for a picture: it waits for no button.
    pinned: bool,
    before: BlockGrid,
}

/// A piece as a flat picture.
struct Preview {
    triangles: Vec<([Vec2; 3], Color32)>,
}

struct Session {
    scene: PathBuf,
    node: NodeId,
    path: String,
    palette: Arc<Palette>,
    previews: Vec<Option<Preview>>,
    stroke: Option<Stroke3>,
    ghost: Option<Ghost>,
}

struct Ghost {
    piece: String,
    objects: Vec<ObjectId>,
    meshes: Vec<MeshId>,
}

/// Settings of the tool; they outlive a session.
pub(super) struct Builder {
    tool: Tool,
    piece: String,
    turn: u8,
    floor: i32,
    /// New pieces go next to the ones under the pointer; otherwise always on the floor.
    stick: bool,
    filter: String,
    session: Option<Session>,
}

impl Default for Builder {
    fn default() -> Self {
        Self { tool: Tool::Paint, piece: String::new(), turn: 0, floor: 0, stick: true, filter: String::new(), session: None }
    }
}

fn blocks_of(doc: &SceneDocument, oid: ObjectId) -> Option<&Blocks> {
    doc.world.scene.get(oid)?.blocks.as_ref()
}

/// The ray under the pointer.
fn ray(cam: &Camera, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
    cam.screen_to_ray(Vec2::new(p.x - rect.min.x, p.y - rect.min.y), Vec2::new(rect.width(), rect.height()))
}

/// Where a ray crosses the side of a layer: the cell there.
fn on_layer(blocks: &Blocks, place: &Mat4, layer: Layer, origin: Vec3, dir: Vec3) -> Option<Cell> {
    let inverse = place.inverse();
    let (o, d) = (inverse.transform_point3(origin) / blocks.size(), inverse.transform_vector3(dir) / blocks.size());
    let t = (layer.side - o[layer.axis]) / d[layer.axis];
    if !t.is_finite() || t < 0.0 || t > 1e5 {
        return None;
    }
    let mut cell = (o + d * t).floor().as_ivec3();
    cell[layer.axis] = layer.index;
    Some(cell)
}

fn preview(world: &mut engine::World, piece: &engine::blocks::Piece, cell: Vec3) -> Result<Preview, String> {
    let parts = build::piece_parts(world, piece, cell)?;
    let tilt = Mat4::from_rotation_x(0.5) * Mat4::from_rotation_y(-0.65);
    let mut faces: Vec<([Vec3; 3], Color32)> = Vec::new();
    let count: usize = parts.iter().map(|p| p.mesh.indices.len() / 3).sum();
    let skip = count.div_ceil(PREVIEW_TRIANGLES).max(1);
    for part in &parts {
        // The average of a texture says enough at this size.
        let mut color = part.material.color;
        if let Some(image) = part.material.texture.and_then(|t| world.assets.texture(t)) {
            let texels = image.pixels.as_chunks::<4>().0;
            let step = (texels.len() / 256).max(1);
            let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
            for p in texels.iter().step_by(step) {
                for i in 0..3 {
                    sum[i] += f32::from(p[i]) / 255.0;
                }
                n += 1.0;
            }
            let n = n.max(1.0);
            color = Color::rgb(color.r * sum[0] / n, color.g * sum[1] / n, color.b * sum[2] / n);
        }
        for face in part.mesh.indices.as_chunks::<3>().0.iter().step_by(skip) {
            let at =
                |i: u32| part.mesh.vertices.get(i as usize).map_or(Vec3::ZERO, |v| tilt.transform_point3(Vec3::from_array(v.position)));
            let points = face.map(at);
            let n = (points[1] - points[0]).cross(points[2] - points[0]).normalize_or_zero();
            if n.z <= 0.0 && !part.material.double_sided {
                continue;
            }
            let light = 0.6 + 0.4 * n.dot(Vec3::new(-0.46, 0.78, 0.42)).abs();
            let [r, g, b, _] = Color::rgb(color.r * light, color.g * light, color.b * light).to_rgba8();
            faces.push((points, Color32::from_rgb(r, g, b)));
        }
    }
    faces.sort_by(|a, b| a.0.iter().map(|p| p.z).sum::<f32>().total_cmp(&b.0.iter().map(|p| p.z).sum::<f32>()));
    let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
    for p in faces.iter().flat_map(|f| f.0) {
        (lo, hi) = (lo.min(p.truncate()), hi.max(p.truncate()));
    }
    let scale = 1.0 / (hi - lo).max_element().max(1e-4);
    let middle = (lo + hi) * 0.5;
    let flat = |p: Vec3| Vec2::new((p.x - middle.x) * scale, -(p.y - middle.y) * scale);
    Ok(Preview { triangles: faces.into_iter().map(|(f, c)| (f.map(flat), c)).collect() })
}

impl SceneView {
    pub(super) fn building(&self) -> bool {
        self.builder.session.is_some()
    }

    fn begin_build(&mut self, doc: &mut SceneDocument) -> Result<(), String> {
        self.finish_paint(doc)?;
        self.finish_shape();
        self.leave_shaping(doc);
        let node = doc.primary().cloned().ok_or(t("sceneview.nothing_selected"))?;
        let oid = doc.object(&node).ok_or(t("sceneview.nothing_selected"))?;
        let path = blocks_of(doc, oid).ok_or(t("build.stale"))?.palette.clone();
        if path.is_empty() {
            return Err(t("build.no_palette").into());
        }
        let palette = build::palette_of(&mut doc.world, &path)?;
        if palette.get(&self.builder.piece).is_none() {
            self.builder.piece = palette.names().next().unwrap_or_default().to_string();
        }
        let previews = (0..palette.pieces.len()).map(|_| None).collect();
        self.builder.session = Some(Session { scene: doc.path().to_owned(), node, path, palette, previews, stroke: None, ghost: None });
        Ok(())
    }

    /// The level that is being built, while it is still there and selected.
    fn check_build(&mut self, doc: &mut SceneDocument) -> Option<ObjectId> {
        let s = self.builder.session.as_mut()?;
        let oid = (s.scene == doc.path() && doc.primary() == Some(&s.node)).then(|| doc.object(&s.node)).flatten();
        let live = oid.filter(|&oid| blocks_of(doc, oid).is_some_and(|b| b.palette == s.path));
        let Some(oid) = live else {
            self.leave_build(doc);
            return None;
        };
        // The file was saved again: other pieces, other pictures.
        if let Ok(now) = build::palette_of(&mut doc.world, &s.path)
            && !Arc::ptr_eq(&now, &s.palette)
        {
            s.previews = (0..now.pieces.len()).map(|_| None).collect();
            s.palette = now;
            drop_ghost(s, doc);
        }
        Some(oid)
    }

    /// Ends the tool. A stroke under way counts as finished.
    pub(super) fn leave_build(&mut self, doc: &mut SceneDocument) {
        let Some(mut s) = self.builder.session.take() else { return };
        if s.scene != doc.path() {
            return;
        }
        drop_ghost(&mut s, doc);
        if let Err(e) = commit(&mut s, doc, &self.builder.piece, self.builder.turn) {
            log::error!("{e}");
        }
    }

    /// What the pointer is at: the layer to work in and the cell.
    fn aim(&self, doc: &SceneDocument, oid: ObjectId, cam: &Camera, rect: Rect, p: Pos2, erase: bool) -> Option<(Layer, Cell)> {
        let blocks = blocks_of(doc, oid)?;
        let place = doc.world.scene.world_matrix(oid);
        let (origin, dir) = ray(cam, rect, p);
        let floor = Layer { axis: 1, index: self.builder.floor, side: self.builder.floor as f32 };
        if self.builder.stick || self.builder.tool == Tool::Pick {
            let level = on_layer(blocks, &place, floor, origin, dir);
            if let Some(hit) = build::raycast(&doc.world, oid, origin, dir, 1e4, false) {
                let axis = if hit.face.x != 0 {
                    0
                } else if hit.face.y != 0 {
                    1
                } else {
                    2
                };
                let cell = if erase || self.builder.tool == Tool::Pick { hit.cell } else { hit.cell + hit.face };
                let side = place.inverse().transform_point3(hit.point)[axis] / blocks.size()[axis];
                return Some((Layer { axis, index: cell[axis], side }, cell));
            }
            return Some((floor, level?));
        }
        Some((floor, on_layer(blocks, &place, floor, origin, dir)?))
    }

    /// The tool owns the primary button and a few keys while a session is open.
    pub(super) fn build_mouse(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect, doc: &mut SceneDocument) {
        let Some(oid) = self.check_build(doc) else { return };
        if (response.has_focus() || response.hovered()) && !ui.ctx().text_edit_focused() {
            self.build_keys(ui);
        }
        let (down, pressed, shift, ctrl, pos) = ui.input(|i| {
            let p = &i.pointer;
            (p.primary_down(), p.primary_pressed(), i.modifiers.shift, i.modifiers.command, p.latest_pos())
        });
        let cam = self.camera(doc);
        let pos = pos.filter(|p| rect.contains(*p));
        let erase = (self.builder.tool == Tool::Erase) != ctrl;
        let stroke = self.builder.session.as_ref().and_then(|s| s.stroke.as_ref());
        if stroke.is_some_and(|s| s.pinned) {
            return;
        }
        let started = stroke.is_some();
        if pressed && !started && response.is_pointer_button_down_on() {
            let Some((layer, cell)) = pos.and_then(|p| self.aim(doc, oid, &cam, rect, p, erase)) else { return };
            if self.builder.tool == Tool::Pick {
                self.pick_piece(doc, oid, cell);
                return;
            }
            let Some(before) = blocks_of(doc, oid).map(|b| b.cells.clone()) else { return };
            let boxed = shift || self.builder.tool == Tool::Box;
            if let Some(s) = &mut self.builder.session {
                s.stroke = Some(Stroke3 { layer, from: cell, last: cell, erase, boxed, pinned: false, before });
            }
            self.dab(doc, oid, cell);
            return;
        }
        if !started {
            return;
        }
        ui.ctx().request_repaint();
        if down {
            let layer = self.builder.session.as_ref().and_then(|s| s.stroke.as_ref()).map(|s| s.layer);
            if let (Some(p), Some(layer)) = (pos, layer) {
                let (origin, dir) = ray(&cam, rect, p);
                let place = doc.world.scene.world_matrix(oid);
                if let Some(cell) = blocks_of(doc, oid).and_then(|b| on_layer(b, &place, layer, origin, dir)) {
                    self.dab(doc, oid, cell);
                }
            }
            return;
        }
        let b = &mut self.builder;
        if let Some(s) = &mut b.session
            && let Err(e) = commit(s, doc, &b.piece, b.turn)
        {
            log::error!("{e}");
        }
    }

    fn build_keys(&mut self, ui: &egui::Ui) {
        use egui::Key;
        let (up, turn, tilt, roll) = ui.input(|i| {
            let shift = i.modifiers.shift;
            let way = if shift { -1 } else { 1 };
            let level = i32::from(i.key_pressed(Key::PageUp)) - i32::from(i.key_pressed(Key::PageDown));
            // Alt and the wheel: the camera leaves it alone while a level is built.
            let wheel: i32 = if i.modifiers.alt {
                let way = |e: &egui::Event| match e {
                    egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => Some(if delta.y > 0.0 { 1 } else { -1 }),
                    _ => None,
                };
                i.events.iter().filter_map(way).sum()
            } else {
                0
            };
            let quarter = |key| if i.key_pressed(key) && !i.modifiers.command { way } else { 0 };
            (level + wheel, quarter(Key::T), quarter(Key::V), quarter(Key::N))
        });
        let b = &mut self.builder;
        // A box that is being drawn grows by floors instead.
        if let Some(stroke) = b.session.as_mut().and_then(|s| s.stroke.as_mut()).filter(|s| s.boxed && s.layer.axis == 1) {
            stroke.last.y += up;
            stroke.layer.index = stroke.last.y;
        } else {
            b.floor = (b.floor + up).clamp(-engine::blocks::grid::REACH, engine::blocks::grid::REACH - 1);
        }
        for (axis, quarters) in [(Cell::Y, turn), (Cell::X, tilt), (Cell::Z, roll)] {
            if quarters != 0 {
                b.turn = turns::turned(b.turn, axis, quarters);
            }
        }
    }

    fn pick_piece(&mut self, doc: &SceneDocument, oid: ObjectId, cell: Cell) {
        let Some(blocks) = blocks_of(doc, oid) else { return };
        if let Some(b) = blocks.cells.get(cell) {
            self.builder.piece = blocks.cells.name(b.piece).to_string();
            self.builder.turn = b.turn;
            self.builder.floor = cell.y;
            self.builder.tool = Tool::Paint;
        }
    }

    /// The stroke reaches a cell.
    fn dab(&mut self, doc: &mut SceneDocument, oid: ObjectId, cell: Cell) {
        let (piece, turn) = (self.builder.piece.clone(), self.builder.turn);
        let Some(stroke) = self.builder.session.as_mut().and_then(|s| s.stroke.as_mut()) else { return };
        let from = std::mem::replace(&mut stroke.last, cell);
        if stroke.boxed {
            return;
        }
        let Some(blocks) = doc.world.scene.get_mut(oid).and_then(|o| o.blocks.as_mut()) else { return };
        let result = block(blocks, &piece, turn, stroke.erase).and_then(|b| {
            // A quick hand skips cells; the line between them does not.
            let steps = (cell - from).abs().max_element().clamp(1, 1000);
            for i in 0..=steps {
                let at = from.as_vec3() + (cell - from).as_vec3() * (i as f32 / steps as f32);
                blocks.cells.set(at.round().as_ivec3(), b)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            log::error!("{e}");
        }
    }

    /// Outlines of the grid, the cell under the pointer and the box that is being drawn, and the ghost of the piece.
    pub(super) fn build_cursor(&mut self, ui: &egui::Ui, rect: Rect, doc: &mut SceneDocument) {
        let Some(oid) = self.check_build(doc) else { return };
        let cam = self.camera(doc);
        let ctrl = ui.input(|i| i.modifiers.command);
        let stroke = self.builder.session.as_ref().and_then(|s| s.stroke.as_ref()).map(|s| (s.from, s.last, s.erase, s.boxed));
        let erase = stroke.map_or((self.builder.tool == Tool::Erase) != ctrl, |s| s.2);
        let hover = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id()));
        let aimed = hover.and_then(|p| self.aim(doc, oid, &cam, rect, p, erase));
        let (from, to) = match (stroke, aimed) {
            (Some((from, last, _, true)), _) => (from, last),
            (Some((_, last, ..)), _) => (last, last),
            (None, Some((_, cell))) => (cell, cell),
            _ => return,
        };
        self.show_box(ui, rect, doc, oid, &cam, (from.min(to), from.max(to)), erase);
        let ghost = !erase && self.builder.tool != Tool::Pick && stroke.is_none_or(|s| s.3);
        self.place_ghost(doc, oid, ghost.then_some(to));
        if ghost {
            ui.ctx().request_repaint();
        }
    }

    #[allow(clippy::too_many_arguments)] // what to draw and where; a struct for one call would say no more
    fn show_box(&self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument, oid: ObjectId, cam: &Camera, (min, max): (Cell, Cell), erase: bool) {
        let Some(blocks) = blocks_of(doc, oid) else { return };
        let place = doc.world.scene.world_matrix(oid);
        let size = blocks.size();
        let screen = Vec2::new(rect.width(), rect.height());
        let painter = ui.painter_at(rect);
        let line = |a: Vec3, b: Vec3, strokes: &[Stroke]| {
            let (a, b) = (place.transform_point3(a * size), place.transform_point3(b * size));
            if let Some((a, b)) = clip_segment(cam, a, b)
                && let (Some((a, _)), Some((b, _))) = (cam.world_to_screen(a, screen), cam.world_to_screen(b, screen))
            {
                let at = |p: Vec2| Pos2::new(rect.min.x + p.x, rect.min.y + p.y);
                for s in strokes {
                    painter.line_segment([at(a), at(b)], *s);
                }
            }
        };
        // The floor around the pointer.
        let y = if self.builder.stick { min.y } else { self.builder.floor } as f32;
        let (lo, hi) = (min - GRID_LINES, max + 1 + GRID_LINES);
        if (hi - lo).max_element() < 200 {
            let faint = [Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.28))];
            for x in lo.x..=hi.x {
                line(Vec3::new(x as f32, y, lo.z as f32), Vec3::new(x as f32, y, hi.z as f32), &faint);
            }
            for z in lo.z..=hi.z {
                line(Vec3::new(lo.x as f32, y, z as f32), Vec3::new(hi.x as f32, y, z as f32), &faint);
            }
        }
        let color = if erase { theme::ERROR } else { theme::ACCENT };
        let strokes = [Stroke::new(3.5, theme::AXIS_INK), Stroke::new(1.5, color)];
        let (a, b) = (min.as_vec3(), (max + 1).as_vec3());
        let corner = |i: u8| Vec3::from_array(std::array::from_fn(|k| if i >> k & 1 == 1 { b[k] } else { a[k] }));
        for i in 0..8u8 {
            for k in 0..3 {
                if i >> k & 1 == 0 {
                    line(corner(i), corner(i | 1 << k), &strokes);
                }
            }
        }
    }

    /// Shows the chosen piece in a cell before it is there.
    fn place_ghost(&mut self, doc: &mut SceneDocument, oid: ObjectId, cell: Option<Cell>) {
        let (piece, turn) = (self.builder.piece.clone(), self.builder.turn);
        let Some(s) = &mut self.builder.session else { return };
        let Some(cell) = cell else {
            drop_ghost(s, doc);
            return;
        };
        if s.ghost.as_ref().is_some_and(|g| g.piece != piece || g.objects.iter().any(|o| !doc.world.scene.contains(*o))) {
            drop_ghost(s, doc);
        }
        let Some(blocks) = blocks_of(doc, oid) else { return };
        let (size, center) = (blocks.size(), blocks.center(cell));
        if s.ghost.is_none() {
            let Some(shape) = s.palette.get(&piece).cloned() else { return };
            let parts = build::piece_parts(&mut doc.world, &shape, size).unwrap_or_default();
            let (mut objects, mut meshes) = (Vec::new(), Vec::new());
            for part in parts {
                let mesh = doc.world.assets.add_mesh(part.mesh);
                let mut material = part.material;
                material.color = material.color.with_alpha(0.6);
                material.blend = engine::material::BlendMode::Alpha;
                material.cast_shadow = false;
                objects.push(doc.world.scene.add(Object::helper(oid, mesh, material)));
                meshes.push(mesh);
            }
            s.ghost = Some(Ghost { piece, objects, meshes });
        }
        for &id in s.ghost.iter().flat_map(|g| &g.objects) {
            if let Some(o) = doc.world.scene.get_mut(id) {
                o.transform.position = center;
                o.transform.rotation = turns::rotation(turn);
                // A little larger, so that it is seen inside of what stands there.
                o.transform.scale = Vec3::splat(1.002);
            }
        }
    }

    /// The bar and the palette of the selected level.
    pub(super) fn build_controls(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let open = self.check_build(doc).is_some();
        let Some(oid) = doc.primary().and_then(|id| doc.object(id)) else { return };
        if blocks_of(doc, oid).is_none() || rect.width() < 260. || rect.height() < 148. {
            return;
        }
        let inset = if rect.height() < 230. { 58. } else { 10. };
        let panel = Rect::from_min_size(rect.left_bottom() + egui::vec2(inset, -48.), egui::vec2(rect.width() - inset - 10., 38.));
        let mut bar = ui.new_child(
            egui::UiBuilder::new().id_salt("build-bar").max_rect(panel).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        theme::overlay_frame().show(&mut bar, |ui| {
            if !open {
                if blocks_of(doc, oid).is_some_and(|b| b.palette.is_empty()) {
                    self.choose_palette(ui, doc, events);
                    return;
                }
                if theme::tool_button(ui, icon::CUBE, t("build.start"), theme::ACCENT, t("build.start_hint")).clicked()
                    && let Err(e) = self.begin_build(doc)
                {
                    events.push(SceneEvent::Error(e));
                }
                return;
            }
            if theme::tool_button(ui, icon::CHECK, t("paint.done"), theme::ACCENT, t("build.done_hint")).clicked() {
                self.leave_build(doc);
                return;
            }
            theme::divider(ui);
            for (tool, label, hint) in [
                (Tool::Paint, "build.paint", "build.paint_hint"),
                (Tool::Erase, "build.erase", "build.erase_hint"),
                (Tool::Box, "build.box", "build.box_hint"),
                (Tool::Pick, "build.pick", "build.pick_hint"),
            ] {
                ui.selectable_value(&mut self.builder.tool, tool, t(label)).on_hover_text(t(hint));
            }
            theme::divider(ui);
            let reach = engine::blocks::grid::REACH;
            ui.add(
                egui::DragValue::new(&mut self.builder.floor)
                    .range(-reach..=reach - 1)
                    .speed(0.05)
                    .prefix(format!("{} ", t("build.floor"))),
            )
            .on_hover_text(t("build.floor_hint"));
            ui.checkbox(&mut self.builder.stick, t("build.stick")).on_hover_text(t("build.stick_hint"));
            theme::divider(ui);
            if theme::icon_button(ui, icon::ROTATE, false, t("build.turn_hint")).clicked() {
                self.builder.turn = turns::turned(self.builder.turn, Cell::Y, 1);
            }
            if ui.selectable_label(false, self.builder.turn.to_string()).on_hover_text(t("build.turn_reset")).clicked() {
                self.builder.turn = 0;
            }
        });
        if open {
            self.palette_panel(ui, rect, doc);
        }
    }

    /// A level without a palette: one of the project's files, or a new one with the built-in shapes.
    fn choose_palette(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let mut chosen = None;
        ui.menu_button(t("build.palette"), |ui| {
            let id = ui.id().with("palettes");
            // Looked up once for every time the menu opens.
            let pass = ui.ctx().cumulative_pass_nr();
            let known = ui.data(|d| d.get_temp::<(u64, Arc<Vec<String>>)>(id)).filter(|(seen, _)| seen + 2 >= pass);
            let files = known.map_or_else(|| Arc::new(palette_files(doc.root())), |k| k.1);
            ui.data_mut(|d| d.insert_temp(id, (pass, files.clone())));
            for file in files.iter() {
                if ui.button(file).clicked() {
                    chosen = Some(Ok(file.clone()));
                }
            }
            if ui.button(t("build.new_palette")).clicked() {
                chosen = Some(new_palette(doc.root()));
            }
        })
        .response
        .on_hover_text(t("build.palette_hint"));
        let result = match chosen {
            None => return,
            Some(Err(e)) => Err(e),
            Some(Ok(path)) => self.use_palette(doc, path),
        };
        if let Err(e) = result {
            events.push(SceneEvent::Error(e));
        }
    }

    fn use_palette(&mut self, doc: &mut SceneDocument, path: String) -> Result<(), String> {
        let node = doc.primary().cloned().ok_or(t("sceneview.nothing_selected"))?;
        let oid = doc.object(&node).ok_or(t("sceneview.nothing_selected"))?;
        let mut blocks = blocks_of(doc, oid).cloned().ok_or(t("build.stale"))?;
        let palette = build::palette_of(&mut doc.world, &path)?;
        if let Some(cell) = palette.cell.filter(|_| blocks.cells.is_empty()) {
            blocks.cell = cell;
        }
        blocks.palette = path;
        doc.apply(Command::Restore { node, state: ComponentState::Blocks(Some(blocks)) })?;
        self.begin_build(doc)
    }

    fn palette_panel(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument) {
        let size = blocks_size(doc, self.builder.session.as_ref().map(|s| &s.node));
        let b = &mut self.builder;
        let Some(s) = &mut b.session else { return };
        let width = (PREVIEW + 18.0) * 2.0 + 24.0;
        if rect.width() < width + 220.0 || rect.height() < 260.0 {
            return;
        }
        let area = Rect::from_min_max(
            Pos2::new(rect.left() + 58.0, rect.top() + 10.0),
            Pos2::new(rect.left() + 58.0 + width, rect.bottom() - 58.0),
        );
        let mut child =
            ui.new_child(egui::UiBuilder::new().id_salt("build-palette").max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
        theme::overlay_frame().show(&mut child, |ui| {
            ui.set_width(width - 16.0);
            ui.add(egui::TextEdit::singleline(&mut b.filter).hint_text(t("build.find")).desired_width(f32::INFINITY));
            let wanted = b.filter.trim().to_lowercase();
            let shown: Vec<usize> = (0..s.palette.pieces.len())
                .filter(|&i| wanted.is_empty() || s.palette.pieces[i].0.to_lowercase().contains(&wanted))
                .collect();
            if shown.is_empty() {
                ui.label(t("build.nothing"));
                return;
            }
            let row = PREVIEW + 28.0;
            egui::ScrollArea::vertical().auto_shrink([false, true]).show_rows(ui, row, shown.len().div_ceil(2), |ui, rows| {
                for line in rows {
                    ui.horizontal(|ui| {
                        for &i in shown.iter().skip(line * 2).take(2) {
                            let (name, piece) = &s.palette.pieces[i];
                            // One new picture per frame: a kit of hundreds of models must not freeze the view.
                            if s.previews[i].is_none() {
                                s.previews[i] = Some(preview(&mut doc.world, piece, size).unwrap_or(Preview { triangles: Vec::new() }));
                                ui.ctx().request_repaint();
                            }
                            let (tile, response) = ui.allocate_exact_size(egui::vec2(PREVIEW + 14.0, row - 4.0), egui::Sense::click());
                            let chosen = *name == b.piece;
                            let painter = ui.painter_at(tile);
                            if chosen || response.hovered() {
                                let color = if chosen { theme::ACCENT.gamma_multiply(0.35) } else { theme::TEXT_DIM.gamma_multiply(0.15) };
                                painter.rect_filled(tile, 4.0, color);
                            }
                            if let Some(p) = &s.previews[i] {
                                draw(&painter, Pos2::new(tile.center().x, tile.top() + 4.0 + PREVIEW * 0.5), PREVIEW * 0.92, p);
                            }
                            let font = egui::FontId::proportional(11.0);
                            let text = painter.layout_job(egui::text::LayoutJob {
                                wrap: egui::text::TextWrapping::truncate_at_width(tile.width() - 4.0),
                                ..egui::text::LayoutJob::simple_singleline(name.clone(), font, theme::TEXT)
                            });
                            painter.galley(Pos2::new(tile.center().x - text.size().x * 0.5, tile.bottom() - 17.0), text, theme::TEXT);
                            if response.on_hover_text(name).clicked() {
                                b.piece = name.clone();
                                if matches!(b.tool, Tool::Erase | Tool::Pick) {
                                    b.tool = Tool::Paint;
                                }
                            }
                        }
                    });
                }
            });
        });
    }

    /// Screenshot step: opens the tool on the selected level, fills a box and leaves the pointer's box over a cell.
    /// `tool` is `paint`, `box` or `erase`; `done` ends it.
    pub fn build_for_shot(&mut self, doc: &mut SceneDocument, tool: &str, done: bool) -> Result<(), String> {
        self.begin_build(doc)?;
        let oid = self.check_build(doc).ok_or(t("build.stale"))?;
        doc.world.prepare_view();
        let before = blocks_of(doc, oid).ok_or(t("build.stale"))?.cells.clone();
        let (from, last) = (Cell::new(0, 1, -1), Cell::new(2, 2, 1));
        let boxed = tool != "paint";
        let layer = Layer { axis: 1, index: last.y, side: last.y as f32 };
        self.builder.tool = match tool {
            "erase" => Tool::Erase,
            "box" => Tool::Box,
            _ => Tool::Paint,
        };
        if let Some(s) = &mut self.builder.session {
            s.stroke = Some(Stroke3 { layer, from, last: from, erase: tool == "erase", boxed, pinned: !done, before });
        }
        self.dab(doc, oid, last);
        if done {
            let b = &mut self.builder;
            if let Some(s) = &mut b.session {
                commit(s, doc, &b.piece, b.turn)?;
            }
            self.leave_build(doc);
        }
        Ok(())
    }
}

fn blocks_size(doc: &SceneDocument, node: Option<&NodeId>) -> Vec3 {
    node.and_then(|n| doc.object(n)).and_then(|o| blocks_of(doc, o)).map_or(Vec3::ONE, Blocks::size)
}

fn draw(painter: &egui::Painter, center: Pos2, side: f32, p: &Preview) {
    let mut mesh = egui::Mesh::default();
    for (points, color) in &p.triangles {
        let first = mesh.vertices.len() as u32;
        for p in points {
            mesh.colored_vertex(Pos2::new(center.x + p.x * side, center.y + p.y * side), *color);
        }
        mesh.add_triangle(first, first + 1, first + 2);
    }
    painter.add(mesh);
}

fn block(blocks: &mut Blocks, piece: &str, turn: u8, erase: bool) -> Result<Option<Block>, String> {
    if erase { Ok(None) } else { Ok(Some(Block { piece: blocks.cells.piece(piece)?, turn })) }
}

fn drop_ghost(s: &mut Session, doc: &mut SceneDocument) {
    let Some(ghost) = s.ghost.take() else { return };
    for id in ghost.objects {
        if doc.world.scene.contains(id) {
            doc.world.destroy_object(id);
        }
    }
    for mesh in ghost.meshes {
        doc.world.assets.free_mesh(mesh);
    }
}

/// Turns the finished stroke into one edit of the document.
fn commit(s: &mut Session, doc: &mut SceneDocument, piece: &str, turn: u8) -> Result<(), String> {
    let Some(stroke) = s.stroke.take() else { return Ok(()) };
    let Some(oid) = doc.object(&s.node) else { return Ok(()) };
    let Some(blocks) = doc.world.scene.get_mut(oid).and_then(|o| o.blocks.as_mut()) else { return Ok(()) };
    if stroke.boxed {
        let span = ((stroke.last - stroke.from).abs() + 1).as_i64vec3();
        if span.x * span.y * span.z > BOX_LIMIT {
            return Err(tf("build.too_large", &[("limit", &BOX_LIMIT.to_string())]));
        }
        let b = block(blocks, piece, turn, stroke.erase)?;
        blocks.cells.fill(stroke.from, stroke.last, b)?;
    }
    let after = blocks.clone();
    if after.cells == stroke.before {
        return Ok(());
    }
    // The document sees the change from the state before the stroke to the one after it.
    blocks.cells = stroke.before;
    doc.apply(Command::Restore { node: s.node.clone(), state: ComponentState::Blocks(Some(after)) }).map(|_| ())
}

/// Every palette below a folder, a few levels deep.
fn palette_files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            if path.is_dir() {
                if depth < 6 && !name.starts_with('.') && !spark_project::assets::SKIP_DIRS.contains(&&*name) {
                    folders.push((path, depth + 1));
                }
            } else if path.extension().is_some_and(|e| e == engine::blocks::palette::EXTENSION)
                && let Ok(file) = path.strip_prefix(root)
            {
                found.push(file.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found.truncate(200);
    found
}

/// A palette with the built-in shapes, to start from.
fn new_palette(root: &Path) -> Result<String, String> {
    let mut text = String::from("# Pieces of a level. Docs: Levels from pieces.\ncell = [2, 2, 2]\n");
    for (i, shape) in PieceShape::ALL.iter().enumerate() {
        let name = shape.variant_name();
        let color = ["#b8a58c", "#a99a86", "#8f9aa3", "#c9bda8", "#9fae8a"][i % 5];
        text.push_str(&format!("\n[{name}]\nshape = \"{name}\"\ncolor = \"{color}\"\n"));
    }
    for n in 1..1000 {
        let name = if n == 1 { "pieces.blocks".to_string() } else { format!("pieces-{n}.blocks") };
        match std::fs::File::create_new(root.join(&name)) {
            Ok(mut file) => return file.write_all(text.as_bytes()).map(|()| name).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(t("paint.no_name").into())
}
