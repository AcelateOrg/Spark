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
            self.cancel_drag(doc);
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
            self.mouse(ui, response, response.rect, doc, events);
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
        let (pressed, down, released, pointer, delta, wheel, keys, shift, dt) = ui.input(|i| {
            let k = |key| if i.key_down(key) { 1. } else { 0. };
            let keys = Vec3::new(k(egui::Key::D) - k(egui::Key::A), k(egui::Key::E) - k(egui::Key::Q), k(egui::Key::W) - k(egui::Key::S));
            (
                i.pointer.secondary_pressed(),
                i.pointer.secondary_down(),
                i.pointer.secondary_released(),
                i.pointer.interact_pos(),
                i.pointer.delta(),
                i.smooth_scroll_delta.y,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::document::NewNode;
    use egui::{Event, Key, Modifiers, PointerButton, Rect};

    struct Canvas {
        ctx: egui::Context,
        view: SceneView,
        hierarchy: HierarchyPanel,
        doc: SceneDocument,
        id: engine::NodeId,
        screen: Rect,
    }

    impl Canvas {
        fn new() -> Self {
            let root = std::env::temp_dir();
            let mut doc = SceneDocument::new_scene(&root, &root.join("gestures.scene"));
            let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
            doc.select(id.clone());
            let mut view = SceneView::new();
            view.cam.pos = Vec3::Z * 10.;
            view.cam.yaw = 0.;
            view.cam.pitch = 0.;
            view.cam.distance = 10.;
            let mut canvas = Self {
                ctx: egui::Context::default(),
                view,
                hierarchy: HierarchyPanel::default(),
                doc,
                id,
                screen: Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.)),
            };
            canvas.draw(vec![]);
            canvas
        }

        fn draw(&mut self, events: Vec<Event>) {
            let commands = self.draw_events(events);
            assert!(commands.is_empty(), "{commands:?}");
        }

        fn draw_events(&mut self, events: Vec<Event>) -> Vec<SceneEvent> {
            let input = egui::RawInput { screen_rect: Some(self.screen), events, ..Default::default() };
            let mut commands = Vec::new();
            let mut out = self.ctx.run_ui(input, |ui| {
                let response = ui.allocate_rect(self.screen, egui::Sense::click_and_drag());
                self.view.interact(ui, &response, &mut self.doc, &mut self.hierarchy, &mut commands);
                self.view.overlay(ui, self.screen, &self.doc);
                self.view.shape_controls(ui, self.screen, &self.doc);
            });
            out.textures_delta.clear();
            commands
        }

        fn pointer(&mut self, button: PointerButton, pos: Pos2, pressed: bool) {
            self.draw(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            for pressed in [true, false] {
                self.draw(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
            }
        }

        fn position(&self) -> Vec3 {
            self.doc.world.scene[self.doc.object(&self.id).unwrap()].transform.position
        }
    }

    #[test]
    fn a_flat_parent_explains_the_blocked_drag_before_moving_any_selected_object() {
        let mut c = Canvas::new();
        let parent = c.doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        c.doc.reparent(std::slice::from_ref(&c.id), Some(&parent), None).unwrap();
        c.doc.set_property(&[parent], "transform.scale", spark_reflect::Value::Vec3([1., 0., 1.]), false).unwrap();
        let other = c.doc.create(&NewNode::sphere(), None, 3. * Vec3::Y).unwrap();
        c.doc.set_selection(vec![other, c.id.clone()]);
        c.view.space = crate::scene::gizmo::Space::Local;
        let before = c.doc.file_text().unwrap().0;
        let pos = c.screen.center() + egui::vec2(96., 0.);
        let events = c.draw_events(vec![
            Event::PointerMoved(pos),
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        ]);
        let reason = crate::i18n::tf("hierarchy.move_singular", &[("name", &c.doc.display_name(&c.id))]);
        assert_eq!(events, [SceneEvent::Error(reason)]);
        let moved = pos + egui::vec2(35., 0.);
        c.draw(vec![Event::PointerMoved(moved)]);
        c.pointer(PointerButton::Primary, moved, false);
        assert_eq!(c.doc.file_text().unwrap().0, before);
    }

    #[test]
    fn fast_primary_press_keeps_the_axis_and_escape_cancels_outside_the_view() {
        let mut c = Canvas::new();
        let start = c.screen.center() + egui::vec2(96., 0.);
        let moved = start + egui::vec2(20., 0.);
        c.pointer(PointerButton::Primary, start, true);
        c.draw(vec![Event::PointerMoved(moved)]);
        let fast = c.position();
        assert!(fast.x > 0. && fast.y == 0. && fast.z == 0., "{fast:?}");
        c.draw(vec![Event::PointerMoved(egui::pos2(920., 720.))]);
        c.key(Key::Escape, Modifiers::NONE);
        assert_eq!(c.position(), Vec3::ZERO);
        c.pointer(PointerButton::Primary, moved, false);
        c.pointer(PointerButton::Primary, start, true);
        for pixels in [4., 7., 12., 20.] {
            c.draw(vec![Event::PointerMoved(start + egui::vec2(pixels, 0.))]);
        }
        c.pointer(PointerButton::Primary, moved, false);
        assert!((c.position() - fast).length() < 0.0001);
        c.doc.undo().unwrap();
        assert_eq!(c.position(), Vec3::ZERO);
    }

    #[test]
    fn box_face_on_a_mirrored_sensor_is_one_edit_and_contact_survives_reload() {
        use engine::{Body, ColliderPart, PhysicsBackend, Quat, Shape};
        use spark_reflect::{ReflectField, Value};
        let mut c = Canvas::new();
        let parent = c.doc.create(&NewNode::Empty, None, Vec3::ZERO).unwrap();
        let id = c.id.clone();
        let sel = std::slice::from_ref(&id);
        c.doc.reparent(sel, Some(&parent), None).unwrap();
        c.doc.set_property(std::slice::from_ref(&parent), "transform.scale", Value::Vec3([-1.5, 1.2, 0.75]), false).unwrap();
        c.doc.set_property(&[parent], "transform.rotation", Value::Vec3([0., 0., 20.]), false).unwrap();
        c.doc.add_component(sel, "body", None).unwrap();
        c.doc.set_property(sel, "body.kind", Value::unit("static"), false).unwrap();
        c.doc.set_property(sel, "body.sensor", Value::Bool(true), false).unwrap();
        let parts = vec![
            ColliderPart { position: Vec3::NEG_Y * 1.8, ..Default::default() },
            ColliderPart { shape: Shape::Box { size: Vec3::new(3., 1., 2.) }, position: Vec3::Y, rotation: Quat::from_rotation_z(0.13) },
        ];
        c.doc.set_property(sel, "body.colliders", parts.to_val(), false).unwrap();
        c.doc.select(id.clone());
        let oid = c.doc.object(&id).unwrap();
        let object = c.doc.world.scene[oid].transform;
        let world = c.doc.world.scene.world_matrix(oid);
        let read = |c: &Canvas| c.doc.world.scene[oid].body.as_ref().unwrap().colliders.clone();
        let initial = read(&c);
        let at = |x| world.transform_point3(initial[1].position + initial[1].rotation * Vec3::X * x);
        let cam = c.view.camera(&c.doc);
        let pointer = |x| {
            let (p, _) = cam.world_to_screen(at(x), Vec2::new(800., 600.)).unwrap();
            egui::pos2(p.x, p.y)
        };
        c.draw(vec![]);
        // Open the real canvas toolbar and choose part 2 by its center, not the inspector list.
        let button = egui::pos2(95., 568.);
        c.pointer(PointerButton::Primary, button, true);
        c.pointer(PointerButton::Primary, button, false);
        assert!(c.view.shape.is_some());
        c.pointer(PointerButton::Primary, pointer(0.), true);
        c.pointer(PointerButton::Primary, pointer(0.), false);
        assert_eq!(read(&c), initial);
        let fixed = |part: &ColliderPart| {
            let Shape::Box { size } = part.shape else { panic!("not a box") };
            let edge = world.transform_point3(part.position - part.rotation * Vec3::X * (size.x * 0.5));
            assert!(edge.distance(at(-1.5)) < 0.001, "opposite face moved: {edge:?}");
            size.x
        };
        c.pointer(PointerButton::Primary, pointer(1.5), true);
        c.draw(vec![Event::PointerMoved(pointer(-2.))]);
        let clamped = fixed(&read(&c)[1]);
        assert!((0.009..=0.011).contains(&clamped), "{clamped}");
        c.key(Key::Escape, Modifiers::NONE);
        c.pointer(PointerButton::Primary, pointer(-2.), false);
        assert_eq!(read(&c), initial);
        assert!(c.view.shape.is_some(), "first Escape only cancels the gesture");
        c.pointer(PointerButton::Primary, pointer(1.5), true);
        for x in [1.75, 2., 2.25] {
            c.draw(vec![Event::PointerMoved(pointer(x))]);
            let current = read(&c);
            assert!((fixed(&current[1]) - (1.5 + x)).abs() < 0.002, "live size: {current:?}");
        }
        c.pointer(PointerButton::Primary, pointer(2.25), false);
        let edited = read(&c);
        assert_eq!(edited[0], initial[0]);
        assert_eq!(c.doc.world.scene[oid].transform, object);
        c.doc.undo().unwrap();
        assert_eq!(read(&c), initial);
        c.doc.redo().unwrap();
        assert_eq!(read(&c), edited);
        let root = std::env::temp_dir();
        let path = root.join(format!("spark-sensor-{}.scene", std::process::id()));
        c.doc.save_as(&path).unwrap();
        let mut loaded = SceneDocument::open(&root, &path).unwrap();
        std::fs::remove_file(path).unwrap();
        let sensor = loaded.object(&id).unwrap();
        let sensor_body = loaded.world.scene[sensor].body.as_ref().unwrap();
        assert!(sensor_body.sensor);
        assert!((fixed(&sensor_body.colliders[1]) - 3.75).abs() < 0.002);
        // Probe the new volume, beyond the original +X face. Rapier must
        // signal a sensor crossing, not a blocking physical collision.
        let probe = loaded.world.spawn_empty();
        loaded.world.scene[probe].transform.position = at(2.);
        loaded.world.scene[probe].body = Some(Body { shape: Shape::Sphere { radius: 0.04 }, ..Body::dynamic() });
        let mut backend = engine::physics::RapierBackend::new();
        backend.step(&mut loaded.world, 1. / 60.);
        assert!(
            loaded
                .world
                .physics()
                .events
                .iter()
                .any(|e| e.started && e.sensor && ((e.a == sensor && e.b == probe) || (e.a == probe && e.b == sensor)))
        );
    }

    #[test]
    fn short_click_opens_a_target_menu_but_flying_and_keyboard_motion_do_not() {
        let mut c = Canvas::new();
        let at = c.screen.center();
        let initial = c.view.camera(&c.doc);
        c.doc.clear_selection();
        c.pointer(PointerButton::Secondary, at, true);
        c.draw(vec![Event::PointerMoved(at + egui::vec2(2., 1.))]);
        c.pointer(PointerButton::Secondary, at, false);
        assert_eq!(c.view.camera(&c.doc), initial);
        assert_eq!(c.doc.primary(), Some(&c.id));
        assert!(egui::Popup::is_any_open(&c.ctx));
        c.key(Key::Escape, Modifiers::NONE);
        assert!(!egui::Popup::is_any_open(&c.ctx));

        let end = at + egui::vec2(26., -10.);
        c.pointer(PointerButton::Secondary, at, true);
        c.draw(vec![Event::PointerMoved(end)]);
        c.pointer(PointerButton::Secondary, end, false);
        assert_ne!(c.view.camera(&c.doc).rotation, initial.rotation);
        assert!(!egui::Popup::is_any_open(&c.ctx));
        c.pointer(PointerButton::Secondary, at, true);
        c.key(Key::W, Modifiers::NONE);
        c.pointer(PointerButton::Secondary, at, false);
        assert_ne!(c.view.camera(&c.doc).position, initial.position);
        assert!(!egui::Popup::is_any_open(&c.ctx));
        c.key(Key::F10, Modifiers::SHIFT);
        assert!(egui::Popup::is_any_open(&c.ctx));
        assert_eq!(c.doc.primary(), Some(&c.id));
    }
}
