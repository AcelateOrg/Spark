//! Shaping a level from solids in the scene view: draw a form on any surface, pull its faces, move points and edges, cut
//! it with a line and paint single faces.
//!
//! A drag changes the live component; when the button goes up it becomes one undoable edit.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};
use engine::command::{Command, ComponentState, NodeDoc};
use engine::solid::{self, SharedShape, Solid, SolidMode, SolidPaint, SolidShape};
use engine::{Body, Camera, Color, Mat3, Mat4, NodeId, ObjectId, Quat, Vec2, Vec3};

use super::{SceneView, clip_segment};
use crate::i18n::t;
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

/// How near the pointer takes a point or an edge, in pixels.
const GRAB: f32 = 11.0;
const FAR: f32 = 1e4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Draw,
    Faces,
    Points,
    Knife,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    Box,
    Cylinder,
    Cone,
    Sphere,
    Wedge,
    Stairs,
    Arch,
}

const FORMS: [(Form, &str, &str); 7] = [
    (Form::Box, "solids.box", "Box"),
    (Form::Cylinder, "solids.cylinder", "Cylinder"),
    (Form::Cone, "solids.cone", "Cone"),
    (Form::Sphere, "solids.sphere", "Ball"),
    (Form::Wedge, "solids.wedge", "Ramp"),
    (Form::Stairs, "solids.stairs", "Stairs"),
    (Form::Arch, "solids.arch", "Arch"),
];

/// What a form that is drawn on another solid becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meaning {
    /// Out of the wall: a new solid; into the wall: a hole.
    Auto,
    Join,
    Cut,
}

/// The surface a form is drawn on: x and z lie in it, y looks out of it.
#[derive(Clone)]
struct Ground {
    frame: Mat4,
    /// The solid it belongs to.
    on: Option<NodeId>,
}

impl Ground {
    fn new(point: Vec3, normal: Vec3, on: Option<NodeId>) -> Self {
        let (u, _) = SolidShape::texture_axes(normal);
        // The grid is that of the world, whatever was hit.
        let turn = Mat4::from_mat3(Mat3::from_cols(u, normal, u.cross(normal)));
        Self { frame: Mat4::from_translation(normal * point.dot(normal)) * turn, on }
    }

    fn normal(&self) -> Vec3 {
        self.frame.y_axis.truncate()
    }

    fn at(&self, p: Vec2, h: f32) -> Vec3 {
        self.frame.transform_point3(Vec3::new(p.x, h, p.y))
    }

    fn meet(&self, (origin, dir): (Vec3, Vec3)) -> Option<Vec2> {
        let inverse = self.frame.inverse();
        let (o, d) = (inverse.transform_point3(origin), inverse.transform_vector3(dir));
        let t = -o.y / d.y;
        (t.is_finite() && t > 0.0 && t < FAR).then(|| Vec2::new(o.x + d.x * t, o.z + d.z * t))
    }
}

enum Drag {
    /// The outline on the ground, while the button is held.
    Base { ground: Ground, from: Vec2, to: Vec2 },
    /// The height follows the pointer until the next click.
    Height { ground: Ground, from: Vec2, to: Vec2, height: f32, start: f32 },
    /// Faces or points on the way from where they were.
    Move { before: SharedShape, points: Vec<u32>, faces: Vec<usize>, pull: bool, start: Vec3, way: Way, moved: Vec3 },
    /// The first end of a cut and the face it is on.
    Cut { face: usize, from: Vec3 },
}

/// Where the pointer may take something.
#[derive(Clone, Copy)]
enum Way {
    Line(Vec3),
    Plane(Vec3),
}

/// Settings and state of the tool.
pub(super) struct Shaper {
    open: bool,
    tool: Tool,
    form: Form,
    meaning: Meaning,
    step: f32,
    sides: u32,
    /// Quarter turns of a new form.
    turn: u32,
    /// The knife takes away what is right of the line.
    slice: bool,
    amount: f32,
    /// The solid whose faces are chosen.
    node: Option<NodeId>,
    faces: Vec<usize>,
    drag: Option<Drag>,
    /// Where the panels are: clicks between their buttons do not reach the scene.
    covers: Vec<Rect>,
}

impl Default for Shaper {
    fn default() -> Self {
        Self {
            open: false,
            tool: Tool::Draw,
            form: Form::Box,
            meaning: Meaning::Auto,
            step: 0.25,
            sides: 16,
            turn: 0,
            slice: false,
            amount: 0.25,
            node: None,
            faces: Vec::new(),
            drag: None,
            covers: Vec::new(),
        }
    }
}

fn solid_of(doc: &SceneDocument, oid: ObjectId) -> Option<&Solid> {
    doc.world.scene.get(oid)?.solid.as_ref()
}

/// The solid that is chosen.
fn chosen(doc: &SceneDocument) -> Option<(NodeId, ObjectId)> {
    let id = doc.primary()?;
    let oid = doc.object(id)?;
    solid_of(doc, oid).map(|_| (id.clone(), oid))
}

fn ray(cam: &Camera, rect: Rect, p: Pos2) -> (Vec3, Vec3) {
    cam.screen_to_ray(Vec2::new(p.x - rect.min.x, p.y - rect.min.y), Vec2::new(rect.width(), rect.height()))
}

fn snapped(v: f32, step: f32) -> f32 {
    if step > 0.0 { (v / step).round() * step } else { v }
}

/// How far along a line the point is that is nearest to a ray.
fn along(start: Vec3, way: Vec3, (origin, dir): (Vec3, Vec3)) -> Option<f32> {
    let between = start - origin;
    let (b, d, e) = (way.dot(dir), way.dot(between), dir.dot(between));
    let k = 1.0 - b * b;
    let t = (b * e - d) / k;
    (k > 1e-4 && t.is_finite() && t.abs() < FAR).then_some(t)
}

/// Lines and faces of the world on the screen.
struct Ink<'a> {
    painter: egui::Painter,
    cam: &'a Camera,
    rect: Rect,
}

