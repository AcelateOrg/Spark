//! Material Workbench: try a finish under studio or scene lighting,
//! then apply the field-level delta as one undoable edit.
mod stage;
mod studio;
mod workbench;

use std::time::Instant;

use eframe::egui;
use eframe::egui_wgpu;
use engine::{Color, Material, MeshSource, Sky, Sun};

use self::studio::{Lighting, Sample};
use super::Blocked;
use super::gpu::Surface;
use crate::i18n::t;
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme;

/// The shape a material is shown on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Sphere,
    Quad,
}

/// The scene description of a material preview: everything the renderer needs, recomputed from the document.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialScene {
    pub shape: Shape,
    pub material: Material,
    pub sun: Sun,
    pub ambient: Color,
    pub sky: Option<Sky>,
    pub background: Color,
}

/// Resolves the selected node's material and the scene lighting, or says why there is nothing to preview.
pub fn resolve(doc: &SceneDocument) -> Result<MaterialScene, Blocked> {
    let id = doc.primary().ok_or(Blocked::NoSelection)?;
    let object = doc.object(id).ok_or(Blocked::NoSelection)?;
    let env = super::environment(doc);
    // The transfer stage needs one built-in primitive; the studio can swap in the selected mesh.
    let shape = match doc.world.scene[object].mesh.map(|mesh| doc.world.assets.mesh_source(mesh)) {
        Some(MeshSource::Quad { .. }) => Shape::Quad,
        _ => Shape::Sphere,
    };
    Ok(MaterialScene {
        shape,
        material: doc.world.scene[object].material,
        sun: env.sun,
        ambient: env.ambient,
        sky: env.sky,
        background: env.background,
    })
}

/// View-only controls never alter scene settings or the target transform.
const DISTANCE: f32 = 2.06;
const FOV: f32 = 40.;
struct View {
    sample: Sample,
    lighting: Lighting,
    azimuth: f32,
    spin: bool,
    yaw: f32,
    pitch: f32,
    distance: f32,
}
impl Default for View {
    fn default() -> Self {
        Self { sample: Sample::Sphere, lighting: Lighting::Studio, azimuth: 0., spin: false, yaw: -0.52, pitch: -0.25, distance: DISTANCE }
    }
}
impl View {
    fn reset(&mut self) {
        *self = Self { sample: self.sample, lighting: self.lighting, ..Default::default() };
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, original: &mut bool, pending: bool) {
        let size = ui.available_width();
        let samples = [
            (Sample::Sphere, t("preview.shape_sphere")),
            (Sample::Cube, t("hierarchy.cube")),
            (Sample::Plane, t("hierarchy.plane")),
            (Sample::Cylinder, t("hierarchy.cylinder")),
            (Sample::Model, t("asset_browser.model")),
        ];
        let lights = [
            (Lighting::Studio, t("mat_studio.studio")),
            (Lighting::Soft, t("mat_studio.soft")),
            (Lighting::Sunset, t("mat_studio.sunset")),
            (Lighting::Dark, t("mat_studio.dark")),
            (Lighting::Scene, t("mat_studio.scene")),
        ];
        let compare = if pending { 172. } else { 0. };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4., 4.);
            ui.spacing_mut().interact_size.y = 26.;
            if size >= 650. + compare {
                for (value, label) in samples {
                    ui.selectable_value(&mut self.sample, value, label).on_hover_text(if value == Sample::Model {
                        t("mat_studio.actual")
                    } else {
                        label
                    });
                }
                ui.separator();
            } else {
                choice(ui, t("mat_studio.sample"), &mut self.sample, &samples, size.clamp(80., 120.)).on_hover_text(t("mat_studio.actual"));
            }
            choice(ui, t("mat_studio.light"), &mut self.lighting, &lights, size.clamp(80., 140.)).on_hover_text(t("mat_studio.light"));
            if self.lighting != Lighting::Scene {
                let button = theme::icon_button(ui, theme::icon::POINT_LIGHT, self.azimuth != 0., t("mat_studio.turn_light"));
                egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                    ui.set_width(196.);
                    ui.label(t("mat_studio.turn_light"));
                    ui.add(egui::Slider::new(&mut self.azimuth, -180.0..=180.0).fixed_decimals(0).suffix("°"));
                    if ui.button(t("preview.reset")).clicked() {
                        self.azimuth = 0.;
                    }
                });
            }
            if theme::icon_button(ui, theme::icon::SPIN, self.spin, t("mat_studio.spin")).clicked() {
                self.spin = !self.spin;
            }
            if theme::icon_button(ui, theme::icon::CAMERA_RESET, false, t("mat_studio.reset")).clicked() {
                self.reset();
            }
            if pending {
                ui.separator();
                ui.selectable_value(original, true, t("surface_study.before"));
                ui.selectable_value(original, false, t("surface_study.after"));
            } else {
                *original = false;
            }
        });
    }

    fn interact(&mut self, ui: &egui::Ui, response: &egui::Response, dt: f32) {
        let delta = response.drag_delta();
        if response.dragged_by(egui::PointerButton::Primary) {
            self.yaw += delta.x * 0.01;
            self.pitch = (self.pitch - delta.y * 0.01).clamp(-1.5, if self.sample == Sample::Plane { 0.65 } else { 1.5 });
            self.spin = false;
        } else if self.lighting != Lighting::Scene && response.dragged_by(egui::PointerButton::Secondary) {
            self.azimuth = (self.azimuth + delta.x * 0.65 + 180.).rem_euclid(360.) - 180.;
        }
        if response.hovered() {
            let wheel = ui.input(|i| i.smooth_scroll_delta.y);
            self.distance = (self.distance * 0.9f32.powf(wheel / 40.)).clamp(0.82, 5.5);
        }
        if response.double_clicked() {
            self.reset();
        }
        if self.spin {
            self.yaw = (self.yaw + dt * 0.6).rem_euclid(std::f32::consts::TAU);
            ui.ctx().request_repaint();
        }
    }
}

