//! The others in the view: what they have selected and where they look from.

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Stroke};
use engine::{NodeId, Quat, Vec3};
use spark_collab::Camera;

use super::{BOX_EDGES, Fly, Projection, SceneView, box_corners, terrain_bounds};
use crate::scene::document::SceneDocument;
use crate::theme;

/// How far away the corners of a camera marker are.
const REACH: f32 = 0.9;

fn tag(painter: &Painter, at: Pos2, name: &str, colour: Color32) {
    let ink = if colour.r() as u32 + colour.g() as u32 + colour.b() as u32 > 380 { Color32::BLACK } else { Color32::WHITE };
    let text = painter.layout_no_wrap(name.to_owned(), FontId::proportional(11.5), ink);
    let place = Align2::CENTER_BOTTOM.anchor_size(at - egui::vec2(0.0, 4.0), text.size());
    painter.rect_filled(place.expand2(egui::vec2(4.0, 1.0)), theme::RADIUS, colour);
    painter.galley(place.min, text, ink);
}

/// The corners of what is drawn around a node.
fn outline(doc: &SceneDocument, id: &NodeId) -> Option<[Vec3; 8]> {
    let object = doc.object(id)?;
    if let Some(bounds) = terrain_bounds(doc, object) {
        return Some(bounds.corners());
    }
    let bounds = doc.world.scene[object].local_bounds();
    let place = doc.world.scene.world_matrix(object);
    let (min, max) = if bounds.is_empty() { (Vec3::splat(-0.25), Vec3::splat(0.25)) } else { (bounds.min, bounds.max) };
    Some(box_corners(min, max).map(|p| place.transform_point3(p)))
}

impl SceneView {
    pub(super) fn paint_peers(
        &self,
        painter: &Painter,
        doc: &SceneDocument,
        project: &dyn Fn(Vec3) -> Option<Pos2>,
        segment: &dyn Fn(Vec3, Vec3, Stroke),
    ) {
        if self.clean {
            return;
        }
        for peer in doc.peers() {
            for id in peer.selected.iter().filter(|id| !doc.masked(id)) {
                let Some(corners) = outline(doc, id) else { continue };
                for (a, z) in BOX_EDGES {
                    segment(corners[a], corners[z], Stroke::new(1.5, peer.colour));
                }
                let top = corners.iter().filter_map(|c| project(*c)).min_by(|a, b| a.y.total_cmp(&b.y));
                if let Some(top) = top {
                    tag(painter, top, &peer.name, peer.colour);
                }
            }
            let Some(camera) = &peer.camera else { continue };
            // Looking along with someone, their marker would be all there is to see.
            if self.along.is_some() && self.cam.pos.distance(Vec3::from(camera.pos)) < 0.5 {
                continue;
            }
            let eye = Vec3::from(camera.pos);
            let turn = Quat::from_euler(engine::EulerRot::YXZ, camera.yaw, camera.pitch, camera.roll);
            let corner = |x: f32, y: f32| eye + turn * (Vec3::new(x * 0.55, y * 0.34, -1.0) * REACH);
            let frame = [corner(-1.0, 1.0), corner(1.0, 1.0), corner(1.0, -1.0), corner(-1.0, -1.0)];
            let stroke = Stroke::new(2.0, peer.colour);
            for (at, point) in frame.iter().enumerate() {
                segment(eye, *point, stroke);
                segment(*point, frame[(at + 1) % 4], stroke);
            }
            segment(corner(-0.3, 1.0), corner(0.0, 1.4), stroke);
            segment(corner(0.0, 1.4), corner(0.3, 1.0), stroke);
            if let Some(at) = project(eye) {
                painter.circle_filled(at, 4.0, peer.colour);
                tag(painter, at - egui::vec2(0.0, 6.0), &peer.name, peer.colour);
            }
        }
    }

    /// What the others are told about this view.
    pub(crate) fn seen_from(&self, _doc: &SceneDocument) -> Camera {
        let Fly { pos, yaw, pitch, roll, .. } = self.cam;
        let ortho = if let Projection::Ortho(height) = self.projection { Some(height) } else { None };
        Camera { pos: pos.to_array(), yaw, pitch, roll, ortho }
    }

    fn view_of(&self, camera: &Camera) -> (Fly, Projection) {
        let to = Fly { pos: Vec3::from(camera.pos), yaw: camera.yaw, pitch: camera.pitch, roll: camera.roll, ..self.cam };
        let flat = matches!(self.projection, Projection::Ortho(_));
        let projection = match camera.ortho {
            Some(height) => Projection::Ortho(height.max(0.01)),
            None if flat => Projection::Perspective,
            None => self.projection,
        };
        (to, projection)
    }

    /// Goes once to where someone looks from.
    pub(crate) fn go_to_person(&mut self, camera: &Camera) {
        let (to, projection) = self.view_of(camera);
        self.go_to(to, projection);
    }

    /// Looks along with someone. `false` = the person moved the view, that ends it.
    pub(crate) fn look_along(&mut self, camera: &Camera) -> bool {
        match &self.along {
            Some(last) if !last.same_pose(&self.cam) => {
                self.along = None;
                return false;
            }
            Some(_) => {}
            None => self.leave_camera(false),
        }
        self.flight = None;
        self.follow = None;
        let (to, projection) = self.view_of(camera);
        // The others send a few times a second; the way between is smoothed.
        let near = self.cam.pos.distance(to.pos) < 0.002 && (self.cam.yaw - to.yaw).abs() + (self.cam.pitch - to.pitch).abs() < 0.001;
        let step = if near || self.along.is_none() { 1.0 } else { 0.35 };
        let turn = (to.yaw - self.cam.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
        self.cam.pos = self.cam.pos.lerp(to.pos, step);
        self.cam.yaw += turn * step;
        self.cam.pitch += (to.pitch - self.cam.pitch) * step;
        self.cam.roll += (to.roll - self.cam.roll) * step;
        self.projection = projection;
        self.along = Some(self.cam);
        true
    }

    pub(crate) fn stop_looking_along(&mut self) {
        self.along = None;
    }
}
