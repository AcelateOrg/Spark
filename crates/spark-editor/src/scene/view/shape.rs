//! Edit collision geometry in the body's coordinates. The document is the
//! only live copy: preview, inspector, serialization and Rapier see one value.
//! The starting pose (including reflection/shear) is frozen for the gesture.

use super::{
    AXIS_COLORS, Camera, Color32, Command, Delta, Drag, DragTarget, Dragging, Gizmo, HOT, Handle, Mat4, NodeId, ObjectId, Quat, Rect,
    SceneDocument, SceneView, Stroke, Tool, Vec2, Vec3, egui, t, theme,
};
use engine::{Body, ColliderPart, Shape, ShapeHint};
use spark_reflect::ReflectField;

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const GRAB: f32 = 10.;
const MIN_SIZE: f32 = 0.01;

pub(super) struct Session {
    scene: std::path::PathBuf,
    node: NodeId,
    index: usize,
    restore: Tool,
}

fn selected(doc: &SceneDocument) -> Option<(&NodeId, ObjectId, &Body)> {
    let [id] = doc.selection() else { return None };
    let oid = doc.object(id)?;
    Some((id, oid, doc.world.scene[oid].body.as_ref()?))
}

/// Exact primitive conversions only. Single colliders use the decomposed
/// pose, compounds use the full affine basis. A terrain, a custom hull, a
/// sheared single shape or a nonuniformly stretched ball would change
/// geometry silently. Keep the inspector available for those cases.
fn single(doc: &SceneDocument, oid: ObjectId, body: &Body, world: Mat4) -> Option<ColliderPart> {
    let o = &doc.world.scene[oid];
    if o.terrain().is_some() {
        return None;
    }
    let raw = AXES.map(|axis| world.transform_vector3(axis));
    let [x, y, z] = raw.map(Vec3::normalize);
    if x.dot(y).abs().max(y.dot(z).abs()).max(x.dot(z).abs()) > 1e-5 {
        return None;
    }
    let (signed, _, _) = world.to_scale_rotation_translation();
    let scale = signed.abs();
    let mut position = Vec3::ZERO;
    let shape = if body.shape != Shape::Auto {
        body.shape
    } else if o.local_bounds().is_empty() {
        Shape::Sphere { radius: 0.5 }
    } else {
        let bounds = o.local_bounds();
        let mut size = bounds.size();
        position = bounds.center();
        match o.mesh.and_then(|m| doc.world.assets.mesh(m)).map_or(ShapeHint::Box, |m| m.shape) {
            ShapeHint::Custom => return None,
            ShapeHint::Box => Shape::Box { size },
            ShapeHint::Sphere => Shape::Sphere { radius: size.max_element() * 0.5 },
            ShapeHint::Cylinder => Shape::Cylinder { radius: size.x.max(size.z) * 0.5, height: size.y },
            ShapeHint::Plane => {
                // A plane has a half-metre slab *behind* its front surface.
                let s = size * scale;
                let axis = if s.y <= s.x && s.y <= s.z {
                    1
                } else if s.z <= s.x {
                    2
                } else {
                    0
                };
                size[axis] = 0.5 / scale[axis];
                position[axis] -= 0.25 / signed[axis];
                Shape::Box { size }
            }
        }
    };
    let shape = match shape {
        Shape::Box { size } => Shape::Box { size: size.max(Vec3::splat(MIN_SIZE) / scale) },
        Shape::Cylinder { .. } if (scale.x - scale.z).abs() <= 1e-5 * scale.x => shape,
        _ if scale.max_element() - scale.min_element() <= 1e-5 * scale.max_element() => shape,
        _ => return None,
    };
    Some(ColliderPart { shape, position, rotation: Quat::IDENTITY })
}

struct Frame {
    part: ColliderPart,
    world: Mat4,
    rigid: Quat,
    sensor: bool,
}

impl Frame {
    fn read(doc: &SceneDocument, index: usize) -> Option<Self> {
        let (_, oid, body) = selected(doc)?;
        let world = doc.world.scene.world_matrix(oid);
        if !world.is_finite() || world.determinant().abs() < 1e-12 {
            return None;
        }
        let part =
            if body.colliders.is_empty() && index == 0 { single(doc, oid, body, world)? } else { body.colliders.get(index)?.clone() };
        Some(Self { part, world, rigid: doc.world.scene.rigid_rotation(oid), sensor: body.sensor })
    }