fn choice<T: Copy + PartialEq>(ui: &mut egui::Ui, id: &str, current: &mut T, options: &[(T, &str)], width: f32) -> egui::Response {
    let label = options.iter().find(|(value, _)| *value == *current).map_or("", |(_, label)| *label);
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .selected_text(label)
        .show_ui(ui, |ui| {
            for &(value, label) in options {
                ui.selectable_value(current, value, label);
            }
        })
        .response
}

/// Six pictures of a neutral photo studio, for previews without a scene.
pub(crate) fn studio_sky() -> [engine::ImageData; 6] {
    std::array::from_fn(studio::light_box)
}

/// A contextual Inspector may paint before the canvas. Apply is allowed only
/// for the exact target, draft and uploaded maps that reached the turntable.
struct Presented {
    pass: u64,
    target: engine::ObjectId,
    material: Material,
    original: bool,
}

pub struct MaterialPreview {
    surface: Surface,
    view: View,
    stage: Option<(studio::Key, Result<studio::Turntable, String>)>,
    presented: Option<Presented>,
    bench: workbench::Workbench,
    last_frame: Instant,
}

impl Default for MaterialPreview {
    fn default() -> Self {
        Self {
            surface: Surface::default(),
            view: View::default(),
            stage: None,
            presented: None,
            bench: workbench::Workbench::default(),
            last_frame: Instant::now(),
        }
    }
}

