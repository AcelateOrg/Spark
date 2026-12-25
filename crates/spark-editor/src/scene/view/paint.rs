//! Brushes of the scene view: the relief of a terrain, its layers and where foliage grows.
//!
//! Strokes change only the live terrain or the live density map. When the tool is left, the result becomes a new picture
//! in the project and one undoable edit of the component. The picture it replaces stays on disk, so undo finds it.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Pos2, Rect, Stroke};
use engine::instances::Mask;
use engine::terrain::{Terrain, TerrainBrush, TerrainId};
use engine::{Camera, FoliageComponent, ImageData, NodeId, ObjectId, TerrainComponent, Vec2, Vec3};
use image::ImageEncoder;
use spark_reflect::Value;

use super::{SceneView, clip_segment};
use crate::i18n::t;
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

/// Completed strokes are kept up to this many bytes.
const UNDO_BYTES: usize = 256 << 20;
/// Finest step of a heightmap the brush makes for flat ground, and its largest side.
const FLAT_STEP: f32 = 0.5;
const FLAT_SIDE: usize = 1025;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    Relief,
    Layers,
    Foliage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Raise, or paint.
    Add,
    /// Lower, or erase.
    Remove,
    Smooth,
    Flatten,
}

/// What a brush works on, as it was before a stroke.
enum Shot {
    Heights(Vec<f32>),
    Splat(ImageData),
    Mask(Arc<Mask>),
}

impl Shot {
    fn bytes(&self) -> usize {
        match self {
            Self::Heights(h) => h.len() * 4,
            Self::Splat(s) => s.pixels.len(),
            Self::Mask(m) => m.values.len(),
        }
    }
}

/// The component as the session found it. Anything else means that somebody changed it meanwhile.
#[derive(PartialEq)]
enum Spec {
    Terrain(TerrainComponent),
    Foliage(FoliageComponent),
}

pub(super) struct Session {
    scene: PathBuf,
    node: NodeId,
    purpose: Purpose,
    spec: Spec,
    mask: Option<Arc<Mask>>,
    undo: Vec<Shot>,
    redo: Vec<Shot>,
    /// A stroke is under way.
    stroke: bool,
    /// The height a flattening stroke began at.
    level: f32,
    changed: bool,
}

/// Settings of the brush; they outlive a session.
pub(super) struct Brush {
    mode: Mode,
    radius: f32,
    strength: f32,
    layer: usize,
    session: Option<Session>,
}

impl Default for Brush {
    fn default() -> Self {
        Self { mode: Mode::Add, radius: 6.0, strength: 0.4, layer: 0, session: None }
    }
}

fn spec_of(doc: &SceneDocument, oid: ObjectId, purpose: Purpose) -> Option<Spec> {
    let o = doc.world.scene.get(oid)?;
    Some(match purpose {
        Purpose::Relief | Purpose::Layers => Spec::Terrain(o.terrain_spec.clone()?),
        Purpose::Foliage => Spec::Foliage(o.foliage.clone()?),
    })
}

/// The live terrain a session paints on, and the matrix from its space to the world.
fn ground(doc: &SceneDocument, oid: ObjectId, purpose: Purpose) -> Option<(TerrainId, &Terrain, engine::Mat4)> {
    let id = match purpose {
        Purpose::Foliage => doc.world.scenery.foliage_of(oid)?.0,
        _ => doc.world.terrain_for_object(oid)?,
    };
    let terrain = doc.world.terrains.get(id)?;
    Some((id, terrain, doc.world.scene.world_matrix(terrain.object()?)))
}