    fn center(&self) -> Vec3 {
        self.world.transform_point3(self.part.position)
    }

    fn axes(&self) -> [Vec3; 3] {
        AXES.map(|a| self.world.transform_vector3(self.part.rotation * a))
    }

    fn size(&self) -> Vec3 {
        match self.part.shape {
            Shape::Auto => Vec3::ONE,
            Shape::Box { size } => size,
            Shape::Sphere { radius } => Vec3::splat(2. * radius),
            Shape::Capsule { radius, height } => Vec3::new(2. * radius, height.max(2. * radius), 2. * radius),
            Shape::Cylinder { radius, height } => Vec3::new(2. * radius, height, 2. * radius),
        }
    }

    /// Keep a face grip aligned to its real local axis, even under a
    /// rotated child of a nonuniformly scaled or mirrored parent.
    fn faces(&self, camera: &Camera, screen: Vec2) -> Vec<(Face, Vec2)> {
        let mut faces = Vec::with_capacity(6);
        let half = self.size() * 0.5;
        let center = self.center();
        let projected = camera.world_to_screen(center, screen).map(|p| p.0);
        for (axis, basis) in self.axes().into_iter().enumerate() {
            for sign in [-1., 1.] {
                if let Some((point, _)) = camera.world_to_screen(center + basis * (half[axis] * sign), screen)
                    && projected.is_none_or(|p| p.distance(point) > GRAB)
                {
                    faces.push((Face { axis, sign }, point));
                }
            }
        }
        faces
    }

