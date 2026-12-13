//! Material Workbench: try a finish against the selected scene's lighting,
//! then apply the field-level delta as one undoable edit.
mod stage;
mod workbench;

use std::time::Instant;

use eframe::egui;
use eframe::egui_wgpu;
use engine::{Color, Material, MeshSource, Quat, Sky, Sun, Vec3};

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
    // The node's own shape where it has one: a cube or an imported mesh is as good a sphere for a material.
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

/// How far the turntable camera sits from the shape, so that a 0.5 m sphere nearly fills the panel.
const DISTANCE: f32 = 2.2;
/// Vertical field of view of the preview camera, in degrees.
const FOV: f32 = 40.0;

/// The turntable camera around the shape.
#[derive(Clone, Copy, Debug)]
struct Orbit {
    yaw: f32,
    pitch: f32,
    dist: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Self { yaw: 0.5, pitch: -0.25, dist: DISTANCE }
    }
}

/// One turntable per workspace. The approved scene and the local study are
/// separate; switching tabs or playing never mutates (or loses) the draft.
pub struct MaterialPreview {
    surface: Surface,
    shape: Option<Shape>,
    spin: bool,
    orbit: Orbit,
    stage: Option<(stage::Key, Result<stage::Stage, String>)>,
    bench: workbench::Workbench,
    last_frame: Instant,
}

impl Default for MaterialPreview {
    fn default() -> Self {
        Self {
            surface: Surface::default(),
            shape: None,
            spin: false,
            orbit: Orbit::default(),
            stage: None,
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

    pub fn ui(&mut self, ui: &mut egui::Ui, mut doc: Option<&mut SceneDocument>, events: &mut Vec<SceneEvent>) {
        if !self.bench.prepare(ui, doc.as_deref_mut()) {
            self.stage = None;
            return;
        }
        let Some(doc) = doc else { return };
        let Ok(scene) = resolve(doc) else { return };
        let panel = ui.available_rect_before_wrap();
        if panel.width() < 480. || panel.height() < 210. {
            // A previously docked preview may still be beside Inspector. Keep
            // every action reachable there without squeezing the renderer away.
            egui::ScrollArea::vertical().id_salt("study-stack").show(ui, |ui| {
                self.bench.header(ui);
                self.toolbar(ui, scene.shape);
                let height = (ui.available_width() * 0.72).clamp(128., 220.);
                let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), height));
                let mut preview = child(ui, "view", rect);
                ui.advance_cursor_after_rect(preview.max_rect());
                let valid = self.draw(&mut preview, doc, scene);
                self.footer(ui, doc, events, valid);
                ui.separator();
                self.bench.controls(ui, doc);
            });
            return;
        }

        let split = panel.right() - (panel.width() * 0.34).clamp(212., 310.);
        let mut left = panel;
        left.max.x = split - 8.;
        let mut right = panel;
        right.min.x = split + 8.;
        ui.painter().vline(split, panel.y_range(), egui::Stroke::new(1., theme::BORDER));
        let mut preview = child(ui, "view", left);
        self.toolbar(&mut preview, scene.shape);
        let mut controls = child(ui, "study", right);
        self.bench.header(&mut controls);
        controls.separator();
        let footer_height = if right.width() < 244. { 64. } else { 42. };
        let scroll_height = (controls.available_height() - footer_height).max(12.);
        egui::ScrollArea::vertical()
            .id_salt("study-controls")
            .max_height(scroll_height)
            .auto_shrink([false, false])
            .show(&mut controls, |ui| self.bench.controls(ui, doc));
        let valid = self.draw(&mut preview, doc, scene);
        controls.separator();
        self.footer(&mut controls, doc, events, valid);
        ui.advance_cursor_after_rect(panel);
    }

    fn footer(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>, valid: bool) {
        let approved = self.stage.as_ref().and_then(|(_, stage)| stage.as_ref().ok()).filter(|_| valid);
        self.bench.footer(ui, doc, events, approved);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, default_shape: Shape) {
        let picked = self.shape.unwrap_or(default_shape);
        let mut shape = picked;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut shape, Shape::Sphere, t("preview.shape_sphere"));
            ui.selectable_value(&mut shape, Shape::Quad, t("preview.shape_quad"));
            if theme::icon_button(ui, theme::icon::SPIN, self.spin, t("preview.spin")).clicked() {
                self.spin = !self.spin;
            }
            if theme::icon_button(ui, theme::icon::CAMERA_RESET, false, t("preview.reset")).clicked() {
                self.orbit = Orbit::default();
                self.spin = false;
            }
        });
        if shape != picked {
            self.shape = Some(shape);
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, doc: &SceneDocument, mut shown: MaterialScene) -> bool {
        shown.shape = self.shape.unwrap_or(shown.shape);
        let draft = self.bench.study.as_ref().filter(|_| !self.bench.original);
        if let Some(study) = draft {
            shown.material = study.edit;
        }
        let replacement = draft.and_then(|s| s.replacement.as_ref());
        let key = stage::Key::of(doc, &shown, replacement);
        if self.stage.as_ref().is_none_or(|(last, _)| last != &key) {
            self.stage = Some((key, stage::Stage::build(doc, &shown, replacement)));
        }
        let Some((_, stage)) = &mut self.stage else {
            return false;
        };
        let stage = match stage {
            Ok(stage) => stage,
            Err(error) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.colored_label(theme::ERROR, error.as_str());
                });
                return false;
            }
        };
        stage.update(doc, &shown);
        if !self.surface.has_gpu() {
            ui.weak(Blocked::NoGpu.text());
            return true;
        }

        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2. || rect.height() < 2. {
            return false;
        }
        if !ui.is_rect_visible(rect) {
            return true;
        }
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag()).on_hover_text(t("preview.material_hint"));
        if response.dragged_by(egui::PointerButton::Primary) {
            let d = response.drag_delta();
            self.orbit.yaw -= d.x * 0.01;
            self.orbit.pitch = (self.orbit.pitch - d.y * 0.01).clamp(-1.45, 1.45);
        }
        if self.spin && !response.dragged() {
            self.orbit.yaw += dt * 0.6;
        }
        if self.spin {
            ui.ctx().request_repaint();
        }
        let orbit = self.orbit;
        let rotation = Quat::from_rotation_y(orbit.yaw) * Quat::from_rotation_x(orbit.pitch);
        let camera = &mut stage.world.scene.camera;
        camera.rotation = rotation;
        camera.position = rotation * Vec3::new(0.0, 0.0, orbit.dist * (rect.height() / rect.width()).max(1.));
        camera.fov = FOV;
        camera.near = (orbit.dist * 0.01).max(0.001);
        camera.far = orbit.dist * 8.;
        self.surface.draw(ui, rect, &mut stage.world).is_none()
    }
}

