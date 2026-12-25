//! Paint the same red-channel grid as terrain.create, without mutating a scene or a running game.
//! A sheet owns one snapshot. Neither painting, history nor Save All writes through to the source.

use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Key, Modifiers, RichText, Vec2, vec2};
use engine::file_tx::{DirectoryGuard, Revision};
use engine::{ImageData, Vec3};
use image::{ImageEncoder, ImageFormat};

use super::assets::{ImportSource, import_path};
use super::dialogs::valid_file_name;
use super::documents::Documents;
use super::{Action, Dialog, ImportPin, Workspace};
use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use crate::scene::inspector::{InspectorPanel, TerrainTarget, checked_file};
use crate::theme::{self, dialog};

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_HEIGHT: f32 = 16.0;
const METRES: f32 = MAX_HEIGHT / 255.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Raise,
    Lower,
    Smooth,
}

struct Stroke {
    before: Vec<u8>,
    last: Option<Vec2>,
}

/// Blank terrain has no file to read, copy or accidentally overwrite.
/// Bind its destination to the original project even if the user switches projects.
enum Source {
    Image { path: PathBuf, revision: Revision },
    Flat { project: PathBuf },
}

pub(super) struct Brush {
    origin: Source,
    name: String,
    side: usize,
    original: Vec<u8>,
    grid: Vec<u8>,
    undo: Vec<Vec<u8>>,
    redo: Vec<Vec<u8>>,
    stroke: Option<Stroke>,
    mode: Mode,
    radius: usize,
    strength: u8,
    show_grid: bool,
    relief: Option<egui::TextureHandle>,
    error: Option<String>,
    saved: Option<(String, Revision)>,
    target: Option<TerrainTarget>,
}

fn read_source(root: &Path, path: &Path) -> Result<Vec<u8>, String> {
    ImportSource::checked(root, path, ImportPin::Texture(None))?;
    let mut bytes = Vec::new();
    File::open(path).and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(t("heightmap.unsupported").into());
    }
    Ok(bytes)
}

impl Workspace {
    pub(super) fn open_terrain_brush(&mut self, target: TerrainTarget) -> Result<(), String> {
        if self.dialog.is_some() || !self.scene_commands() || !self.scene.as_ref().is_some_and(|doc| target.current(&self.inspector, doc)) {
            return Err(t("terrain_slot.stale").into());
        }
        let root = &self.project.root;
        let brush = if target.spec.heightmap.is_empty() {
            Brush::flat(root, target)?
        } else {
            let key = checked_file(root, &target.spec.heightmap, &["png"]).ok_or(t("heightmap.unsupported"))?;
            Brush::load(root, &root.join(key), None, Some(target))?
        };
        self.open_dialog(Dialog::TerrainBrush(Box::new(brush)));
        Ok(())
    }
}

impl Brush {
    pub(super) fn eligible(image: &egui::ColorImage) -> bool {
        let [n, h] = image.size;
        n == h
            && (2..=engine::terrain::MAX_RESOLUTION).contains(&n)
            && image.pixels.iter().all(|p| p.a() == 255 && p.r() == p.g() && p.g() == p.b())
    }

    pub(super) fn open(root: &Path, path: &Path, preview: &egui::ColorImage) -> Result<Self, String> {
        Self::load(root, path, Some(preview), None)
    }