/// A picture beside the scene's other terrain files, under a name nothing has yet.
fn write_new(root: &Path, stem: &str, png: &[u8]) -> Result<String, String> {
    let dir = engine::vfs::jail(root, "terrain")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).collect();
    for n in 1..10_000 {
        let name = format!("{stem}-{n}.png");
        let path = dir.join(&name);
        match File::create_new(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(png).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(e.to_string());
                }
                return Ok(format!("terrain/{name}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(t("paint.no_name").into())
}

fn png(bytes: &[u8], w: u32, h: u32, color: image::ExtendedColorType) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(bytes, w, h, color).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Heights as sixteen-bit grey, 0 to `top` metres.
fn height_png(heights: &[f32], side: usize, top: f32) -> Result<Vec<u8>, String> {
    let texels: Vec<u8> =
        heights.iter().flat_map(|h| (((h / top.max(1e-3)).clamp(0.0, 1.0) * 65535.0).round() as u16).to_ne_bytes()).collect();
    png(&texels, side as u32, side as u32, image::ExtendedColorType::L16)
}

fn blank_mask(terrain: &Terrain) -> Arc<Mask> {
    let side = (terrain.size().max_element() as usize).next_power_of_two().clamp(128, 2048);
    Arc::new(Mask { side, values: vec![255; side * side] })
}

impl SceneView {
    pub(super) fn painting(&self) -> bool {
        self.brush.session.is_some()
    }

    /// Strokes that are not in the document yet.
    pub fn paint_pending(&self) -> bool {
        self.brush.session.as_ref().is_some_and(|s| s.changed)
    }

    fn begin_paint(&mut self, doc: &mut SceneDocument, purpose: Purpose) -> Result<(), String> {
        self.leave_build(doc);
        self.leave_shaping(doc);
        self.finish_paint(doc)?;
        self.finish_shape();
        let node = doc.primary().cloned().ok_or(t("sceneview.nothing_selected"))?;
        let oid = doc.object(&node).ok_or(t("sceneview.nothing_selected"))?;
        let spec = spec_of(doc, oid, purpose).ok_or(t("paint.stale"))?;
        if purpose == Purpose::Relief
            && let Spec::Terrain(c) = &spec
        {
            if c.height_scale <= 0.0 {
                return Err(t("terrain_slot.require").into());
            }
            // Flat ground has a sample per chunk cell, which may be many metres. Give the brush something to shape.
            let step = c.width.max(c.depth) / c.chunk_size.max(1) as f32;
            if c.heightmap.is_empty() && step > FLAT_STEP {
                let side = ((c.width.max(c.depth) / FLAT_STEP) as usize).next_power_of_two().min(FLAT_SIDE - 1) + 1;
                let blank = height_png(&vec![0.0; side * side], side, c.height_scale)?;
                let path = write_new(doc.root(), &format!("{}-height", doc.display_name(&node)), &blank)?;
                doc.set_property(std::slice::from_ref(&node), "terrain.heightmap", Value::Str(path), false)?;
            }
        }
        let spec = spec_of(doc, oid, purpose).ok_or(t("paint.stale"))?;
        let mask = if purpose == Purpose::Foliage {
            doc.world.prepare_view();
            let (id, mask) = doc.world.scenery.foliage_of(oid).ok_or(t("paint.no_ground"))?;
            Some(match mask {
                Some(m) => m,
                None => blank_mask(doc.world.terrains.get(id).ok_or(t("paint.no_ground"))?),
            })
        } else {
            None
        };
        if purpose != Purpose::Relief && matches!(self.brush.mode, Mode::Smooth | Mode::Flatten) {
            self.brush.mode = Mode::Add;
        }
        self.brush.session = Some(Session {
            scene: doc.path().to_owned(),
            node,
            purpose,
            spec,
            mask,
            undo: Vec::new(),
            redo: Vec::new(),
            stroke: false,
            level: 0.0,
            changed: false,
        });
        Ok(())
    }

    /// The session, if what it paints on is still there and nobody else has changed it.
    fn check_paint(&mut self, doc: &SceneDocument) -> Option<ObjectId> {
        let s = self.brush.session.as_ref()?;
        let live = (s.scene == doc.path() && doc.primary() == Some(&s.node))
            .then(|| doc.object(&s.node))
            .flatten()
            .filter(|&oid| spec_of(doc, oid, s.purpose).as_ref() == Some(&s.spec) && ground(doc, oid, s.purpose).is_some());
        if live.is_none() && s.scene != doc.path() {
            self.brush.session = None;
        }
        live
    }

    /// Puts the strokes into the document: a new picture and one edit of the component.
    pub fn finish_paint(&mut self, doc: &mut SceneDocument) -> Result<(), String> {
        let Some(s) = self.brush.session.take() else { return Ok(()) };
        if !s.changed || s.scene != doc.path() {
            return Ok(());
        }
        let result = store(&s, doc);
        if result.is_err() {
            // Nothing painted is lost: the tool stays open with its strokes.
            self.brush.session = Some(s);
        }
        result
    }

    /// Screenshot step: a stroke of one second across the middle of the selected ground, `done` also stores it.
    pub fn paint_for_shot(&mut self, doc: &mut SceneDocument, tool: &str, done: bool) -> Result<(), String> {
        let (purpose, mode, layer) = match tool {
            "relief" => (Purpose::Relief, Mode::Add, 0),
            "flatten" => (Purpose::Relief, Mode::Flatten, 0),
            "layers" => (Purpose::Layers, Mode::Add, 1),
            _ => (Purpose::Foliage, Mode::Remove, 0),
        };
        self.begin_paint(doc, purpose)?;
        (self.brush.mode, self.brush.layer) = (mode, layer);
        let brush = (12.0, 1.0, layer);
        let oid = self.check_paint(doc).ok_or(t("paint.stale"))?;
        let Some(s) = &mut self.brush.session else { return Ok(()) };
        s.undo.extend(capture(doc, oid, s));
        s.level = ground(doc, oid, purpose).map_or(0.0, |(_, terrain, _)| terrain.height(-40.0, 30.0));
        for i in 0..60 {
            let x = i as f32 * 80.0 / 59.0 - 40.0;
            let y = ground(doc, oid, purpose).map_or(0.0, |(_, terrain, _)| terrain.height(x, 30.0));
            touch(doc, oid, s, Vec3::new(x, y, 30.0), mode, brush, 1.0 / 15.0)?;
        }
        s.changed = true;
        if done { self.finish_paint(doc) } else { Ok(()) }
    }

    /// Leaves the tool and forgets its strokes.
    fn cancel_paint(&mut self, doc: &mut SceneDocument) {
        let Some(s) = self.brush.session.take().filter(|s| s.changed && s.scene == doc.path()) else { return };
        let Some(oid) = doc.object(&s.node) else { return };
        match s.purpose {
            Purpose::Foliage => doc.world.reload_foliage(oid),
            _ => {
                if let Err(e) = doc.world.reload_terrain(oid) {
                    log::error!("{e}");
                }
            }
        }
    }

    /// Ctrl+Z while painting takes back a stroke. `false` when there is nothing to paint.
    pub fn paint_history(&mut self, doc: &mut SceneDocument, redo: bool) -> bool {
        let Some(oid) = self.check_paint(doc) else { return false };
        let Some(s) = &mut self.brush.session else { return false };
        if s.stroke {
            return true;
        }
        let Some(shot) = (if redo { s.redo.pop() } else { s.undo.pop() }) else {
            // Before the first stroke the keys belong to the scene again.
            return s.changed;
        };
        if let Some(now) = capture(doc, oid, s) {
            if redo { &mut s.undo } else { &mut s.redo }.push(now);
        }
        restore(doc, oid, s, shot);
        true
    }

    /// The brush owns the primary button while a session is open.
    pub(super) fn paint_mouse(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect, doc: &mut SceneDocument) {
        let Some(oid) = self.check_paint(doc) else { return };
        let (down, pressed, shift, ctrl, dt, pos) = ui.input(|i| {
            let p = &i.pointer;
            (p.primary_down(), p.primary_pressed(), i.modifiers.shift, i.modifiers.command, i.stable_dt.min(0.05), p.latest_pos())
        });
        if response.has_focus() && !ui.ctx().text_edit_focused() {
            let steps = ui.input(|i| i32::from(i.key_pressed(egui::Key::CloseBracket)) - i32::from(i.key_pressed(egui::Key::OpenBracket)));
            self.brush.radius = (self.brush.radius * 1.2f32.powi(steps)).clamp(0.25, 500.0);
        }
        let cam = self.camera(doc);
        let (mode, radius, strength, layer) = (self.brush.mode, self.brush.radius, self.brush.strength, self.brush.layer);
        let hit =
            pos.filter(|p| rect.contains(*p)).and_then(|p| brush_point(doc, oid, self.brush.session.as_ref()?.purpose, &cam, rect, p));
        let Some(s) = &mut self.brush.session else { return };
        if pressed && response.is_pointer_button_down_on() && !s.stroke {
            s.stroke = true;
            s.level = hit.map_or(0.0, |(local, _)| local.y);
            if let Some(shot) = capture(doc, oid, s) {
                s.undo.push(shot);
                s.redo.clear();
                while s.undo.len() > 1 && s.undo.iter().map(Shot::bytes).sum::<usize>() > UNDO_BYTES {
                    s.undo.remove(0);
                }
            }
        }
        if !s.stroke {
            return;
        }
        if !down {
            s.stroke = false;
            return;
        }
        ui.ctx().request_repaint();
        let Some((at, _)) = hit else { return };
        // Shift smooths, Ctrl does the opposite, whatever tool is chosen.
        let mode = match (mode, shift, ctrl) {
            (_, true, _) if s.purpose == Purpose::Relief => Mode::Smooth,
            (Mode::Add, _, true) => Mode::Remove,
            (Mode::Remove, _, true) => Mode::Add,
            _ => mode,
        };
        match touch(doc, oid, s, at, mode, (radius, strength, layer), dt) {
            Ok(()) => s.changed = true,
            Err(e) => log::error!("{e}"),
        }
    }

    /// The circle of the brush on the ground.
    pub(super) fn paint_cursor(&self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument) {
        let Some(s) = &self.brush.session else { return };
        let Some(oid) = doc.object(&s.node) else { return };
        let Some(p) = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)) else { return };
        let cam = self.camera(doc);
        let Some((at, _)) = brush_point(doc, oid, s.purpose, &cam, rect, p) else { return };
        let Some((_, terrain, place)) = ground(doc, oid, s.purpose) else { return };
        let screen = Vec2::new(rect.width(), rect.height());
        let painter = ui.painter_at(rect);
        for (radius, alpha) in [(self.brush.radius, 1.0), (self.brush.radius * 0.5, 0.4)] {
            let ring: Vec<Vec3> = (0..=64)
                .map(|i| {
                    let (s, c) = (i as f32 / 64.0 * std::f32::consts::TAU).sin_cos();
                    let (x, z) = (at.x + c * radius, at.z + s * radius);
                    place.transform_point3(Vec3::new(x, terrain.height(x, z) + 0.05, z))
                })
                .collect();
            for stroke in [Stroke::new(3.5, theme::AXIS_INK.gamma_multiply(alpha)), Stroke::new(1.5, theme::ACCENT.gamma_multiply(alpha))] {
                for w in ring.windows(2) {
                    if let Some((a, b)) = clip_segment(&cam, w[0], w[1])
                        && let (Some((a, _)), Some((b, _))) = (cam.world_to_screen(a, screen), cam.world_to_screen(b, screen))
                    {
                        let at = |p: Vec2| Pos2::new(rect.min.x + p.x, rect.min.y + p.y);
                        painter.line_segment([at(a), at(b)], stroke);
                    }
                }
            }
        }
    }

    /// The bar with the brushes of the selected node.
    pub(super) fn paint_controls(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        if self.check_paint(doc).is_none() && self.painting() {
            // The selection moved on or the component changed: keep what was painted, if it still can be.
            if let Err(e) = self.finish_paint(doc) {
                events.push(SceneEvent::Error(e));
                self.brush.session = None;
            }
        }
        let Some(oid) = doc.primary().and_then(|id| doc.object(id)) else { return };
        let o = &doc.world.scene[oid];
        let layers = o.terrain_spec.as_ref().map_or(0, |s| s.layer_paths().len());
        let (has_terrain, has_foliage, body) = (o.terrain_spec.is_some(), o.foliage.is_some(), o.body.is_some());
        if !(has_terrain || has_foliage) || rect.width() < 260. || rect.height() < 148. {
            return;
        }
        let lift = if body { 92. } else { 48. };
        let inset = if rect.height() < 230. { 58. } else { 10. };
        let panel = Rect::from_min_size(rect.left_bottom() + egui::vec2(inset, -lift), egui::vec2(rect.width() - inset - 10., 38.));
        let mut bar = ui.new_child(
            egui::UiBuilder::new().id_salt("paint-bar").max_rect(panel).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        theme::overlay_frame().show(&mut bar, |ui| {
            let Some(purpose) = self.brush.session.as_ref().map(|s| s.purpose) else {
                for (shown, purpose, glyph, label, hint) in [
                    (has_terrain, Purpose::Relief, icon::TERRAIN, "paint.relief", "paint.relief_hint"),
                    (layers > 1, Purpose::Layers, icon::MATERIAL, "paint.layers", "paint.layers_hint"),
                    (has_foliage, Purpose::Foliage, icon::FOLIAGE, "paint.foliage", "paint.foliage_hint"),
                ] {
                    if shown
                        && theme::tool_button(ui, glyph, t(label), theme::ACCENT, t(hint)).clicked()
                        && let Err(e) = self.begin_paint(doc, purpose)
                    {
                        events.push(SceneEvent::Error(e));
                    }
                }
                return;
            };
            if theme::tool_button(ui, icon::CHECK, t("paint.done"), theme::ACCENT, t("paint.done_hint")).clicked() {
                if let Err(e) = self.finish_paint(doc) {
                    events.push(SceneEvent::Error(e));
                }
                return;
            }
            if theme::icon_button(ui, icon::CLOSE, false, t("paint.cancel")).clicked() {
                self.cancel_paint(doc);
                return;
            }
            theme::divider(ui);
            let relief = purpose == Purpose::Relief;
            let modes: &[(Mode, &str)] = if relief {
                &[
                    (Mode::Add, "paint.raise"),
                    (Mode::Remove, "paint.lower"),
                    (Mode::Smooth, "paint.smooth"),
                    (Mode::Flatten, "paint.flatten"),
                ]
            } else if purpose == Purpose::Foliage {
                &[(Mode::Add, "paint.add"), (Mode::Remove, "paint.erase")]
            } else {
                &[]
            };
            for &(mode, label) in modes {
                ui.selectable_value(&mut self.brush.mode, mode, t(label));
            }
            if purpose == Purpose::Layers {
                self.brush.mode = Mode::Add;
                self.brush.layer = self.brush.layer.min(layers.saturating_sub(1));
                for layer in 0..layers {
                    ui.selectable_value(&mut self.brush.layer, layer, format!("{} {}", t("paint.layer"), layer + 1));
                }
            }
            theme::divider(ui);
            ui.add(
                egui::DragValue::new(&mut self.brush.radius)
                    .range(0.25..=500.0)
                    .speed(0.1)
                    .max_decimals(1)
                    .prefix(format!("{} ", t("heightmap.radius")))
                    .suffix(format!(" {}", crate::i18n::t("units.m"))),
            )
            .on_hover_text(t("paint.radius_hint"));
            let mut percent = self.brush.strength * 100.0;
            if ui
                .add(
                    egui::DragValue::new(&mut percent)
                        .range(1.0..=100.0)
                        .max_decimals(0)
                        .prefix(format!("{} ", t("heightmap.strength")))
                        .suffix("%"),
                )
                .changed()
            {
                self.brush.strength = percent / 100.0;
            }
            if purpose == Purpose::Foliage {
                for (value, label) in [(255u8, "paint.fill"), (0, "paint.clear")] {
                    if ui.button(t(label)).clicked()
                        && let Some(s) = &mut self.brush.session
                        && let Some(shot) = capture(doc, oid, s)
                    {
                        s.undo.push(shot);
                        s.redo.clear();
                        if let Some(mask) = &mut s.mask {
                            Arc::make_mut(mask).values.fill(value);
                            doc.world.preview_foliage_mask(oid, mask.clone(), None);
                        }
                        s.changed = true;
                    }
                }
            }
        });
    }
}

/// One moment of a stroke at `at` (in the space of the terrain), `dt` seconds long.
fn touch(
    doc: &mut SceneDocument,
    oid: ObjectId,
    s: &mut Session,
    at: Vec3,
    mode: Mode,
    (radius, strength, layer): (f32, f32, usize),
    dt: f32,
) -> Result<(), String> {
    let Some((id, terrain, _)) = ground(doc, oid, s.purpose) else { return Ok(()) };
    let size = terrain.size();
    // The same speed of the stroke at any frame rate.
    let share = 1.0 - (-12.0 * strength * dt).exp();
    match s.purpose {
        Purpose::Relief => {
            let speed = strength * radius.max(1.0) * dt;
            let brush = match mode {
                // A heightmap has no heights below zero.
                Mode::Add => TerrainBrush::Raise(speed),
                Mode::Remove => TerrainBrush::Flatten { height: 0.0, strength: (speed / at.y.max(0.01)).min(1.0) },
                Mode::Smooth => TerrainBrush::Smooth((share * 3.0).min(1.0)),
                Mode::Flatten => TerrainBrush::Flatten { height: s.level.max(0.0), strength: share },
            };
            doc.world.brush_terrain(id, at.x, at.z, radius, brush).map(|_| ())
        }
        Purpose::Layers => doc.world.paint_terrain(id, at.x, at.z, radius, if mode == Mode::Remove { 0 } else { layer }, share),
        Purpose::Foliage => {
            if let Some(mask) = &mut s.mask {
                let target = if mode == Mode::Remove { 0.0 } else { 255.0 };
                dab(Arc::make_mut(mask), size, Vec2::new(at.x, at.z), radius, target, share);
                let (min, max) = (Vec2::new(at.x, at.z) - radius, Vec2::new(at.x, at.z) + radius);
                doc.world.preview_foliage_mask(oid, mask.clone(), Some((min, max)));
            }
            Ok(())
        }
    }
}

/// Where the pointer meets the ground: in the space of the terrain and in the world.
fn brush_point(doc: &SceneDocument, oid: ObjectId, purpose: Purpose, cam: &Camera, rect: Rect, p: Pos2) -> Option<(Vec3, Vec3)> {
    let (_, terrain, place) = ground(doc, oid, purpose)?;
    let (origin, dir) = cam.screen_to_ray(Vec2::new(p.x - rect.min.x, p.y - rect.min.y), Vec2::new(rect.width(), rect.height()));
    let inverse = place.inverse();
    if !inverse.is_finite() {
        return None;
    }
    let local = terrain.ray_hit(inverse.transform_point3(origin), inverse.transform_vector3(dir).normalize_or_zero(), 20_000.0)?;
    Some((local, place.transform_point3(local)))
}

fn capture(doc: &SceneDocument, oid: ObjectId, s: &Session) -> Option<Shot> {
    let (_, terrain, _) = ground(doc, oid, s.purpose)?;
    Some(match s.purpose {
        Purpose::Relief => Shot::Heights(terrain.heights().to_vec()),
        Purpose::Layers => Shot::Splat(terrain.splat().cloned().unwrap_or_else(|| terrain.bake_weights())),
        Purpose::Foliage => Shot::Mask(s.mask.clone()?),
    })
}

fn restore(doc: &mut SceneDocument, oid: ObjectId, s: &mut Session, shot: Shot) {
    let Some((id, ..)) = ground(doc, oid, s.purpose) else { return };
    let result = match shot {
        Shot::Heights(h) => doc.world.set_terrain_heights(id, h),
        Shot::Splat(p) => doc.world.set_terrain_splat(id, p),
        Shot::Mask(m) => {
            s.mask = Some(m.clone());
            doc.world.preview_foliage_mask(oid, m, None);
            Ok(())
        }
    };
    if let Err(e) = result {
        log::error!("{e}");
    }
}

/// One touch on a density map: texels move towards `target` by `share`, softly at the edge.
fn dab(mask: &mut Mask, size: Vec2, at: Vec2, radius: f32, target: f32, share: f32) {
    let last = (mask.side - 1) as f32;
    let step = size / last;
    let texel = |v: f32, size: f32, step: f32| ((v + size * 0.5) / step).round().clamp(0.0, last) as usize;
    for y in texel(at.y - radius, size.y, step.y)..=texel(at.y + radius, size.y, step.y) {
        for x in texel(at.x - radius, size.x, step.x)..=texel(at.x + radius, size.x, step.x) {
            let p = Vec2::new(x as f32, y as f32) * step - size * 0.5;
            let d = (p.distance(at) - step.max_element() * 0.5).max(0.0) / radius;
            let cover = share * ((1.0 - d) * 2.0).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let v = &mut mask.values[y * mask.side + x];
            let new = f32::from(*v) + (target - f32::from(*v)) * cover;
            *v = if target > f32::from(*v) { new.ceil() } else { new.floor() } as u8;
        }
    }
}

fn store(s: &Session, doc: &mut SceneDocument) -> Result<(), String> {
    let oid = doc.object(&s.node).ok_or(t("paint.stale"))?;
    if spec_of(doc, oid, s.purpose).as_ref() != Some(&s.spec) {
        return Err(t("paint.stale").into());
    }
    let name = doc.display_name(&s.node);
    let (_, terrain, _) = ground(doc, oid, s.purpose).ok_or(t("paint.no_ground"))?;
    let (picture, what, property) = match s.purpose {
        Purpose::Relief => (height_png(terrain.heights(), terrain.resolution(), terrain.max_height())?, "height", "terrain.heightmap"),
        Purpose::Layers => {
            let splat = terrain.splat().ok_or(t("paint.stale"))?;
            (png(&splat.pixels, splat.width, splat.height, image::ExtendedColorType::Rgba8)?, "layers", "terrain.splat")
        }
        Purpose::Foliage => {
            let mask = s.mask.as_ref().ok_or(t("paint.stale"))?;
            (png(&mask.values, mask.side as u32, mask.side as u32, image::ExtendedColorType::L8)?, "mask", "foliage.mask")
        }
    };
    let path = write_new(doc.root(), &format!("{name}-{what}"), &picture)?;
    doc.set_property(std::slice::from_ref(&s.node), property, Value::Str(path), false)
}