fn child(ui: &mut egui::Ui, slug: &'static str, rect: egui::Rect) -> egui::Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(slug).max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::document::NewNode;
    use engine::material::BlendMode;
    use spark_reflect::Value;

    fn document(tag: &str) -> SceneDocument {
        let root = crate::preview::fixtures::temp_dir(tag);
        SceneDocument::new_scene(&root, &root.join("scenes/one.scene"))
    }

    #[test]
    fn the_preview_rebuilds_when_a_material_field_changes() {
        let mut doc = document("material-fields");
        let node = doc.create(&NewNode::sphere(), None, Vec3::ZERO).unwrap();
        doc.select(node.clone());
        let first = resolve(&doc).unwrap();
        assert_eq!(first.shape, Shape::Sphere, "the node's own shape is the one shown");
        assert_eq!(first.material, Material::default(), "a new node starts with the default material");

        let one = std::slice::from_ref(&node);
        doc.set_property(one, "material.color", Value::Color([0.25, 0.5, 1.0, 1.0]), false).unwrap();
        let colored = resolve(&doc).unwrap();
        assert_eq!(colored.material.color, Color::rgba(0.25, 0.5, 1.0, 1.0));

        doc.set_property(one, "material.pbr", Value::Bool(true), false).unwrap();
        doc.set_property(one, "material.metallic", Value::Float(0.9), false).unwrap();
        let metal = resolve(&doc).unwrap();
        assert!(metal.material.pbr, "pbr is what makes metallic mean anything");
        assert!((metal.material.metallic - 0.9).abs() < 1e-6, "{}", metal.material.metallic);
        assert_eq!(metal.material.color, colored.material.color, "one field changes at a time");

        doc.set_property(one, "material.emissive", Value::Color([1.0, 0.5, 0.0, 1.0]), false).unwrap();
        assert_eq!(resolve(&doc).unwrap().material.emissive, Color::rgb(1.0, 0.5, 0.0));

        doc.set_property(one, "material.blend", Value::unit("alpha"), false).unwrap();
        assert_eq!(resolve(&doc).unwrap().material.blend, BlendMode::Alpha);

        doc.set_property(one, "material.unlit", Value::Bool(true), false).unwrap();
        assert!(resolve(&doc).unwrap().material.unlit);

        // The lighting is the scene's own, not a preview default.
        doc.set_environment("sun.intensity", Value::Float(2.5), false).unwrap();
        doc.set_environment("ambient", Value::Color([0.1, 0.2, 0.3, 1.0]), false).unwrap();
        let lit = resolve(&doc).unwrap();
        assert_eq!(lit.sun.intensity, 2.5);
        assert_eq!(lit.ambient, Color::rgb(0.1, 0.2, 0.3));
    }

    #[test]
    fn nothing_selected_says_so() {
        let doc = document("material-empty");
        assert_eq!(resolve(&doc).unwrap_err(), Blocked::NoSelection);
    }
}