    fn load(root: &Path, path: &Path, preview: Option<&egui::ColorImage>, target: Option<TerrainTarget>) -> Result<Self, String> {
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png")) {
            return Err(t("heightmap.unsupported").into());
        }
        let bytes = read_source(root, path)?;
        // Cap allocation before decoding: Inspector requests have no prior image preview.
        let reader = image::ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png);
        let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
        let side = w as usize;
        if w != h || !(2..=engine::terrain::MAX_RESOLUTION).contains(&side) {
            return Err(t("heightmap.unsupported").into());
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([side; 2], &ImageData::decode(&bytes)?.pixels);
        if !Self::eligible(&image) {
            return Err(t("heightmap.unsupported").into());
        }
        if preview.is_some_and(|p| p.size != image.size || p.pixels != image.pixels) {
            return Err(t("heightmap.changed").into());
        }
        let grid: Vec<_> = image.pixels.iter().map(Color32::r).collect();
        let name = format!("{}-height", path.file_stem().unwrap_or_default().to_string_lossy());
        let source = Source::Image { path: path.into(), revision: Revision::of(&bytes) };
        Ok(Self::from_grid(source, name, side, grid, target))
    }

    fn flat(root: &Path, target: TerrainTarget) -> Result<Self, String> {
        let spec = &target.spec;
        if !spec.heightmap.is_empty() || !(16..=512).contains(&spec.chunk_size) || spec.height_scale <= 0.0 {
            return Err(t("terrain_slot.require").into());
        }
        // Match TerrainComponent's own flat grid, including its edge sample.
        let side = spec.chunk_size as usize + 1;
        let origin = Source::Flat { project: root.canonicalize().map_err(|e| e.to_string())? };
        Ok(Self::from_grid(origin, "terrain-height".into(), side, vec![0; side * side], Some(target)))
    }

    fn from_grid(origin: Source, name: String, side: usize, grid: Vec<u8>, target: Option<TerrainTarget>) -> Self {
        Self {
            origin,
            name,
            side,
            original: grid.clone(),
            grid,
            undo: Vec::new(),
            redo: Vec::new(),
            stroke: None,
            mode: Mode::Raise,
            radius: side.div_ceil(16),
            strength: 10,
            show_grid: true,
            relief: None,
            error: None,
            saved: None,
            target,
        }
    }

    pub(super) fn source(&self) -> Option<&Path> {
        match &self.origin {
            Source::Image { path, .. } => Some(path),
            Source::Flat { .. } => None,
        }
    }

    fn current_source(&self, root: &Path) -> bool {
        match &self.origin {
            Source::Image { path, revision } => read_source(root, path).is_ok_and(|bytes| Revision::of(&bytes) == *revision),
            Source::Flat { project } => root.canonicalize().is_ok_and(|path| path == *project),
        }
    }

    pub(super) fn saved(&self) -> bool {
        self.saved.is_some()
    }

    pub(super) fn pending(&self) -> bool {
        !self.saved() && self.grid != self.original
    }

    /// The strongest influence of the swept disc wins. A pause or a higher refresh rate never
    /// amplifies a stroke. Smoothing always samples the unmodified grid, even at the edges.
    fn paint(&mut self, to: Vec2) {
        let stroke = self.stroke.get_or_insert_with(|| Stroke { before: self.grid.clone(), last: None });
        if stroke.last == Some(to) {
            return;
        }
        let from = stroke.last.replace(to).unwrap_or(to);
        let line = to - from;
        let length_sq = line.length_sq().max(1.0);
        let radius = self.radius as f32;
        let n = self.side;
        let range = |a: f32, b: f32| (a.min(b) - radius) as usize..=((a.max(b) + radius) as usize).min(n - 1);
        let before = &stroke.before;
        for z in range(from.y, to.y) {
            for x in range(from.x, to.x) {
                let v = vec2(x as f32, z as f32) - from;
                let nearest = line * (v.dot(line) / length_sq).clamp(0.0, 1.0);
                let d = (v - nearest).length() / radius;
                if d >= 1.0 {
                    continue;
                }
                let i = z * n + x;
                let old = before[i] as f32;
                let delta = match self.mode {
                    Mode::Raise => 255.0,
                    Mode::Lower => -255.0,
                    Mode::Smooth => {
                        let around = neighbours(n, before, x, z);
                        around.iter().sum::<f32>() * 0.25 - old
                    }
                };
                let falloff = (1.0 - d).powi(2) * (1.0 + 2.0 * d);
                let h = (old + delta * falloff * self.strength as f32 / 100.0).round().clamp(0.0, 255.0) as u8;
                if h.abs_diff(before[i]) > self.grid[i].abs_diff(before[i]) {
                    self.grid[i] = h;
                    self.relief = None;
                }
            }
        }
    }

    fn finish(&mut self) {
        if let Some(stroke) = self.stroke.take()
            && self.grid != stroke.before
        {
            // At most 8.1 MiB of completed history at the engine limit of 513² samples.
            if self.undo.len() == 32 {
                self.undo.remove(0);
            }
            self.undo.push(stroke.before);
            self.redo.clear();
        }
    }

    fn history(&mut self, redo: bool) {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some(grid) = from.pop() {
            to.push(std::mem::replace(&mut self.grid, grid));
            self.relief = None;
        }
    }

    fn metres(&self) -> f32 {
        self.target.as_ref().map_or(METRES, |t| t.spec.height_scale / 255.0)
    }

    /// The Inspector keeps the owner's rectangular footprint. Edge samples use one-sided gradients.
    fn normal(&self, x: usize, z: usize) -> Vec3 {
        let n = self.side;
        let [left, right, back, front] = neighbours(n, &self.grid, x, z);
        let step = |i| if i == 0 || i == n - 1 { self.metres() } else { self.metres() * 0.5 };
        let (sx, sz) = self.target.as_ref().map_or((1.0, 1.0), |t| (t.spec.width / (n - 1) as f32, t.spec.depth / (n - 1) as f32));
        Vec3::new((left - right) * step(x) / sx, 1.0, (back - front) * step(z) / sz).normalize()
    }

    fn shaded(&self) -> egui::ColorImage {
        let sun = Vec3::new(-0.65, 0.8, -0.5).normalize();
        let pixels = self
            .grid
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let normal = self.normal(i % self.side, i / self.side);
                let light = 0.54 + 0.76 * normal.dot(sun).max(0.0);
                let h = *h as f32 / 255.0;
                let rgb = Vec3::new(44.0, 89.0, 83.0)
                    .lerp(Vec3::new(219.0, 188.0, 130.0), h)
                    .lerp(Vec3::splat(238.0), ((h - 0.78) / 0.22).max(0.0))
                    * light;
                Color32::from_rgb(rgb.x as u8, rgb.y as u8, rgb.z as u8)
            })
            .collect();
        egui::ColorImage::new([self.side; 2], pixels)
    }

    fn save(&self, root: &Path, docs: &Documents) -> Result<(String, Revision), String> {
        if !self.pending() || self.stroke.is_some() {
            return Err(t("heightmap.review").into());
        }
        let stem = self.name.trim();
        if !valid_file_name(stem) || stem.starts_with('.') {
            return Err(t("dialog.bad_name").into());
        }
        let name = format!("{stem}.png");
        let target = self.source().map_or_else(|| root.join(&name), |source| source.with_file_name(&name));
        let key = import_path(root, &target).ok_or(t("dialog.bad_name"))?;
        let exists = || tf("dialog.exists", &[("name", &name)]);
        let same_target = |p: &Path| p == target || cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(target.as_os_str());
        if self.source().is_some_and(same_target) || docs.iter().any(|d| same_target(&d.path)) {
            return Err(exists());
        }
        let n = self.side as u32;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&self.grid, n, n, image::ExtendedColorType::L8)
            .map_err(|e| e.to_string())?;
        // Never follow a source moved out of the project, even to create the directory guard.
        if let Some(source) = self.source() {
            ImportSource::checked(root, source, ImportPin::Texture(None))?;
        } else if !self.current_source(root) {
            return Err(t("terrain_slot.stale").into());
        }
        let dir = target.parent().ok_or(t("heightmap.changed"))?;
        let _guard = DirectoryGuard::acquire(dir).map_err(|e| e.to_string())?;
        if !self.current_source(root) {
            return Err(t("heightmap.changed").into());
        }
        // Also exclude writers outside Spark, including a late file or a dangling link.
        let mut file =
            File::create_new(&target).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { exists() } else { e.to_string() })?;
        if let Err(e) = file.write_all(&png).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&target);
            return Err(e.to_string());
        }
        Ok((key, Revision::of(&png)))
    }

    fn assign_saved(&self, panel: &InspectorPanel, doc: &mut SceneDocument) -> Result<(), String> {
        let stale = t("terrain_slot.stale");
        let target = self.target.as_ref().filter(|target| target.current(panel, doc)).ok_or(stale)?;
        let (key, copy) = self.saved.as_ref().ok_or(stale)?;
        if !self.current_source(doc.root())
            || !read_source(doc.root(), &doc.root().join(key)).is_ok_and(|bytes| Revision::of(&bytes) == *copy)
        {
            return Err(t("terrain_slot.changed").into());
        }
        target.assign(panel, doc, key)
    }

    fn luau(&self, key: &str) -> String {
        let size = self.side - 1;
        let path = key.replace('"', "\\\"");
        format!(
            "terrain.create({{\n    size = vec3({size}, 0, {size}), resolution = {},\n    height = \"{path}\", max_height = {MAX_HEIGHT},\n    layers = {{ {{ texture = Texture.solid(\"#5b8049\") }} }},\n}})",
            self.side
        )
    }

    fn canvas(&mut self, ui: &mut egui::Ui, edge: f32) {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(edge), egui::Sense::click_and_drag());
        let px = edge / self.side as f32;
        let pos =
            response.hover_pos().or_else(|| response.interact_pointer_pos()).filter(|p| rect.contains(*p) && ui.clip_rect().contains(*p));
        let sample = pos.map(|p| {
            let at = (p - rect.min) / px;
            let limit = (self.side - 1) as f32;
            vec2(at.x.floor().min(limit), at.y.floor().min(limit))
        });
        let held = response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        if held || response.clicked() || self.stroke.is_some() && response.drag_stopped() {
            if let Some(at) = sample {
                self.paint(at);
            } else if let Some(stroke) = &mut self.stroke {
                stroke.last = None; // don't bridge a trip outside the canvas
            }
        }
        if !held {
            self.finish();
        }
        if self.relief.is_none() {
            self.relief = Some(ui.ctx().load_texture("heightmap-relief", self.shaded(), egui::TextureOptions::LINEAR));
        }
        let painter = ui.painter_at(rect);
        let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        if let Some(texture) = &self.relief {
            painter.image(texture.id(), rect, uv, Color32::WHITE);
            if self.show_grid && edge > 150. {
                // Lines pass through height samples; decimate dense maps at powers of two.
                let mut step = 1;
                while step as f32 * px < 16. {
                    step *= 2;
                }
                for index in (0..self.side).step_by(step) {
                    let offset = (index as f32 + 0.5) * px;
                    let stroke = (1., Color32::from_white_alpha(if index % (step * 4) == 0 { 56 } else { 22 }));
                    painter.vline(rect.left() + offset, rect.y_range(), stroke);
                    painter.hline(rect.x_range(), rect.top() + offset, stroke);
                }
            }
            if edge > 135. {
                let label = format!("X →    Z ↓   ·   0 – {:.1} {}", self.metres() * 255., crate::i18n::t("units.m"));
                let galley = painter.layout_no_wrap(label, egui::FontId::monospace(11.5), Color32::WHITE);
                let at = rect.left_bottom() + vec2(9., -galley.size().y - 9.);
                painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(4.), 3., Color32::from_black_alpha(180));
                painter.galley(at, galley, Color32::WHITE);
            }
        }
        if let Some(at) = sample {
            let center = rect.min + (at + Vec2::splat(0.5)) * px;
            for (width, color) in [(3.0, Color32::BLACK), (1.5, theme::ACCENT)] {
                painter.circle_stroke(center, px * self.radius as f32, (width, color));
            }
            let (x, z) = (at.x as usize, at.y as usize);
            let height = self.grid[z * self.side + x] as f32 * self.metres();
            let slope = self.normal(x, z).y.clamp(0.0, 1.0).acos().to_degrees();
            let text = format!("X {x}   Z {z}   ·   {height:.2} m   ·   {slope:.1}°");
            let pos = rect.left_top() + vec2(7.0, 6.0);
            let line = painter.layout_no_wrap(text, egui::FontId::monospace(11.0), Color32::WHITE);
            painter.rect_filled(egui::Rect::from_min_size(pos, line.size()).expand(4.0), 3.0, Color32::from_black_alpha(180));
            painter.galley(pos, line, Color32::WHITE);
        }
    }

    /// Orthographic view of the draft, sampled from the same grid as the brush.
    /// Draw back to front and bound tessellation independently of source resolution.
    fn relief_view(&self, ui: &mut egui::Ui) {
        let w = ui.available_width().min(280.);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, w * 0.55), egui::Sense::hover());
        if !ui.is_rect_visible(rect) || self.side < 2 {
            return;
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4., theme::BG);
        let cells = (self.side - 1).min(42);
        let (dx, dz) = self.target.as_ref().map_or(((self.side - 1) as f32, (self.side - 1) as f32), |t| (t.spec.width, t.spec.depth));
        let span = dx + dz;
        let scale = (rect.width() * 0.92 / span).min(rect.height() * 0.94 / (span * 0.28 + 255. * self.metres()));
        let mut mesh = egui::Mesh::default();
        for j in 0..=cells {
            for i in 0..=cells {
                let x = i * (self.side - 1) / cells;
                let z = j * (self.side - 1) / cells;
                let h = self.grid[z * self.side + x] as f32;
                let u = (x as f32 / (self.side - 1) as f32 - 0.5) * dx;
                let v = (z as f32 / (self.side - 1) as f32 - 0.5) * dz;
                let pos = rect.center() + egui::vec2(u - v, (u + v) * 0.28 - (h - 127.5) * self.metres()) * scale;
                let light = 0.44 + 0.72 * self.normal(x, z).dot(Vec3::new(-0.65, 0.8, -0.5).normalize()).max(0.);
                let color = Vec3::new(56., 134., 125.).lerp(Vec3::new(248., 211., 141.), h / 255.) * light;
                mesh.colored_vertex(pos, Color32::from_rgb(color.x as u8, color.y as u8, color.z as u8));
                if i > 0 && j > 0 {
                    let b = (j * (cells + 1) + i) as u32;
                    let a = b - cells as u32 - 1;
                    mesh.add_triangle(a - 1, a, b);
                    mesh.add_triangle(a - 1, b, b - 1);
                }
            }
        }
        let lines: Vec<_> = if self.show_grid {
            let at = |i: usize, j: usize| mesh.vertices[j * (cells + 1) + i].pos;
            let mut lines = Vec::new();
            for index in (0..=cells).step_by((cells / 6).max(1)) {
                let stroke = (1., Color32::from_white_alpha(55));
                lines.push(egui::Shape::line((0..=cells).map(|p| at(index, p)).collect(), stroke));
                lines.push(egui::Shape::line((0..=cells).map(|p| at(p, index)).collect(), stroke));
            }
            lines
        } else {
            Vec::new()
        };
        painter.add(egui::Shape::mesh(mesh));
        painter.extend(lines);
    }

    fn tools(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.mode, Mode::Raise, t("heightmap.raise"));
            ui.selectable_value(&mut self.mode, Mode::Lower, t("heightmap.lower"));
            ui.selectable_value(&mut self.mode, Mode::Smooth, t("heightmap.smooth"));
        });
        ui.separator();
        ui.spacing_mut().slider_width = (ui.available_width() - 148.).clamp(58., 155.);
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([68., 22.], egui::Label::new(RichText::new(t("heightmap.radius")).color(theme::TEXT_DIM)));
            ui.add(egui::Slider::new(&mut self.radius, 1..=self.side.min(64)).suffix(" px"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_sized([68., 22.], egui::Label::new(RichText::new(t("heightmap.strength")).color(theme::TEXT_DIM)));
            ui.add(egui::Slider::new(&mut self.strength, 1..=100).suffix(" %"));
        });
        ui.add_space(4.);
        ui.horizontal_wrapped(|ui| {
            if theme::icon_button(ui, theme::icon::GRID, self.show_grid, t("sceneview.grid")).clicked() {
                self.show_grid = !self.show_grid;
            }
            theme::divider(ui);
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new(t("scene.undo"))).on_hover_text("Ctrl+Z").clicked() {
                self.history(false);
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new(t("scene.redo"))).on_hover_text("Ctrl+Y").clicked() {
                self.history(true);
            }
        });
        ui.separator();
        ui.label(if self.source().is_some() { t("heightmap.name") } else { t("terrain_slot.new_name") });
        let field = ui
            .horizontal(|ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut self.name).desired_width((ui.available_width() - 50.0).max(64.0)));
                ui.monospace(".png");
                field
            })
            .inner;
        if field.changed() {
            self.error = None;
        }
        if !field.has_focus() && self.stroke.is_none() && ui.ctx().memory(|m| m.top_modal_layer().is_none_or(|l| l == ui.layer_id())) {
            let ctrl = Modifiers::COMMAND;
            if ui.input_mut(|i| i.consume_key(ctrl | Modifiers::SHIFT, Key::Z) || i.consume_key(ctrl, Key::Y)) {
                self.history(true);
            } else if ui.input_mut(|i| i.consume_key(ctrl, Key::Z)) {
                self.history(false);
            }
        }
        if let Some(target) = &self.target {
            let spec = &target.spec;
            ui.small(tf("terrain_slot.extent", &[("x", &spec.width), ("z", &spec.depth), ("y", &spec.height_scale)]));
        } else {
            ui.small(t("heightmap.scale"));
        }
        self.relief_view(ui);
        if let Some(target) = &self.target {
            ui.small(format!("{} · {}", t("studio.target"), target.name));
        }
        ui.weak(t("heightmap.help"));
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        docs: &Documents,
        blocker: Option<&str>,
        actions: &mut Vec<Action>,
        scene: Option<(&InspectorPanel, &mut SceneDocument)>,
    ) -> bool {
        use dialog::{Actions, Choice};

        if let Some((key, _)) = &self.saved {
            if let Some(target) = &self.target {
                let current = scene.as_ref().is_some_and(|(panel, doc)| target.current(panel, doc));
                dialog::body(ui, 260.0, |ui| {
                    ui.label(tf("terrain_slot.saved", &[("path", key), ("name", &target.name)]));
                    let reason = if current { blocker.or(self.error.as_deref()) } else { Some(t("terrain_slot.stale")) };
                    if let Some(e) = reason {
                        ui.colored_label(theme::WARN, e);
                    }
                });
                let buttons =
                    Actions::new(t("terrain_slot.apply")).enabled(current && blocker.is_none()).discard(t("terrain_slot.keep")).required();
                return match buttons.show(ui) {
                    Choice::Primary if blocker.is_none() => {
                        let Some((panel, doc)) = scene else { return false };
                        match self.assign_saved(panel, doc) {
                            Ok(()) => true,
                            Err(e) => {
                                self.error = Some(e);
                                false
                            }
                        }
                    }
                    Choice::Secondary => true,
                    _ => false,
                };
            }
            dialog::body(ui, 300.0, |ui| {
                ui.label(tf("heightmap.saved", &[("path", key)]));
                let code = self.luau(key);
                ui.add(egui::Label::new(RichText::new(&code).monospace()).selectable(true).wrap());
                if ui.button(t("asset.copy_luau")).clicked() {
                    ui.ctx().copy_text(code);
                }
            });
            return Actions::new(t("dialog.done")).required().show(ui) == Choice::Primary;
        }
        let edge = (dialog::body_height(ui, 424.0) - 28.0).min(ui.available_width() - 254.0).max(72.0);
        ui.horizontal_top(|ui| {
            self.canvas(ui, edge);
            ui.vertical(|ui| {
                egui::ScrollArea::vertical()
                    .id_salt("height-tools")
                    .max_height(edge)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.tools(ui));
            });
        });
        if self.relief.is_none() {
            ui.ctx().request_repaint(); // a history command ran after the canvas was drawn
        }
        if let Some(e) = blocker.or(self.error.as_deref()) {
            ui.add(egui::Label::new(RichText::new(e).color(theme::ERROR)).truncate()).on_hover_text(e);
        } else {
            ui.small(format!("{} × {} px  ·  PNG L8", self.side, self.side));
        }
        let dirty = self.pending();
        let label = if self.source().is_some() { t("heightmap.save") } else { t("terrain_slot.save") };
        let decision = Actions::new(label).enabled(dirty && self.stroke.is_none() && blocker.is_none());
        let decision = if dirty { decision.discard(t("heightmap.discard")).required() } else { decision };
        match decision.show(ui) {
            Choice::Primary if blocker.is_none() => {
                match self.save(root, docs) {
                    Ok(saved) => {
                        if self.target.is_none() {
                            actions.push(Action::Locate(root.join(&saved.0)));
                        }
                        self.error = None;
                        self.saved = Some(saved);
                    }
                    Err(e) => self.error = Some(e),
                }
                ui.ctx().request_repaint();
                false
            }
            Choice::Cancel | Choice::Secondary => true,
            _ => false,
        }
    }
}

fn neighbours(n: usize, grid: &[u8], x: usize, z: usize) -> [f32; 4] {
    [
        grid[z * n + x.saturating_sub(1)],
        grid[z * n + (x + 1).min(n - 1)],
        grid[z.saturating_sub(1) * n + x],
        grid[(z + 1).min(n - 1) * n + x],
    ]
    .map(f32::from)
}