impl MaterialPreview {
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        self.surface.set_gpu(gpu);
    }
    pub(crate) fn pending(&self) -> bool {
        self.bench.pending()
    }
    pub(crate) fn request_review(&mut self) {
        self.bench.error = Some(t("surface_study.review").to_owned());
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, mut doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>, inspector: bool) {
        if !self.bench.prepare(ui, doc.as_deref_mut()) {
            self.stage = None;
            self.presented = None;
            return;
        }
        let Some(doc) = doc else { return };
        let panel = ui.available_rect_before_wrap();
        if inspector {
            self.canvas(ui, doc);
        } else if panel.width() < 630. || panel.height() < 236. {
            // Pinned, detached or very narrow: the same fields, never a
            // second set. No fixed-height child that can strand the buttons.
            egui::ScrollArea::vertical().id_salt("study-stack").show(ui, |ui| {
                let height = (ui.available_width() * 0.76).clamp(248., 370.);
                let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), height));
                let mut preview = child(ui, "view", rect);
                ui.advance_cursor_after_rect(rect);
                self.canvas(&mut preview, doc);
                self.properties(ui, doc, events, false);
            });
        } else {
            let split = panel.right() - (panel.width() * 0.34).clamp(258., 334.);
            let mut left = panel;
            left.max.x = split - 8.;
            let mut right = panel;
            right.min.x = split + 8.;
            ui.painter().vline(split, panel.y_range(), egui::Stroke::new(1., theme::BORDER));
            self.canvas(&mut child(ui, "view", left), doc);
            self.properties(&mut child(ui, "study", right), doc, events, true);
            ui.advance_cursor_after_rect(panel);
        }
    }

    pub(crate) fn inspector_ui(&mut self, ui: &mut egui::Ui, doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>) {
        // Recovery controls are owned by the canvas, not two simultaneous
        // discard actions pointing at different scene nodes.
        let Some(doc) = doc else {
            ui.weak(t("preview.no_scene"));
            return;
        };
        self.bench.refresh(doc);
        if self.bench.study.as_ref().is_some_and(|study| study.check(doc).is_ok()) {
            self.properties(ui, doc, events, true);
        } else if self.pending() {
            ui.weak(t("surface_study.kept"));
        } else {
            ui.weak(t("surface_study.pick"));
        }
    }

    fn properties(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>, docked: bool) {
        ui.spacing_mut().interact_size.y = 26.;
        ui.spacing_mut().item_spacing = egui::vec2(6., 4.);
        let reserve = if ui.available_width() < 202. { 84. } else { 52. };
        let sticky = docked && ui.available_height() > reserve + 112.;
        if sticky {
            self.bench.header(ui, doc);
            ui.separator();
        }
        let body = |ui: &mut egui::Ui, this: &mut Self, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>| {
            if !sticky {
                this.bench.header(ui, doc);
                ui.separator();
            }
            this.bench.controls(ui, doc);
            if !sticky {
                this.footer(ui, doc, events);
            }
        };
        if docked {
            let height = if sticky { (ui.available_height() - reserve).max(8.) } else { ui.available_height() };
            egui::ScrollArea::vertical()
                .id_salt("study-controls")
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| body(ui, self, doc, events));
        } else {
            body(ui, self, doc, events);
        }
        if sticky {
            self.footer(ui, doc, events);
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        ui.separator();
        let preview = self.presented.as_ref().and_then(|seen| {
            let study = self.bench.study.as_ref()?;
            if !study.pending()
                || self.bench.original
                || seen.original
                || ui.ctx().cumulative_pass_nr().saturating_sub(seen.pass) > 1
                || doc.primary().and_then(|id| doc.object(id)) != Some(seen.target)
                || seen.material != study.edit
            {
                return None;
            }
            let (last, stage) = self.stage.as_ref()?;
            let mut scene = resolve(doc).ok()?;
            scene.material = study.edit;
            let key = studio::Key::new(doc, &mut scene, self.view.sample, self.view.lighting, study.maps.clone());
            if *last != key {
                return None;
            }
            Some(&stage.as_ref().ok()?.stage)
        });
        self.bench.footer(ui, doc, events, preview);
    }

    fn canvas(&mut self, ui: &mut egui::Ui, doc: &SceneDocument) {
        self.presented = None;
        let Ok(mut scene) = resolve(doc) else { return };
        let Some(target) = doc.primary().and_then(|id| doc.object(id)) else { return };
        let pending = self.pending();
        egui::Frame::new().fill(theme::INPUT_BG).inner_margin(egui::Margin::symmetric(5, 3)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.view.toolbar(ui, &mut self.bench.original, pending);
        });
        let draft = self.bench.study.as_ref().filter(|_| !self.bench.original);
        let maps = if let Some(study) = draft {
            scene.material = study.edit;
            study.maps.clone()
        } else {
            workbench::Maps::new()
        };
        let key = studio::Key::new(doc, &mut scene, self.view.sample, self.view.lighting, maps);
        if self.stage.as_ref().is_none_or(|(last, _)| last != &key) {
            let next = studio::Turntable::build(doc, &scene, &key);
            self.stage = Some((key, next));
        }
        let Some((_, stage)) = &mut self.stage else { return };
        let stage = match stage {
            Ok(stage) => stage,
            Err(error) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.colored_label(theme::ERROR, error.as_str());
                });
                return;
            }
        };
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2. || rect.height() < 2. {
            return;
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        if self.surface.has_gpu() {
            let response = ui
                .allocate_rect(rect, egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_hover_text(if self.view.lighting == Lighting::Scene { t("mat_studio.scene_hint") } else { t("preview.material_hint") });
            self.view.interact(ui, &response, dt);
            stage.update(doc, &scene, &self.view, rect.aspect_ratio());
            if (ui.is_rect_visible(rect) || pending) && self.surface.draw(ui, rect, &mut stage.stage.world).is_some() {
                return;
            }
        } else {
            stage.update(doc, &scene, &self.view, rect.aspect_ratio());
            ui.weak(Blocked::NoGpu.text());
        }
        self.presented =
            Some(Presented { pass: ui.ctx().cumulative_pass_nr(), target, material: scene.material, original: self.bench.original });
    }
}

fn child(ui: &mut egui::Ui, slug: &'static str, rect: egui::Rect) -> egui::Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(slug).max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}
