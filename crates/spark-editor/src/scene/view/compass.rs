//! Camera-relative navigation, separate from the transform axis space.
use super::{AXIS_COLORS, Align2, Camera, Color32, Fly, FontId, Pos2, Rect, SceneDocument, SceneView, Stroke, Vec3, egui, t};
use std::f32::consts::{FRAC_PI_2, PI};

const ARM: f32 = 41.;
const TARGET: f32 = 13.;
const HALF: f32 = 56.;
const DIRECTIONS: [Vec3; 6] = [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z];
const NAMES: [&str; 6] = ["+X", "−X", "+Y", "−Y", "+Z", "−Z"];

#[derive(Clone, Copy, Default)]
pub(super) enum Projection {
    #[default]
    Scene,
    Perspective,
    Ortho(f32),
}

impl Fly {
    pub(super) fn pivot(&self) -> Vec3 {
        self.pos + self.forward() * self.distance
    }

    fn orbit(&mut self, yaw: f32, pitch: f32) {
        let center = self.pivot();
        self.yaw = yaw;
        self.pitch = pitch.clamp(-FRAC_PI_2, FRAC_PI_2);
        self.pos = center - self.forward() * self.distance;
    }

    fn align(&mut self, index: usize) {
        let same = self.forward().dot(-DIRECTIONS[index]) > 0.99999;
        let (yaw, pitch) = match index ^ usize::from(same) {
            0 => (FRAC_PI_2, 0.),
            1 => (-FRAC_PI_2, 0.),
            2 => (0., -FRAC_PI_2),
            3 => (0., FRAC_PI_2),
            4 => (0., 0.),
            _ => (PI, 0.),
        };
        self.orbit(yaw, pitch);
    }

    fn endpoints(&self, center: Pos2) -> [Pos2; 6] {
        let inverse = self.rotation().inverse();
        let projection = [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| {
            let v = inverse * axis;
            egui::vec2(v.x, -v.y)
        });
        let mut order = [0usize, 1, 2];
        order.sort_by(|&a, &b| projection[b].length_sq().total_cmp(&projection[a].length_sq()));
        let mut arms = [egui::Vec2::ZERO; 3];
        // Strong projections keep their exact directions. Fan out a near-
        // parallel arm to the closest free angle. Opposites stay opposite.
        for axis in order {
            let v = projection[axis];
            let angle = if v.length_sq() < 0.0001 { -PI * 0.25 } else { v.angle() };
            for step in 0..=90 {
                let delta = (step as f32).to_radians();
                let trial = egui::Vec2::angled(angle + delta);
                let other = egui::Vec2::angled(angle - delta);
                let free = |p: &egui::Vec2| arms.iter().all(|u| p.dot(*u).abs() < 0.76);
                if let Some(dir) = [trial, other].into_iter().find(free) {
                    arms[axis] = dir;
                    break;
                }
            }
        }
        std::array::from_fn(|i| center + arms[i / 2] * if i % 2 == 0 { ARM } else { -ARM })
    }
}

fn nearest(points: &[Pos2; 6], p: Pos2) -> Option<usize> {
    (0..points.len())
        .filter(|&i| p.distance_sq(points[i]) <= TARGET * TARGET)
        .min_by(|&a, &b| p.distance_sq(points[a]).total_cmp(&p.distance_sq(points[b])))
}

pub(super) fn height_per_distance(camera: &Camera) -> f32 {
    2. * (camera.fov.clamp(1., 179.).to_radians() * 0.5).tan()
}

impl SceneView {
    pub(super) fn toggle_projection(&mut self, camera: &Camera) {
        self.projection = match camera.ortho {
            Some(height) => {
                let pivot = self.cam.pivot();
                self.cam.distance = (height / height_per_distance(camera)).max(camera.near * 1.1);
                self.cam.pos = pivot - self.cam.forward() * self.cam.distance;
                Projection::Perspective
            }
            None => Projection::Ortho((self.cam.distance * height_per_distance(camera)).max(0.001)),
        };
    }