impl Ink<'_> {
    fn at(&self, p: Vec3) -> Option<Pos2> {
        let (p, _) = self.cam.world_to_screen(p, Vec2::new(self.rect.width(), self.rect.height()))?;
        Some(Pos2::new(self.rect.min.x + p.x, self.rect.min.y + p.y))
    }

    fn line(&self, a: Vec3, b: Vec3, stroke: Stroke) {
        if let Some((a, b)) = clip_segment(self.cam, a, b)
            && let (Some(a), Some(b)) = (self.at(a), self.at(b))
        {
            self.painter.line_segment([a, b], stroke);
        }
    }

    fn edges(&self, shape: &SolidShape, m: &Mat4, stroke: Stroke) {
        for (a, b) in edges(shape) {
            let at = |i: u32| m.transform_point3(shape.points[i as usize]);
            self.line(at(a), at(b), stroke);
        }
    }

    fn face(&self, shape: &SolidShape, face: usize, m: &Mat4, color: Color32) {
        let mut mesh = egui::Mesh::default();
        for t in shape.triangles(face) {
            let Some(points) = t.iter().map(|i| self.at(m.transform_point3(shape.points[*i as usize]))).collect::<Option<Vec<_>>>() else {
                continue;
            };
            let first = mesh.vertices.len() as u32;
            points.into_iter().for_each(|p| mesh.colored_vertex(p, color));
            mesh.add_triangle(first, first + 1, first + 2);
        }
        self.painter.add(mesh);
    }
}

fn edges(shape: &SolidShape) -> std::collections::BTreeSet<(u32, u32)> {
    let sides = |c: &[u32]| (0..c.len()).map(|i| (c[i], c[(i + 1) % c.len()])).map(|(a, b)| (a.min(b), a.max(b))).collect::<Vec<_>>();
    shape.faces.iter().flat_map(|f| sides(&f.corners)).collect()
}

impl Shaper {
    /// The form between two corners of the ground, where it stands and how it is turned.
    fn build(&self, ground: &Ground, from: Vec2, to: Vec2, height: f32) -> Result<(SolidShape, Vec3, Quat), String> {
        let (lo, hi) = (from.min(to), from.max(to));
        let (mid, size) = ((lo + hi) * 0.5, hi - lo);
        let (x, y, z) = (ground.frame.x_axis.truncate(), ground.normal(), ground.frame.z_axis.truncate());
        // On a wall a door stands upright and goes into the wall; round forms look out of it.
        let upright = y.y.abs() < 0.7 && !matches!(self.form, Form::Cylinder | Form::Cone | Form::Sphere);
        let (size, at, basis) = if upright {
            (Vec3::new(size.x, size.y, height.abs()), ground.at(Vec2::new(mid.x, hi.y), height * 0.5), Mat3::from_cols(x, -z, y))
        } else {
            (Vec3::new(size.x, height.abs(), size.y), ground.at(mid, height.min(0.0)), Mat3::from_cols(x, y, z))
        };
        let turn = if upright { 0 } else { self.turn % 4 };
        let size = if turn % 2 == 1 { Vec3::new(size.z, size.y, size.x) } else { size };
        let shape = match self.form {
            Form::Box => SolidShape::cuboid(size),
            Form::Cylinder => SolidShape::cylinder(size, self.sides),
            Form::Cone => SolidShape::cone(size, self.sides),
            Form::Sphere => SolidShape::sphere(size, self.sides),
            Form::Wedge => SolidShape::wedge(size),
            Form::Stairs => SolidShape::stairs(size, (size.y / 0.18).round().clamp(1.0, 100.0) as u32),
            Form::Arch => SolidShape::arch(size, size.x * 0.15, self.sides),
        }?;
        let rotation = Quat::from_mat3(&basis) * Quat::from_rotation_y(turn as f32 * std::f32::consts::FRAC_PI_2);
        Ok((shape, at, rotation))
    }

    fn drop(&mut self) {
        self.drag = None;
        self.faces.clear();
    }
}

impl SceneView {
    pub(super) fn shaping(&self) -> bool {
        self.shaper.open
    }

    pub(super) fn toggle_shaping(&mut self, doc: &mut SceneDocument) -> Result<(), String> {
        if self.shaper.open {
            self.leave_shaping(doc);
            return Ok(());
        }
        self.finish_paint(doc)?;
        self.finish_shape();
        self.leave_build(doc);
        self.shaper.open = true;
        self.shaper.tool = if chosen(doc).is_some() { Tool::Faces } else { Tool::Draw };
        Ok(())
    }

    pub(super) fn leave_shaping(&mut self, doc: &mut SceneDocument) {
        self.undo_drag(doc);
        self.shaper.open = false;
        self.shaper.drop();
    }

    /// Escape: first what is under way, then the tool.
    pub(super) fn escape_shaping(&mut self, doc: &mut SceneDocument) {
        if self.shaper.drag.is_some() {
            self.undo_drag(doc);
        } else if !self.shaper.faces.is_empty() {
            self.shaper.faces.clear();
        } else {
            self.leave_shaping(doc);
        }
    }

    pub(super) fn undo_drag(&mut self, doc: &mut SceneDocument) {
        if let Some(Drag::Move { before, .. }) = self.shaper.drag.take()
            && let Some(solid) = self.shaped(doc)
        {
            solid.shape = before;
        }
    }

