//! Arbitration for the scene canvas: a secondary press is a context click
//! until it crosses the flight threshold or a navigation key is used.
use super::{Pos2, Projection, SceneDocument, SceneEvent, SceneView, Vec2, Vec3, egui, spawn_point, surface_point};
use crate::scene::hierarchy::HierarchyPanel;

const FLY_THRESHOLD: f32 = 5.;

#[derive(Clone)]
struct Target {
    at: Pos2,
    hit: Vec3,
    node: Option<engine::NodeId>,
    selection: Vec<engine::NodeId>,
    revision: u64,
    scene: std::path::PathBuf,
}

impl SceneView {
    pub(super) fn interact(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        doc: &mut SceneDocument,
        hierarchy: &mut HierarchyPanel,
        events: &mut Vec<SceneEvent>,
    ) {
        self.keyboard = Some(response.id);
        self.check_shape(doc);
        if !ui.is_enabled() || !ui.input(|i| i.focused) {
            self.looking = false;
            self.secondary = None;
            self.candidate = None;
            self.marquee = None;
            self.cancel_drag(doc);
            self.undo_drag(doc);
            return;
        }
        let engaged = response.is_pointer_button_down_on() && ui.input(|i| i.pointer.any_pressed());
        if engaged || response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let popup = egui::Popup::is_any_open(ui.ctx());
        let keyboard = response.has_focus()
            && !popup
            && !self.wants_keyboard()
            && !ui.ctx().text_edit_focused()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
        let click = self.fly(ui, response, doc);
        self.keys(ui, response, doc, events);
        if !self.looking && self.secondary.is_none() && !popup {
            if self.shaping() {
                self.shape_mouse(ui, response, doc, events);
            } else if self.building() {
                self.build_mouse(ui, response, response.rect, doc);
            } else if self.painting() {
                self.paint_mouse(ui, response, response.rect, doc);
            } else {
                self.mouse(ui, response, response.rect, doc, events);
            }
        }
        let id = response.id.with("scene-point-menu");
        if click.is_some() || keyboard {
            let rect = response.rect;
            let at = click.unwrap_or_else(|| rect.center());
            let screen = Vec2::new(rect.width(), rect.height());
            let local = Vec2::new(at.x - rect.left(), at.y - rect.top());
            let camera = self.camera(doc);
            let node = if keyboard { doc.primary().cloned() } else { self.pick(doc, &camera, screen, local) };
            if let Some(selected) = &node {
                if !doc.selection().contains(selected) {
                    doc.select(selected.clone());
                }
            } else {
                // A background menu must never delete an unrelated selection.
                doc.clear_selection();
            }
            let (origin, ray) = camera.screen_to_ray(local, screen);
            let hit = surface_point(doc, camera.position, origin, ray, camera.far.max(1000.)).unwrap_or_else(|| spawn_point(origin, ray));
            let target =
                Target { at, hit, node, selection: doc.selection().to_vec(), revision: doc.revision(), scene: doc.path().to_owned() };
            ui.data_mut(|d| d.insert_temp(id, target));
            egui::Popup::open_id(ui.ctx(), id);
        }
        if !egui::Popup::is_id_open(ui.ctx(), id) {
            return;
        }
        let Some(target) = ui.data(|d| d.get_temp::<Target>(id)) else { return };
        if target.scene != doc.path() || target.revision != doc.revision() || target.selection != doc.selection() {
            egui::Popup::close_id(ui.ctx(), id);
            return;
        }
        egui::Popup::menu(response).id(id).at_position(target.at).open_memory(None).show(|ui| {
            hierarchy.canvas_menu(ui, doc, target.node.as_ref(), target.hit, events);
        });
    }

    fn fly(&mut self, ui: &egui::Ui, response: &egui::Response, doc: &SceneDocument) -> Option<Pos2> {
        if self.dragging.is_some() || self.candidate.is_some() || egui::Popup::is_any_open(ui.ctx()) {
            self.secondary = None;
            self.looking = false;
            return None;
        }
        if ui.input(|i| i.pointer.secondary_pressed() || i.pointer.middle_down())
            || (response.hovered() && ui.input(|i| i.smooth_scroll_delta.y != 0.))
        {
            self.flight = None;
        }
        let (pressed, down, released, pointer, delta, wheel, keys, shift, dt) = ui.input(|i| {
            let k = |key| if i.key_down(key) { 1. } else { 0. };
            let keys = Vec3::new(k(egui::Key::D) - k(egui::Key::A), k(egui::Key::E) - k(egui::Key::Q), k(egui::Key::W) - k(egui::Key::S));
            (
                i.pointer.secondary_pressed(),
                i.pointer.secondary_down(),
                i.pointer.secondary_released(),
                i.pointer.interact_pos(),
                i.pointer.delta(),
                // Alt and the wheel change the floor of a level that is being built.
                if self.building() && i.modifiers.alt { 0.0 } else { i.smooth_scroll_delta.y },
                keys,
                i.modifiers.shift,
                i.stable_dt.min(0.1),
            )
        });
        if pressed && (response.is_pointer_button_down_on() || response.secondary_clicked()) {
            self.secondary = ui.input(|i| i.pointer.press_origin()).or(pointer);
            self.looking = false;
        }
        if let Some(origin) = self.secondary {
            let travel = pointer.unwrap_or(origin) - origin;
            let moved = travel.length_sq() >= FLY_THRESHOLD * FLY_THRESHOLD;
            if !down {
                self.secondary = None;
                let click = released && !self.looking && !moved && pointer.is_some_and(|p| response.rect.contains(p));
                self.looking = false;
                return click.then_some(origin);
            }
            let flying = self.looking || moved || keys != Vec3::ZERO || wheel != 0.;
            if flying {
                let d = if self.looking { delta } else { travel };
                self.looking = true;
                self.cam.yaw -= d.x * 0.005;
                self.cam.pitch = (self.cam.pitch - d.y * 0.005).clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
                if keys != Vec3::ZERO {
                    let dir = self.cam.right() * keys.x + Vec3::Y * keys.y + self.cam.forward() * keys.z;
                    self.cam.pos += dir.normalize_or_zero() * self.cam.speed * if shift { 3. } else { 1. } * dt;
                }
                if wheel != 0. {
                    self.cam.speed = (self.cam.speed * 1.2f32.powf(wheel / 40.)).clamp(0.2, 500.);
                }
                ui.ctx().request_repaint();
            }
            return None;
        }
        if response.hovered() && wheel != 0. {
            if let Some(height) = self.camera(doc).ortho {
                self.projection = Projection::Ortho((height * 0.87f32.powf(wheel / 40.)).clamp(0.001, 1.0e6));
            } else {
                let shift = wheel / 40. * (self.cam.speed * 0.25).max(0.2);
                self.cam.pos += self.cam.forward() * shift;
                self.cam.distance = (self.cam.distance - shift).max(0.05);
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            let d = response.drag_delta();
            let k = self.cam.speed * 0.004;
            self.cam.pos += (-self.cam.right() * d.x + (self.cam.rotation() * Vec3::Y) * d.y) * k;
        }
        None
    }
}