    pub(super) fn orientation_gizmo(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &SceneDocument) {
        if rect.width() < 210. || rect.height() < 178. {
            return;
        }
        let center = egui::pos2(rect.right() - HALF - 10., rect.top() + 52. + HALF);
        let pad = Rect::from_center_size(center, egui::Vec2::splat(HALF * 2.));
        let hit = ui.interact(pad, ui.id().with("viewport-orientation-gizmo"), egui::Sense::click_and_drag());
        let points = self.cam.endpoints(center);
        let pointer = hit.hover_pos().or_else(|| hit.interact_pointer_pos());
        let hot = pointer.and_then(|pos| nearest(&points, pos));
        let middle = pointer.is_some_and(|p| p.distance(center) <= TARGET);
        let camera = self.camera(doc);
        let paint = ui.painter_at(rect);
        paint.circle_filled(center, HALF, Color32::from_black_alpha(if hit.hovered() { 184 } else { 114 }));
        for (i, end) in points.iter().enumerate() {
            paint.line_segment([center, *end], Stroke::new(1.7, AXIS_COLORS[i / 2]));
        }
        for (i, &end) in points.iter().enumerate() {
            let color = AXIS_COLORS[i / 2];
            let hot = hot == Some(i);
            // The positive direction is filled, the negative one hollow:
            // direction stays legible when the scene is desaturated.
            let (back, ink) = if i % 2 == 0 { (color, crate::theme::AXIS_INK) } else { (crate::theme::AXIS_INK, Color32::WHITE) };
            paint.circle_filled(end, 11.5, back);
            paint.circle_stroke(end, 11.5, Stroke::new(if hot { 2. } else { 1.5 }, if hot { Color32::WHITE } else { color }));
            paint.text(end, Align2::CENTER_CENTER, NAMES[i], FontId::proportional(12.), ink);
        }
        paint.circle_filled(center, TARGET, Color32::from_gray(if middle { 96 } else { 28 }));
        let label = if camera.ortho.is_some() { "O" } else { "P" };
        paint.text(center, Align2::CENTER_CENTER, label, FontId::proportional(13.), Color32::WHITE);
        if hit.dragged_by(egui::PointerButton::Primary) {
            let d = hit.drag_delta();
            self.cam.orbit(self.cam.yaw - d.x * 0.009, self.cam.pitch - d.y * 0.009);
        } else if hit.clicked() {
            if let Some(i) = hot {
                self.cam.align(i);
            } else if middle {
                self.toggle_projection(&camera);
            }
            ui.ctx().request_repaint();
        }
        let tip =
            hot.map_or_else(|| t("view_tools.compass_hint").to_owned(), |i| format!("{} · {}", NAMES[i], t("view_tools.compass_axis")));
        hit.on_hover_text(tip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::Vec2;

    #[test]
    fn all_six_target_edges_are_selectable_even_at_an_axis_singularity() {
        let center = Pos2::ZERO;
        let mut fly = Fly::default();
        for yaw in [0., 0.00001, 0.236, PI * 0.25, 1.14, FRAC_PI_2, PI] {
            for pitch in [0., 0.1, 0.61, 1.3, FRAC_PI_2, -FRAC_PI_2] {
                fly.orbit(yaw, pitch);
                let tips = fly.endpoints(center);
                assert_eq!(nearest(&tips, center), None);
                for (i, &tip) in tips.iter().enumerate() {
                    for edge in [egui::Vec2::X, egui::Vec2::Y, -egui::Vec2::X, -egui::Vec2::Y] {
                        assert_eq!(nearest(&tips, tip + edge * (TARGET - 0.01)), Some(i), "{yaw}, {pitch}, {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn compass_orbits_the_focused_point_without_changing_its_screen_scale() {
        let root = std::env::temp_dir();
        let mut doc = SceneDocument::new_scene(&root, &root.join("compass.scene"));
        let center = Vec3::new(4., -12., 3.);
        let node = doc.create(&crate::scene::document::NewNode::cube(), None, center).unwrap();
        let mut view = SceneView::new();
        view.focus(&doc, &node);
        let original = doc.world.scene.camera;
        let radius = view.cam.distance;
        let pixels = Vec2::new(900., 540.);
        for (axis, direction) in DIRECTIONS.into_iter().enumerate() {
            for _ in 0..2 {
                let requested = -direction;
                let expected = if view.cam.forward().dot(requested) > 0.99999 { -requested } else { requested };
                view.cam.align(axis);
                assert!(view.cam.forward().dot(expected) > 0.99999);
                let before = view.camera(&doc);
                view.toggle_projection(&before);
                let camera = view.camera(&doc);
                assert!((view.cam.distance - radius).abs() < 0.0001);
                assert!((view.cam.pivot() - center).length() < 0.0001);
                let projected = camera.world_to_screen(center, pixels).unwrap().0;
                assert!((projected - pixels * 0.5).length() < 0.002);
                let scale = |c: &Camera| crate::scene::gizmo::world_per_pixels(c, pixels.y, center, 96.);
                assert!((scale(&before) - scale(&camera)).abs() < 0.0001);
                assert_eq!(doc.world.scene.camera, original);
            }
        }
    }
}