    /// The component that is being worked on.
    fn shaped<'a>(&self, doc: &'a mut SceneDocument) -> Option<&'a mut Solid> {
        let oid = doc.object(self.shaper.node.as_ref()?)?;
        doc.world.scene.get_mut(oid)?.solid.as_mut()
    }

    /// Forgets faces of another solid and those that are gone.
    fn check_shaping(&mut self, doc: &SceneDocument) {
        let now = chosen(doc);
        let node = now.as_ref().map(|n| n.0.clone());
        if self.shaper.node != node {
            let keep = matches!(self.shaper.drag, Some(Drag::Base { .. } | Drag::Height { .. }));
            self.shaper.faces.clear();
            self.shaper.node = node;
            if !keep {
                self.shaper.drag = None;
            }
        }
        let count = now.and_then(|n| solid_of(doc, n.1)).map_or(0, |s| s.shape.faces.len());
        self.shaper.faces.retain(|f| *f < count);
    }

    fn step(&self, ui: &egui::Ui) -> f32 {
        if ui.input(|i| i.modifiers.command) { 0.0 } else { self.shaper.step }
    }

    /// The solid and its own face under the pointer. The chosen one comes first when it has no look of its own.
    fn face_at(&self, doc: &SceneDocument, at: (Vec3, Vec3), eye: Vec3) -> Option<(NodeId, ObjectId, Option<usize>, Vec3)> {
        if let Some((id, oid)) = chosen(doc)
            && solid::is_part(&doc.world.scene, oid)
        {
            let m = doc.world.scene.world_matrix(oid);
            let inverse = m.inverse();
            let shape = &solid_of(doc, oid)?.shape;
            if let Some((face, t)) = shape.raycast(inverse.transform_point3(at.0), inverse.transform_vector3(at.1), FAR) {
                return Some((id, oid, Some(face), at.0 + at.1 * t));
            }
        }
        let hidden = |doc: &SceneDocument, oid: ObjectId| doc.id_of(oid).is_some_and(|id| doc.masked(&id));
        let hit = doc.cast(eye, at.0, at.1, FAR, hidden)?;
        let id = doc.id_of(hit.object)?;
        let m = doc.world.scene.world_matrix(hit.object).inverse();
        let body = doc.world.solids.body(hit.object)?;
        let found = body.raycast(m.transform_point3(at.0), m.transform_vector3(at.1), FAR)?;
        Some((id, hit.object, found.face.map(|f| f as usize), hit.point))
    }

    /// The surface under the pointer, or the floor at height 0.
    fn ground_at(&self, doc: &SceneDocument, at: (Vec3, Vec3), eye: Vec3) -> Option<Ground> {
        let hidden = |doc: &SceneDocument, oid: ObjectId| doc.id_of(oid).is_some_and(|id| doc.masked(&id));
        if let Some(hit) = doc.cast(eye, at.0, at.1, FAR, hidden) {
            let on = doc.id_of(hit.object).filter(|_| solid_of(doc, hit.object).is_some());
            // Nearly straight is meant to be straight.
            let near = |n: Vec3| if (n - n.round()).length() < 1e-3 { n.round() } else { n };
            return Some(Ground::new(hit.point, near(hit.normal).normalize_or(Vec3::Y), on));
        }
        let ground = Ground::new(Vec3::ZERO, Vec3::Y, None);
        ground.meet(at).filter(|p| p.length() < 2000.0).map(|_| ground)
    }

    /// The tool owns the primary button while it is open.
    pub(super) fn shape_mouse(&mut self, ui: &egui::Ui, response: &egui::Response, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        self.check_shaping(doc);
        if (response.has_focus() || response.hovered())
            && !ui.ctx().text_edit_focused()
            && ui.input(|i| i.key_pressed(egui::Key::T) && !i.modifiers.command)
        {
            self.shaper.turn = (self.shaper.turn + 1) % 4;
        }
        let rect = response.rect;
        let (down, pressed, shift, alt, pos) = ui.input(|i| {
            let p = &i.pointer;
            (p.primary_down(), p.primary_pressed(), i.modifiers.shift, i.modifiers.alt, p.latest_pos())
        });
        let Some(pos) = pos.filter(|p| rect.contains(*p) || self.shaper.drag.is_some()) else { return };
        let cam = self.camera(doc);
        let (at, step) = (ray(&cam, rect, pos), self.step(ui));
        let covered = self.shaper.covers.iter().any(|r| r.contains(pos));
        let pressed = pressed && response.is_pointer_button_down_on() && !covered;
        let result = match self.shaper.tool {
            Tool::Draw => self.draw_form(doc, at, cam.position, step, (pressed, down)),
            Tool::Knife if pressed => self.knife(doc, at, cam.position, step),
            Tool::Knife => Ok(()),
            Tool::Faces | Tool::Points if pressed => {
                if self.shaper.tool == Tool::Faces {
                    self.take_faces(doc, at, cam.position, (shift, alt));
                } else {
                    self.take_points(doc, &cam, rect, pos, alt);
                }
                Ok(())
            }
            Tool::Faces | Tool::Points if down => {
                self.move_taken(doc, at, step);
                Ok(())
            }
            Tool::Faces | Tool::Points => self.finish_move(doc),
        };
        if let Err(e) = result {
            events.push(SceneEvent::Error(e));
        }
        if self.shaper.drag.is_some() {
            ui.ctx().request_repaint();
        }
    }

    fn draw_form(
        &mut self,
        doc: &mut SceneDocument,
        at: (Vec3, Vec3),
        eye: Vec3,
        step: f32,
        (pressed, down): (bool, bool),
    ) -> Result<(), String> {
        let snap = |p: Vec2| Vec2::new(snapped(p.x, step), snapped(p.y, step));
        match self.shaper.drag.take() {
            Some(Drag::Base { ground, from, to }) => {
                let to = ground.meet(at).map_or(to, snap);
                if down {
                    self.shaper.drag = Some(Drag::Base { ground, from, to });
                } else if (to - from).abs().min_element() > 1e-3 {
                    let mid = ground.at((from + to) * 0.5, 0.0);
                    let start = along(mid, ground.normal(), at).unwrap_or(0.0);
                    self.shaper.drag = Some(Drag::Height { ground, from, to, height: 0.0, start });
                }
            }
            Some(Drag::Height { ground, from, to, height, start }) => {
                let mid = ground.at((from + to) * 0.5, 0.0);
                let height = along(mid, ground.normal(), at).map_or(height, |h| snapped(h - start, step));
                if pressed && height.abs() > 1e-3 {
                    return self.make_form(doc, &ground, from, to, height);
                }
                self.shaper.drag = Some(Drag::Height { ground, from, to, height, start });
            }
            _ if pressed => {
                if let Some(ground) = self.ground_at(doc, at, eye)
                    && let Some(p) = ground.meet(at).map(snap)
                {
                    self.shaper.drag = Some(Drag::Base { ground, from: p, to: p });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Adds the drawn form to the scene: as a solid of its own, or as a part of the one it was drawn on.
    fn make_form(&mut self, doc: &mut SceneDocument, ground: &Ground, from: Vec2, to: Vec2, height: f32) -> Result<(), String> {
        let (shape, at, rotation) = self.shaper.build(ground, from, to, height)?;
        let mode = match self.shaper.meaning {
            _ if ground.on.is_none() => SolidMode::Separate,
            Meaning::Auto if height > 0.0 => SolidMode::Separate,
            Meaning::Auto | Meaning::Cut => SolidMode::Cut,
            Meaning::Join => SolidMode::Join,
        };
        let name = FORMS.iter().find(|f| f.0 == self.shaper.form).map_or("Solid", |f| f.2);
        let name = doc.unique_name(if mode == SolidMode::Cut { "Hole" } else { name });
        let mut node = NodeDoc::named(&name);
        let round = matches!(self.shaper.form, Form::Cylinder | Form::Cone | Form::Sphere | Form::Arch);
        node.solid = Some(Solid { mode, smooth: if round { 40.0 } else { 0.0 }, shape: shape.into(), ..Solid::default() });
        node.transform.position = at;
        node.transform.rotation = rotation;
        if mode == SolidMode::Separate {
            node.body = Some(Body::fixed());
            node.transform.position = super::root_position(doc, at)?;
            doc.spawn(node, None, None)?;
            return Ok(());
        }
        let parent = ground.on.clone().ok_or(t("solids.gone"))?;
        let oid = doc.object(&parent).ok_or(t("solids.gone"))?;
        let m = doc.world.scene.world_matrix(oid);
        if m.determinant().abs() < 1e-12 {
            return Err(t("view_tools.singular").into());
        }
        // The parent may be scaled: the size goes into the points, so that the hole is where it was drawn.
        let local = m.inverse() * Mat4::from_rotation_translation(rotation, at);
        let (_, turn, place) = local.to_scale_rotation_translation();
        let rest = Mat4::from_rotation_translation(turn, place).inverse() * local;
        if let Some(solid) = &mut node.solid {
            let mut shape = SolidShape::clone(&solid.shape);
            shape.transform(&rest);
            solid.shape = shape.into();
        }
        // Without the last digits of the division: the file stays readable.
        node.transform.position = (place * 1e4).round() / 1e4;
        node.transform.rotation = turn;
        doc.spawn(node, Some(&parent), None)?;
        // The next hole is likely to go into the same wall.
        doc.select(parent);
        Ok(())
    }

    fn take_faces(&mut self, doc: &mut SceneDocument, at: (Vec3, Vec3), eye: Vec3, (add, pull): (bool, bool)) {
        let Some((id, oid, face, point)) = self.face_at(doc, at, eye) else {
            self.shaper.faces.clear();
            return;
        };
        if self.shaper.node.as_ref() != Some(&id) {
            doc.select(id.clone());
            self.shaper.node = Some(id);
            self.shaper.faces.clear();
        }
        // A side that a hole made belongs to the hole.
        let Some(face) = face else {
            self.shaper.faces.clear();
            return;
        };
        let faces = &mut self.shaper.faces;
        if add {
            match faces.iter().position(|f| *f == face) {
                Some(i) => drop(faces.remove(i)),
                None => faces.push(face),
            }
            return;
        }
        if !faces.contains(&face) {
            *faces = vec![face];
        }
        let faces = faces.clone();
        let Some(shape) = solid_of(doc, oid).map(|s| s.shape.clone()) else { return };
        let m = doc.world.scene.world_matrix(oid);
        let normal = m.inverse().transpose().transform_vector3(shape.normal(face)).normalize_or(Vec3::Y);
        let points = shape.points_of(&faces);
        self.shaper.drag = Some(Drag::Move { before: shape, points, faces, pull, start: point, way: Way::Line(normal), moved: Vec3::ZERO });
    }

    /// The point or the edge under the pointer: its points and its middle in the world.
    fn point_at(&self, doc: &SceneDocument, cam: &Camera, rect: Rect, pos: Pos2) -> Option<(Vec<u32>, Vec3)> {
        let (_, oid) = chosen(doc)?;
        let (shape, m) = (&solid_of(doc, oid)?.shape, doc.world.scene.world_matrix(oid));
        let screen = Vec2::new(rect.width(), rect.height());
        let place = |p: Vec3| cam.world_to_screen(p, screen).map(|(p, depth)| (Pos2::new(rect.min.x + p.x, rect.min.y + p.y), depth));
        let at = |i: u32| m.transform_point3(shape.points[i as usize]);
        let near = |p: Vec3| place(p).filter(|(s, _)| s.distance(pos) < GRAB).map(|(_, depth)| depth);
        let points = (0..shape.points.len() as u32).filter_map(|i| near(at(i)).map(|d| (d, vec![i], at(i))));
        // Points first: the ends of an edge are easier to miss than its middle.
        let best = points.min_by(|a, b| a.0.total_cmp(&b.0)).or_else(|| {
            let middle = |(a, b): (u32, u32)| (at(a) + at(b)) * 0.5;
            let edges = edges(shape).into_iter().filter_map(|e| near(middle(e)).map(|d| (d, vec![e.0, e.1], middle(e))));
            edges.min_by(|a, b| a.0.total_cmp(&b.0))
        });
        best.map(|b| (b.1, b.2))
    }

    fn take_points(&mut self, doc: &mut SceneDocument, cam: &Camera, rect: Rect, pos: Pos2, up: bool) {
        let Some((points, start)) = self.point_at(doc, cam, rect, pos) else {
            // Another solid under the pointer is the next one to work on.
            if let Some((id, ..)) = self.face_at(doc, ray(cam, rect, pos), cam.position)
                && doc.primary() != Some(&id)
            {
                doc.select(id);
            }
            return;
        };
        let Some(shape) = chosen(doc).and_then(|(_, oid)| solid_of(doc, oid)).map(|s| s.shape.clone()) else { return };
        let look = cam.forward();
        let way = if up {
            Way::Line(Vec3::Y)
        } else if look.y.abs() > 0.35 {
            Way::Plane(Vec3::Y)
        } else if look.x.abs() > look.z.abs() {
            Way::Plane(Vec3::X)
        } else {
            Way::Plane(Vec3::Z)
        };
        self.shaper.drag = Some(Drag::Move { before: shape, points, faces: Vec::new(), pull: false, start, way, moved: Vec3::ZERO });
    }

    fn move_taken(&mut self, doc: &mut SceneDocument, at: (Vec3, Vec3), step: f32) {
        let Some(Drag::Move { before, points, faces, pull, start, way, moved }) = &mut self.shaper.drag else { return };
        let by = match *way {
            Way::Line(n) => {
                let Some(t) = along(*start, n, at) else { return };
                // The face stops on the grid, wherever it was.
                let far = start.dot(n);
                n * (snapped(far + t, step) - far)
            }
            Way::Plane(n) => {
                let t = (*start - at.0).dot(n) / at.1.dot(n);
                if !t.is_finite() || t <= 0.0 || t > FAR {
                    return;
                }
                let to = at.0 + at.1 * t;
                let to = Vec3::new(snapped(to.x, step), snapped(to.y, step), snapped(to.z, step));
                let by = to - *start;
                by - n * by.dot(n)
            }
        };
        // A click that trembles is no move.
        let by = if by.length() < 1e-4 { Vec3::ZERO } else { by };
        if by == *moved {
            return;
        }
        *moved = by;
        let Some(oid) = self.shaper.node.as_ref().and_then(|n| doc.object(n)) else { return };
        let local = doc.world.scene.world_matrix(oid).inverse().transform_vector3(by);
        let mut shape = SolidShape::clone(before);
        if *pull && by != Vec3::ZERO {
            if shape.extrude_by(faces, local).is_err() {
                return;
            }
        } else {
            shape.move_points(points, local);
        }
        if shape.check().is_ok()
            && let Some(solid) = doc.world.scene.get_mut(oid).and_then(|o| o.solid.as_mut())
        {
            solid.shape = shape.into();
        }
    }

    fn finish_move(&mut self, doc: &mut SceneDocument) -> Result<(), String> {
        if !matches!(self.shaper.drag, Some(Drag::Move { .. })) {
            return Ok(());
        }
        let Some(Drag::Move { before, .. }) = self.shaper.drag.take() else { return Ok(()) };
        let Some(node) = self.shaper.node.clone() else { return Ok(()) };
        let Some(solid) = self.shaped(doc) else { return Ok(()) };
        if solid.shape == before {
            return Ok(());
        }
        let after = solid.clone();
        // The document sees the change from the state before the drag to the one after it.
        solid.shape = before;
        doc.apply(Command::Restore { node, state: ComponentState::Solid(Some(after)) }).map(|_| ())
    }

    /// Where the pointer is on the face of a cut, on the grid.
    fn on_face(&self, doc: &SceneDocument, face: usize, at: (Vec3, Vec3), step: f32) -> Option<Vec3> {
        let (_, oid) = chosen(doc)?;
        let m = doc.world.scene.world_matrix(oid);
        let shape = &solid_of(doc, oid)?.shape;
        if face >= shape.faces.len() {
            return None;
        }
        let normal = m.inverse().transpose().transform_vector3(shape.normal(face)).normalize_or(Vec3::Y);
        let ground = Ground::new(m.transform_point3(shape.center(face)), normal, None);
        ground.meet(at).map(|p| ground.at(Vec2::new(snapped(p.x, step), snapped(p.y, step)), 0.0))
    }

    fn knife(&mut self, doc: &mut SceneDocument, at: (Vec3, Vec3), eye: Vec3, step: f32) -> Result<(), String> {
        let Some(Drag::Cut { face, from }) = self.shaper.drag.take() else {
            let Some((id, _, Some(face), _)) = self.face_at(doc, at, eye) else { return Ok(()) };
            if doc.primary() != Some(&id) {
                doc.select(id.clone());
            }
            self.shaper.node = Some(id);
            if let Some(from) = self.on_face(doc, face, at, step) {
                self.shaper.drag = Some(Drag::Cut { face, from });
            }
            return Ok(());
        };
        let Some(to) = self.on_face(doc, face, at, step).filter(|to| to.distance(from) > 1e-3) else {
            self.shaper.drag = Some(Drag::Cut { face, from });
            return Ok(());
        };
        let slice = self.shaper.slice;
        self.change(doc, |shape, m| {
            let inverse = m.inverse();
            let (a, b) = (inverse.transform_point3(from), inverse.transform_point3(to));
            let side = (b - a).cross(shape.normal(face));
            if slice { shape.slice(a, side) } else { shape.split(a, side) }
        })
    }

    /// One undoable change of the chosen shape. The world matrix of the object comes with it.
    fn change(&mut self, doc: &mut SceneDocument, f: impl FnOnce(&mut SolidShape, &Mat4) -> Result<(), String>) -> Result<(), String> {
        let (node, oid) = chosen(doc).ok_or(t("solids.gone"))?;
        let mut solid = solid_of(doc, oid).cloned().ok_or(t("solids.gone"))?;
        let mut shape = SolidShape::clone(&solid.shape);
        f(&mut shape, &doc.world.scene.world_matrix(oid))?;
        shape.check()?;
        if shape == *solid.shape {
            return Ok(());
        }
        solid.shape = shape.into();
        doc.apply(Command::Restore { node, state: ComponentState::Solid(Some(solid)) }).map(|_| ())
    }

    /// Outlines of the chosen solid and of what cuts and joins it, and what the tool is about to do.
    pub(super) fn shape_cursor(&mut self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument) {
        let cam = self.camera(doc);
        let ink = Ink { painter: ui.painter_at(rect), cam: &cam, rect };
        let scene = &doc.world.scene;
        if let Some((_, oid)) = chosen(doc)
            && !self.clean
        {
            let mut work = vec![oid];
            while let Some(id) = work.pop() {
                work.extend(scene.children(id).into_iter().filter(|c| solid::is_part(scene, *c)));
                let (part, Some(s)) = (solid::is_part(scene, id), solid_of(doc, id)) else { continue };
                if part || self.shaper.open {
                    let color = match s.mode {
                        _ if !part => theme::TEXT.gamma_multiply(0.55),
                        SolidMode::Cut => theme::ERROR,
                        _ => theme::ACCENT,
                    };
                    ink.edges(&s.shape, &scene.world_matrix(id), Stroke::new(1.25, color));
                }
            }
        }
        if !self.shaper.open {
            return;
        }
        let hover = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id()));
        let hover = hover.filter(|p| !self.shaper.covers.iter().any(|r| r.contains(*p)));
        let at = hover.map(|p| ray(&cam, rect, p));
        let step = self.step(ui);
        let strong = Stroke::new(2.0, super::HOT);
        if let Some((_, oid)) = chosen(doc)
            && let Some(s) = solid_of(doc, oid)
        {
            let m = scene.world_matrix(oid);
            for f in self.shaper.faces.iter().filter(|f| **f < s.shape.faces.len()) {
                ink.face(&s.shape, *f, &m, theme::ACCENT.gamma_multiply(0.45));
            }
        }
        match (self.shaper.tool, &self.shaper.drag) {
            (Tool::Draw, Some(Drag::Base { ground, from, to })) => {
                let corner = |x: f32, y: f32| ground.at(Vec2::new(x, y), 0.0);
                let c = [corner(from.x, from.y), corner(to.x, from.y), corner(to.x, to.y), corner(from.x, to.y)];
                (0..4).for_each(|i| ink.line(c[i], c[(i + 1) % 4], strong));
                let size = (*to - *from).abs();
                self.size_label(&ink, corner(to.x, to.y), &format!("{:.2} x {:.2}", size.x, size.y));
            }
            (Tool::Draw, Some(Drag::Height { ground, from, to, height, .. })) => {
                let height = if height.abs() < 1e-3 { 0.001 } else { *height };
                if let Ok((shape, place, turn)) = self.shaper.build(ground, *from, *to, height) {
                    let cut = match self.shaper.meaning {
                        Meaning::Auto => height < 0.0,
                        m => m == Meaning::Cut,
                    };
                    let color = if ground.on.is_some() && cut { theme::ERROR } else { super::HOT };
                    ink.edges(&shape, &Mat4::from_rotation_translation(turn, place), Stroke::new(2.0, color));
                }
                self.size_label(&ink, ground.at(*to, height), &format!("{height:.2}"));
            }
            (Tool::Draw, _) => {
                if let Some(ground) = at.and_then(|at| self.ground_at(doc, at, cam.position))
                    && let Some(p) = at.and_then(|at| ground.meet(at))
                {
                    let p = Vec2::new(snapped(p.x, step), snapped(p.y, step));
                    let side = self.shaper.step.max(0.1) * 4.0;
                    let faint = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.45));
                    for i in -4..=4 {
                        let k = i as f32 * side / 4.0;
                        ink.line(ground.at(p + Vec2::new(k, -side), 0.0), ground.at(p + Vec2::new(k, side), 0.0), faint);
                        ink.line(ground.at(p + Vec2::new(-side, k), 0.0), ground.at(p + Vec2::new(side, k), 0.0), faint);
                    }
                    if let Some(p) = ink.at(ground.at(p, 0.0)) {
                        ink.painter.circle_filled(p, 4.0, super::HOT);
                    }
                }
            }
            (Tool::Knife, Some(Drag::Cut { face, from })) => {
                if let Some(to) = at.and_then(|at| self.on_face(doc, *face, at, step)) {
                    let way = (to - *from).normalize_or_zero() * 1000.0;
                    ink.line(*from - way, *from + way, Stroke::new(1.0, super::HOT.gamma_multiply(0.5)));
                    ink.line(*from, to, strong);
                }
                if let Some(p) = ink.at(*from) {
                    ink.painter.circle_filled(p, 4.0, super::HOT);
                }
            }
            (Tool::Faces | Tool::Knife, None) => {
                if let Some((_, oid, Some(face), _)) = at.and_then(|at| self.face_at(doc, at, cam.position))
                    && let Some(s) = solid_of(doc, oid)
                {
                    ink.face(&s.shape, face, &scene.world_matrix(oid), super::HOT.gamma_multiply(0.22));
                }
            }
            (Tool::Points, drag) => {
                let Some((_, oid)) = chosen(doc) else { return };
                let Some(s) = solid_of(doc, oid) else { return };
                let m = scene.world_matrix(oid);
                let place = |i: u32| m.transform_point3(s.shape.points[i as usize]);
                let hot = match drag {
                    Some(Drag::Move { points, .. }) => Some(points.clone()),
                    _ => hover.and_then(|p| self.point_at(doc, &cam, rect, p)).map(|p| p.0),
                };
                let dot = |p: Vec3, hot: bool, size: f32| {
                    if let Some(p) = ink.at(p) {
                        ink.painter.circle_filled(p, size + 1.5, theme::AXIS_INK);
                        ink.painter.circle_filled(p, size, if hot { super::HOT } else { theme::TEXT });
                    }
                };
                for (a, b) in edges(&s.shape) {
                    dot((place(a) + place(b)) * 0.5, hot.as_ref().is_some_and(|h| *h == [a, b]), 2.5);
                }
                (0..s.shape.points.len() as u32).for_each(|i| dot(place(i), hot.as_ref().is_some_and(|h| *h == [i]), 4.0));
            }
            (_, Some(Drag::Move { start, moved, .. })) if *moved != Vec3::ZERO => {
                ink.line(*start, *start + *moved, strong);
                self.size_label(&ink, *start + *moved, &format!("{:.2}", moved.length()));
            }
            _ => {}
        }
    }

    fn size_label(&self, ink: &Ink, at: Vec3, text: &str) {
        let Some(p) = ink.at(at) else { return };
        let font = egui::FontId::proportional(13.0);
        let text = ink.painter.layout_no_wrap(text.to_string(), font, theme::TEXT);
        let place = p + egui::vec2(12.0, -22.0);
        ink.painter.rect_filled(Rect::from_min_size(place, text.size()).expand(4.0), 4.0, theme::PANEL);
        ink.painter.galley(place, text, theme::TEXT);
    }

    /// The bar at the bottom and the panel for faces.
    pub(super) fn shape_tools(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        if !self.shaper.open || rect.width() < 260. || rect.height() < 148. {
            return;
        }
        self.check_shaping(doc);
        self.shaper.covers.clear();
        let inset = if rect.height() < 230. { 58. } else { 10. };
        let place = Rect::from_min_size(rect.left_bottom() + egui::vec2(inset, -48.), egui::vec2(rect.width() - inset - 10., 38.));
        // A second row when one does not fit.
        let narrow = rect.width() < 820.0;
        let mut bar = ui.new_child(
            egui::UiBuilder::new().id_salt("solids-bar").max_rect(place).layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let shown = theme::overlay_frame().show(&mut bar, |ui| {
            if theme::tool_button(ui, icon::CHECK, t("paint.done"), theme::ACCENT, t("solids.done_hint")).clicked() {
                self.leave_shaping(doc);
                return;
            }
            theme::divider(ui);
            for (tool, label, hint) in [
                (Tool::Draw, "solids.draw", "solids.draw_hint"),
                (Tool::Faces, "solids.faces", "solids.faces_hint"),
                (Tool::Points, "solids.points", "solids.points_hint"),
                (Tool::Knife, "solids.knife", "solids.knife_hint"),
            ] {
                if ui.selectable_label(self.shaper.tool == tool, t(label)).on_hover_text(t(hint)).clicked() {
                    self.undo_drag(doc);
                    self.shaper.tool = tool;
                }
            }
            theme::divider(ui);
            ui.add(
                egui::DragValue::new(&mut self.shaper.step)
                    .range(0.0..=100.0)
                    .speed(0.05)
                    .max_decimals(3)
                    .suffix(format!(" {}", crate::i18n::t("units.m"))),
            )
            .on_hover_text(t("solids.step_hint"));
            match self.shaper.tool {
                Tool::Draw if !narrow => {
                    theme::divider(ui);
                    self.form_choice(ui);
                }
                Tool::Knife => {
                    theme::divider(ui);
                    ui.checkbox(&mut self.shaper.slice, t("solids.slice")).on_hover_text(t("solids.slice_hint"));
                }
                _ => {}
            }
        });
        self.shaper.covers.push(shown.response.rect);
        if self.shaper.open && narrow && self.shaper.tool == Tool::Draw {
            let mut above = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("solids-form-bar")
                    .max_rect(place.translate(egui::vec2(0.0, -44.0)))
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let shown = theme::overlay_frame().show(&mut above, |ui| self.form_choice(ui));
            self.shaper.covers.push(shown.response.rect);
        }
        if self.shaper.tool == Tool::Faces && chosen(doc).is_some() && rect.width() > 420.0 && rect.height() > 300.0 {
            self.face_panel(ui, rect, doc, events);
        }
    }

    fn form_choice(&mut self, ui: &mut egui::Ui) {
        let name = FORMS.iter().find(|f| f.0 == self.shaper.form).map_or("", |f| t(f.1));
        egui::ComboBox::from_id_salt("solids-form").width(96.0).selected_text(name).show_ui(ui, |ui| {
            for (form, label, _) in FORMS {
                ui.selectable_value(&mut self.shaper.form, form, t(label));
            }
        });
        if matches!(self.shaper.form, Form::Cylinder | Form::Cone | Form::Sphere | Form::Arch) {
            ui.add(egui::DragValue::new(&mut self.shaper.sides).range(3..=64).speed(0.1).prefix(format!("{} ", t("solids.sides"))));
        }
        if matches!(self.shaper.form, Form::Wedge | Form::Stairs)
            && theme::icon_button(ui, icon::ROTATE, false, t("solids.turn_hint")).clicked()
        {
            self.shaper.turn = (self.shaper.turn + 1) % 4;
        }
        theme::divider(ui);
        for (meaning, label, hint) in [
            (Meaning::Auto, "solids.auto", "solids.auto_hint"),
            (Meaning::Join, "solids.join", "solids.join_hint"),
            (Meaning::Cut, "solids.cut", "solids.cut_hint"),
        ] {
            ui.selectable_value(&mut self.shaper.meaning, meaning, t(label)).on_hover_text(t(hint));
        }
    }

    fn face_panel(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let area = Rect::from_min_max(
            Pos2::new(rect.left() + 58.0, rect.top() + 10.0),
            Pos2::new(rect.left() + 58.0 + 214.0, rect.bottom() - 58.0),
        );
        let mut child =
            ui.new_child(egui::UiBuilder::new().id_salt("solids-faces").max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
        let mut result = Ok(());
        let shown = theme::overlay_frame().show(&mut child, |ui| {
            ui.set_width(198.0);
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                let faces = self.shaper.faces.clone();
                ui.strong(format!("{}  {}", t("solids.chosen"), faces.len()));
                ui.add_enabled_ui(!faces.is_empty(), |ui| {
                    result = self.face_buttons(ui, doc, &faces);
                    theme::section_bar(ui, icon::MATERIAL, t("solids.paint"));
                    result = std::mem::replace(&mut result, Ok(())).and_then(|()| self.paint_list(ui, doc, &faces));
                    theme::section_bar(ui, icon::IMAGE, t("solids.texture"));
                    result = std::mem::replace(&mut result, Ok(())).and_then(|()| self.texture_values(ui, doc, &faces));
                });
                theme::section_bar(ui, icon::CUBE, t("solids.whole"));
                result = std::mem::replace(&mut result, Ok(())).and_then(|()| self.whole_buttons(ui, doc));
            });
        });
        self.shaper.covers.push(shown.response.rect);
        if let Err(e) = result {
            events.push(SceneEvent::Error(e));
        }
    }

    fn face_buttons(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, faces: &[usize]) -> Result<(), String> {
        let mut result = Ok(());
        let amount = self.shaper.amount;
        ui.horizontal(|ui| {
            ui.label(t("solids.amount"));
            ui.add(
                egui::DragValue::new(&mut self.shaper.amount)
                    .range(0.01..=100.0)
                    .speed(0.01)
                    .max_decimals(3)
                    .suffix(format!(" {}", crate::i18n::t("units.m"))),
            );
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("solids.extrude")).on_hover_text(t("solids.extrude_hint")).clicked() {
                result = self.change(doc, |s, _| s.extrude(faces, amount));
            }
            if ui.button(t("solids.inset")).on_hover_text(t("solids.inset_hint")).clicked() {
                result = self.change(doc, |s, _| s.inset(faces, amount));
            }
            if ui.button(t("solids.delete")).on_hover_text(t("solids.delete_hint")).clicked() {
                result = self.change(doc, |s, _| s.delete(faces));
                self.shaper.faces.clear();
            }
        });
        result
    }

    fn whole_buttons(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument) -> Result<(), String> {
        let mut result = Ok(());
        let amount = self.shaper.amount;
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("solids.hollow")).on_hover_text(t("solids.hollow_hint")).clicked() {
                result = self.change(doc, |s, _| s.hollow(amount));
            }
            if ui.button(t("solids.fill")).on_hover_text(t("solids.fill_hint")).clicked() {
                result = self.change(doc, |s, _| {
                    s.fill();
                    Ok(())
                });
            }
            if ui.button(t("solids.flip")).on_hover_text(t("solids.flip_hint")).clicked() {
                result = self.change(doc, |s, _| {
                    s.flip();
                    Ok(())
                });
            }
            let parts = chosen(doc).map(|(_, oid)| parts_of(doc, oid)).unwrap_or_default();
            if !parts.is_empty() && ui.button(t("solids.bake")).on_hover_text(t("solids.bake_hint")).clicked() {
                result = bake(doc, parts);
                self.shaper.faces.clear();
            }
        });
        if let Some(problem) = chosen(doc).and_then(|(_, oid)| doc.world.solids.problem(oid)) {
            ui.colored_label(theme::ERROR, problem);
        }
        result
    }

    /// The material of the object and the paints; a click gives one to the chosen faces.
    fn paint_list(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, faces: &[usize]) -> Result<(), String> {
        let Some((node, oid)) = chosen(doc) else { return Ok(()) };
        let Some(solid) = solid_of(doc, oid).cloned() else { return Ok(()) };
        let own = doc.world.scene[oid].material.color;
        let name = |i: usize, p: &SolidPaint| if p.name.is_empty() { format!("{} {}", t("solids.paint"), i + 1) } else { p.name.clone() };
        let mut list = vec![(0, own, t("solids.own").to_string())];
        list.extend(solid.paints.iter().enumerate().map(|(i, p)| (i as u32 + 1, p.color, name(i, p))));
        let used = faces.first().and_then(|f| solid.shape.faces.get(*f)).map(|f| f.paint);
        let mut wanted = None;
        for (number, color, name) in list {
            ui.horizontal(|ui| {
                let (tile, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                let [r, g, b, _] = color.to_rgba8();
                ui.painter().rect_filled(tile.shrink(1.0), 3.0, Color32::from_rgb(r, g, b));
                if ui.selectable_label(used == Some(number), name).clicked() {
                    wanted = Some(number);
                }
            });
        }
        let mut solid = solid;
        if ui.button(format!("{}  {}", icon::PLUS, t("solids.new_paint"))).on_hover_text(t("solids.new_paint_hint")).clicked() {
            let color =
                [Color::rgb(0.72, 0.36, 0.27), Color::rgb(0.35, 0.5, 0.68), Color::rgb(0.45, 0.6, 0.38), Color::rgb(0.8, 0.68, 0.42)];
            solid.paints.push(SolidPaint { color: color[solid.paints.len() % 4], ..SolidPaint::default() });
            wanted = Some(solid.paints.len() as u32);
        }
        let Some(number) = wanted else { return Ok(()) };
        let mut shape = SolidShape::clone(&solid.shape);
        faces.iter().for_each(|f| shape.faces[*f].paint = number);
        solid.shape = shape.into();
        doc.apply(Command::Restore { node, state: ComponentState::Solid(Some(solid)) }).map(|_| ())
    }

    fn texture_values(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, faces: &[usize]) -> Result<(), String> {
        let first = chosen(doc).and_then(|(_, oid)| solid_of(doc, oid)?.shape.faces.get(*faces.first()?).cloned());
        let Some(old) = first else { return Ok(()) };
        let mut new = old.clone();
        egui::Grid::new("solids-texture").num_columns(3).show(ui, |ui| {
            let number = |v, speed| egui::DragValue::new(v).speed(speed).max_decimals(3);
            ui.label(t("solids.shift"));
            ui.add(number(&mut new.shift.x, 0.01));
            ui.add(number(&mut new.shift.y, 0.01));
            ui.end_row();
            ui.label(t("solids.scale"));
            ui.add(number(&mut new.scale.x, 0.01));
            ui.add(number(&mut new.scale.y, 0.01));
            ui.end_row();
            ui.label(t("solids.turn"));
            ui.add(number(&mut new.turn, 1.0).suffix("°"));
            ui.end_row();
        });
        if new == old {
            return Ok(());
        }
        let Some((node, oid)) = chosen(doc) else { return Ok(()) };
        let Some(mut solid) = solid_of(doc, oid).cloned() else { return Ok(()) };
        let mut shape = SolidShape::clone(&solid.shape);
        for f in faces {
            let f = &mut shape.faces[*f];
            (f.shift, f.scale, f.turn) = (new.shift, new.scale, new.turn);
        }
        solid.shape = shape.into();
        // One undo step for the whole drag of a number.
        doc.apply_continuous(Command::Restore { node, state: ComponentState::Solid(Some(solid)) }).map(|_| ())
    }

    /// Screenshot step: opens the tool on the selected solid. `tool` is `draw`, `faces`, `points` or `knife`.
    pub fn shape_for_shot(&mut self, doc: &mut SceneDocument, tool: &str) -> Result<(), String> {
        self.shaper.open = false;
        self.toggle_shaping(doc)?;
        doc.world.prepare_view();
        self.check_shaping(doc);
        match tool {
            "draw" => {
                self.shaper.tool = Tool::Draw;
                self.shaper.form = Form::Arch;
                let ground = Ground::new(Vec3::ZERO, Vec3::Y, None);
                self.shaper.drag =
                    Some(Drag::Height { ground, from: Vec2::new(-1.0, 3.0), to: Vec2::new(2.0, 4.0), height: 2.0, start: 0.0 });
            }
            "points" => self.shaper.tool = Tool::Points,
            "knife" => self.shaper.tool = Tool::Knife,
            _ => {
                self.shaper.tool = Tool::Faces;
                self.shaper.faces = vec![0];
            }
        }
        Ok(())
    }
}

/// Nodes that join or cut a solid.
fn parts_of(doc: &SceneDocument, oid: ObjectId) -> Vec<NodeId> {
    let scene = &doc.world.scene;
    scene.children(oid).into_iter().filter(|c| solid::is_part(scene, *c)).filter_map(|c| doc.id_of(c)).collect()
}

/// Puts the result of all joins and cuts into the solid itself.
fn bake(doc: &mut SceneDocument, parts: Vec<NodeId>) -> Result<(), String> {
    let (node, oid) = chosen(doc).ok_or(t("solids.gone"))?;
    let shape = solid::bake(&doc.world, oid)?;
    let solid = Solid { shape: shape.into(), ..solid_of(doc, oid).cloned().ok_or(t("solids.gone"))? };
    let mut all = vec![Command::Restore { node, state: ComponentState::Solid(Some(solid)) }];
    all.extend(parts.into_iter().map(|node| Command::Delete { node }));
    doc.apply(Command::Batch(all)).map(|_| ())
}