    fn summary(&self) -> String {
        match self.part.shape {
            Shape::Box { size: s } => format!("{:.3} × {:.3} × {:.3}", s.x, s.y, s.z),
            Shape::Auto => "r 0.500".into(),
            Shape::Sphere { radius } => format!("r {radius:.3}"),
            Shape::Capsule { radius, height } | Shape::Cylinder { radius, height } => format!("r {radius:.3}  h {height:.3}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Face {
    axis: usize,
    sign: f32,
}

impl Face {
    fn resize(self, part: &mut ColliderPart, offset: Vec3, min: f32) {
        let Self { axis, sign } = self;
        let movement = (part.rotation.inverse() * offset)[axis] * sign;
        if movement == 0. {
            return;
        }
        if part.shape == Shape::Auto {
            part.shape = Shape::Sphere { radius: 0.5 };
        }
        let radial = |r: f32| (r + movement).max(min * 0.5);
        match &mut part.shape {
            Shape::Box { size } => {
                let old = size[axis];
                size[axis] = (old + movement).max(min);
                // Only the dragged face moves. Use the actual, clamped
                // size difference, or crossing the far face would shift it.
                part.position += part.rotation * AXES[axis] * (0.5 * sign * (size[axis] - old));
            }
            Shape::Sphere { radius } => *radius = radial(*radius),
            Shape::Capsule { radius, height } => {
                if axis == 1 {
                    *height = (*height + 2. * movement).max(min);
                } else {
                    *radius = radial(*radius);
                }
                *height = height.max(2. * *radius);
            }
            Shape::Cylinder { radius, height } => {
                if axis == 1 {
                    *height = (*height + 2. * movement).max(min);
                } else {
                    *radius = radial(*radius);
                }
            }
            Shape::Auto => unreachable!(),
        }
    }
}

pub(super) struct Start {
    node: NodeId,
    source: Vec<ColliderPart>,
    frame: Frame,
    index: usize,
    face: Option<Face>,
    pub(super) revision: u64,
}

impl Start {
    pub(super) fn command(&self, delta: Delta, applied: bool) -> Option<Command> {
        let mut part = self.frame.part.clone();
        match delta {
            Delta::Translate(world) => {
                let local = self.frame.world.inverse().transform_vector3(world);
                if let Some(face) = self.face {
                    let stretch = self.frame.axes()[face.axis].length();
                    face.resize(&mut part, local, MIN_SIZE.max(MIN_SIZE / stretch));
                } else {
                    part.position += local;
                }
            }
            Delta::Rotate { axis, angle } if angle != 0. => {
                let basis = self.frame.rigid;
                part.rotation = (basis.inverse() * Quat::from_axis_angle(axis, angle) * basis * part.rotation).normalize();
            }
            _ => {}
        }
        let mut parts = self.source.clone();
        if part != self.frame.part {
            if parts.is_empty() {
                parts.push(part);
            } else {
                parts[self.index] = part;
            }
        } else if !applied {
            // Merely clicking or staying in the first snap interval must
            // not convert a single shape into a compound or dirty the scene.
            return None;
        }
        Some(Command::SetProperty { node: self.node.clone(), path: "body.colliders".into(), value: parts.to_val() })
    }
}

impl SceneView {
    pub(super) fn finish_shape(&mut self) {
        if let Some(session) = self.shape.take() {
            self.tool = session.restore;
        }
    }

    pub(super) fn check_shape(&mut self, doc: &mut SceneDocument) {
        let Some(session) = &self.shape else { return };
        let same_scene = session.scene == doc.path();
        let current = |d: &Dragging| matches!(&d.target, DragTarget::Part(p) if p.revision == doc.revision());
        if !same_scene || self.dragging.as_ref().is_some_and(|d| !current(d)) || self.candidate.as_ref().is_some_and(|d| !current(d)) {
            // An outside edit or scene switch is not ours to undo.
            self.dragging = None;
            self.candidate = None;
            self.finish_shape();
        } else if doc.primary() != Some(&session.node) || Frame::read(doc, session.index).is_none() {
            self.candidate = None;
            self.cancel_drag(doc);
            self.finish_shape();
        }
    }

    pub(super) fn set_tool(&mut self, tool: Tool) {
        if tool == Tool::Select {
            self.finish_shape();
        }
        self.tool = tool;
    }

    pub(super) fn shape_gizmo(&self, doc: &SceneDocument, cam: &Camera, screen: Vec2) -> Option<Gizmo> {
        if self.tool == Tool::Scale {
            return None;
        }
        let frame = Frame::read(doc, self.shape.as_ref()?.index)?;
        let mut gizmo = Gizmo::new(frame.center(), frame.rigid * frame.part.rotation, self.effective_space(), cam, screen.y);
        gizmo.size *= self.gizmo_pixels / super::super::gizmo::GIZMO_PIXELS;
        Some(gizmo)
    }

    pub(super) fn shape_drag(&mut self, doc: &SceneDocument, cam: &Camera, screen: Vec2, mouse: Vec2) -> Option<Dragging> {
        let (id, _, body) = selected(doc)?;
        let mut index = self.shape.as_ref()?.index;
        let mut frame = Frame::read(doc, index)?;
        let (drag, face) = if self.tool == Tool::Scale {
            let face = frame
                .faces(cam, screen)
                .into_iter()
                .filter(|(_, p)| p.distance(mouse) <= GRAB)
                .min_by(|(_, a), (_, b)| a.distance_squared(mouse).total_cmp(&b.distance_squared(mouse)))
                .map(|(f, _)| f);
            if face.is_none() {
                let center = |p: Vec3| cam.world_to_screen(p, screen).map(|(px, _)| px.distance(mouse)).unwrap_or(f32::INFINITY);
                let mut best = center(frame.center());
                for (i, part) in body.colliders.iter().enumerate() {
                    let distance = center(frame.world.transform_point3(part.position));
                    if distance < best {
                        index = i;
                        best = distance;
                    }
                }
                if best > GRAB {
                    return None;
                }
                self.shape.as_mut()?.index = index;
                frame = Frame::read(doc, index)?;
            }
            let gizmo = Gizmo { origin: frame.center(), axes: frame.axes().map(Vec3::normalize), size: 1. };
            let handle = face.map_or(Handle::Center, |f| Handle::Axis(f.axis));
            (Drag::begin(Tool::Move, handle, gizmo, cam, screen, mouse)?, face)
        } else {
            let gizmo = self.shape_gizmo(doc, cam, screen)?;
            let handle = gizmo.hit(self.tool, cam, screen, mouse)?;
            (Drag::begin(self.tool, handle, gizmo, cam, screen, mouse)?, None)
        };
        let start = Start { node: id.clone(), source: body.colliders.clone(), frame, index, face, revision: doc.revision() };
        Some(Dragging { drag, target: DragTarget::Part(Box::new(start)), last: None, applied: false })
    }

    pub(super) fn shape_controls(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &SceneDocument) {
        use theme::icon;
        let Some((id, _, body)) = selected(doc) else { return };
        if rect.width() < 118. || rect.height() < 96. {
            return;
        }
        let index = self.shape.as_ref().map_or(0, |s| s.index);
        let frame = Frame::read(doc, index);
        let panel = Rect::from_min_size(rect.left_bottom() + egui::vec2(60., -50.), egui::vec2(rect.width() - 70., 40.));
        let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(panel).layout(egui::Layout::left_to_right(egui::Align::Center)));
        theme::overlay_frame().show(&mut bar, |ui| {
            let editing = self.shape.is_some();
            let title = t(if editing {
                "view_tools.finish"
            } else if body.colliders.is_empty() {
                "view_tools.edit_copy"
            } else {
                "view_tools.edit_shape"
            });
            let hint = t(if frame.is_none() {
                "view_tools.shape_unsupported"
            } else if body.colliders.is_empty() {
                "view_tools.copy_hint"
            } else {
                "view_tools.shape_hint"
            });
            let glyph = if editing { icon::CHECK } else { icon::BODY };
            let enabled = frame.is_some() && self.candidate.is_none() && self.dragging.is_none();
            let response = ui
                .add_enabled_ui(enabled, |ui| {
                    if panel.width() < 185. {
                        theme::icon_button(ui, glyph, editing, title)
                    } else {
                        theme::tool_button(ui, glyph, title, theme::ACCENT, hint)
                    }
                })
                .inner
                .on_disabled_hover_text(hint);
            if response.clicked() {
                if editing {
                    self.finish_shape();
                } else {
                    self.shape = Some(Session { scene: doc.path().to_owned(), node: id.clone(), index, restore: self.tool });
                    self.tool = Tool::Scale;
                }
                if let Some(id) = self.keyboard {
                    ui.memory_mut(|m| m.request_focus(id));
                }
            }
            if !editing {
                return;
            }
            let count = body.colliders.len();
            if count > 1 && ui.available_width() >= 95. {
                if theme::icon_button(ui, icon::ARROW_LEFT, false, t("view_tools.prev_part")).clicked()
                    && let Some(s) = &mut self.shape
                {
                    s.index = (index + count - 1) % count;
                }
                ui.label(format!("{}/{count}", index + 1));
                if theme::icon_button(ui, icon::ARROW_RIGHT, false, t("view_tools.next_part")).clicked()
                    && let Some(s) = &mut self.shape
                {
                    s.index = (index + 1) % count;
                }
            }
            if let Some(frame) = frame
                && ui.available_width() > 84.
            {
                ui.add(egui::Label::new(format!("{} {}", frame.summary(), t("view_tools.metres"))).truncate())
                    .on_hover_text(t("view_tools.shape_hint"));
            }
        });
    }

    pub(super) fn paint_shape(&self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument, cam: &Camera, screen: Vec2) {
        let Some(session) = &self.shape else { return };
        let Some(frame) = Frame::read(doc, session.index) else { return };
        let Some((_, _, body)) = selected(doc) else { return };
        let paint = ui.painter_at(rect);
        let point = |p: Vec2| rect.min + egui::vec2(p.x, p.y);
        let project = |p| cam.world_to_screen(p, screen).map(|(px, _)| point(px));
        let tint = if frame.sensor { Color32::from_rgb(228, 143, 255) } else { Color32::from_rgb(100, 235, 155) };
        let active = self.dragging.as_ref().and_then(|d| match &d.target {
            DragTarget::Part(start) => start.face,
            _ => None,
        });
        let faces = frame.faces(cam, screen);
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let hover = pointer.and_then(|m| {
            faces
                .iter()
                .filter(|(_, p)| point(*p).distance(m) <= GRAB)
                .min_by(|(_, a), (_, b)| point(*a).distance(m).total_cmp(&point(*b).distance(m)))
                .map(|(f, _)| *f)
        });
        let axes = frame.axes();
        let half = frame.size() * 0.5;
        if matches!(frame.part.shape, Shape::Box { .. }) {
            for axis in 0..3 {
                let edge = |i| axes[i] * half[i];
                let (u, v) = (edge((axis + 1) % 3), edge((axis + 2) % 3));
                for sign in [-1., 1.] {
                    let center = frame.center() + edge(axis) * sign;
                    let marked = self.tool == Tool::Scale && active.or(hover) == Some(Face { axis, sign });
                    let fill = if marked { HOT.gamma_multiply(0.35) } else { tint.gamma_multiply(0.055) };
                    if let Some(points) = [center - u - v, center + u - v, center + u + v, center - u + v]
                        .into_iter()
                        .map(project)
                        .collect::<Option<Vec<_>>>()
                    {
                        paint.add(egui::Shape::convex_polygon(points, fill, Stroke::NONE));
                    }
                }
            }
        }
        if self.tool != Tool::Scale {
            return;
        }
        for (i, part) in body.colliders.iter().enumerate() {
            if i != session.index
                && let Some(p) = project(frame.world.transform_point3(part.position))
            {
                paint.circle_filled(p, GRAB, theme::PANEL);
                paint.text(p, egui::Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(11.), theme::TEXT);
            }
        }
        if let Some(center) = project(frame.center()) {
            paint.circle_filled(center, GRAB, theme::PANEL);
            paint.circle_stroke(center, GRAB, Stroke::new(1.5, tint));
            paint.text(center, egui::Align2::CENTER_CENTER, (session.index + 1).to_string(), egui::FontId::proportional(11.), tint);
        }
        for (face, p) in faces {
            let hot = active.or(hover) == Some(face);
            let area = Rect::from_center_size(point(p), egui::Vec2::splat(if hot { 14. } else { 11. }));
            paint.rect_filled(area.expand(2.), 3., Color32::from_black_alpha(212));
            paint.rect_filled(area, 2., if hot { HOT } else { AXIS_COLORS[face.axis] });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::document::NewNode;

    #[test]
    fn a_single_primitive_is_materialized_only_on_edit_and_undo_restores_auto() {
        let root = std::env::temp_dir();
        let mut doc = SceneDocument::new_scene(&root, &root.join("auto-copy.scene"));
        let id = doc.create(&NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.add_component(std::slice::from_ref(&id), "body", None).unwrap();
        doc.select(id.clone());
        let (_, oid, body) = selected(&doc).unwrap();
        assert_eq!(body.shape, Shape::Auto);
        let start =
            Start { node: id, source: Vec::new(), frame: Frame::read(&doc, 0).unwrap(), index: 0, face: None, revision: doc.revision() };
        assert!(matches!(start.frame.part.shape, Shape::Box { .. }));
        assert!(start.command(Delta::Translate(Vec3::ZERO), false).is_none());
        doc.apply_continuous(start.command(Delta::Translate(Vec3::Y), false).unwrap()).unwrap();
        doc.end_interaction();
        let shape = &doc.world.scene[oid].body.as_ref().unwrap().colliders[0];
        assert_eq!(shape.position, Vec3::Y);
        assert_eq!(shape.shape, start.frame.part.shape);
        doc.undo().unwrap();
        let body = doc.world.scene[oid].body.as_ref().unwrap();
        assert!(body.colliders.is_empty());
        assert_eq!(body.shape, Shape::Auto);
    }

    #[test]
    fn radial_grips_and_caps_keep_valid_local_dimensions() {
        let x = Face { axis: 0, sign: -1. };
        let y = Face { axis: 1, sign: 1. };
        let mut part = ColliderPart { shape: Shape::Auto, position: Vec3::Y, ..Default::default() };
        x.resize(&mut part, Vec3::NEG_X * 0.25, MIN_SIZE);
        assert_eq!(part.shape, Shape::Sphere { radius: 0.75 });
        part.shape = Shape::Capsule { radius: 0.5, height: 2. };
        x.resize(&mut part, Vec3::NEG_X * 0.25, MIN_SIZE);
        y.resize(&mut part, Vec3::NEG_Y * 2., MIN_SIZE);
        assert_eq!(part.shape, Shape::Capsule { radius: 0.75, height: 1.5 });
        part.shape = Shape::Cylinder { radius: 0.5, height: 3. };
        y.resize(&mut part, Vec3::Y * 0.5, MIN_SIZE);
        assert_eq!(part.shape, Shape::Cylinder { radius: 0.5, height: 4. });
        assert_eq!(part.position, Vec3::Y);
    }
}
