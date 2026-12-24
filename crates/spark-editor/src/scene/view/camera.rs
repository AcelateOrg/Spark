//! Game cameras inside the scene view: the preview window, looking through a camera (and steering it), their frames in
//! space, and saved views of the editor camera.

use super::{Fly, Projection, SceneView, VIEW_FORMAT};
use crate::i18n::{t, tf};
use crate::keys::Cmd;
use crate::project_state::{Bookmark, ViewState};
use crate::scene::SceneEvent;
use crate::scene::document::{NewNode, SceneDocument, euler_degrees};
use crate::theme::{self, icon};
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, vec2};
use eframe::egui_wgpu::{self, wgpu};
use engine::{Camera, Command, Mat4, NodeId, Quat, Renderer, Vec3};
use spark_reflect::Value;

const FLIGHT: f64 = 0.24;
/// Edits of a steered camera made within this time are one undo step (wheel notches have no "released").
const SETTLE: f64 = 0.45;
const HEADER: f32 = 25.;

/// The view shows what a camera node shows.
pub(super) struct Through {
    pub id: NodeId,
    /// Navigation moves the camera node. Off = navigating leaves the camera and never touches it.
    pub steer: bool,
    before: (Fly, Projection),
    /// When steering last wrote to the document.
    written: Option<f64>,
}

pub(super) struct Flight {
    from: Fly,
    to: Fly,
    start: Option<f64>,
}

struct Shot {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
}

type Drawn = (std::path::PathBuf, u64, u64, (u32, u32), NodeId);

#[derive(Default)]
pub(super) struct Preview {
    renderer: Option<Renderer>,
    shot: Option<Shot>,
    pinned: Option<NodeId>,
    /// Closed for this camera; selecting another one shows the window again.
    closed: Option<NodeId>,
    collapsed: bool,
    /// Distance of the window's corner from the corner of the view.
    offset: egui::Vec2,
    /// Scene, revision, mesh edits, size and camera of the picture on screen: nothing is drawn while they stay.
    drawn: Option<Drawn>,
    /// Textures arrive a few frames after the scene that uses them.
    warm: u8,
    error: Option<String>,
}

pub(super) fn lens(doc: &SceneDocument, id: &NodeId) -> Option<Camera> {
    let oid = doc.object(id)?;
    let node = *doc.world.scene[oid].camera()?;
    let (_, rotation, position) = doc.world.scene.world_parts(oid);
    let mut camera = doc.world.scene.camera;
    camera.position = position;
    camera.rotation = rotation;
    node.apply_to(&mut camera);
    Some(camera)
}

pub(crate) fn has_camera(doc: &SceneDocument, id: &NodeId) -> bool {
    doc.object(id).is_some_and(|oid| doc.world.scene[oid].camera().is_some())
}

impl SceneDocument {
    /// Commands that put a node at a world pose, whatever it hangs under.
    pub(crate) fn pose_commands(&self, id: &NodeId, position: Vec3, rotation: Quat) -> Result<Vec<Command>, String> {
        let oid = self.object(id).ok_or_else(|| t("hierarchy.selection_changed").to_owned())?;
        let scene = &self.world.scene;
        let parent = scene[oid].parent();
        let inverse = self.checked_parent_inverse(id, parent.map_or(Mat4::IDENTITY, |p| scene.world_matrix(p)))?;
        let above = parent.map_or(Quat::IDENTITY, |p| scene.world_parts(p).1);
        let set = |path: &str, value: Value| Command::SetProperty { node: id.clone(), path: path.into(), value };
        Ok(vec![
            set("transform.position", Value::Vec3(inverse.transform_point3(position).to_array())),
            set("transform.rotation", euler_degrees((above.inverse() * rotation).normalize())),
        ])
    }

    /// The game renders with the first active camera: exactly one is left on.
    pub(crate) fn activate_camera(&mut self, id: &NodeId) -> Result<(), String> {
        let mut commands = Vec::new();
        for &oid in self.world.scene.camera_nodes() {
            let (Some(node), Some(camera)) = (self.id_of(oid), self.world.scene[oid].camera()) else { continue };
            let on = node == *id;
            if camera.active != on {
                commands.push(Command::SetProperty { node, path: "camera.active".into(), value: Value::Bool(on) });
            }
        }
        if commands.is_empty() {
            return Ok(());
        }
        self.apply(Command::Batch(commands))?;
        self.note_as("history.camera_active");
        Ok(())
    }
}

impl Fly {
    /// Yaw, pitch and roll of a world rotation.
    fn take_pose(&mut self, position: Vec3, rotation: Quat) {
        let (yaw, pitch, roll) = rotation.to_euler(engine::EulerRot::YXZ);
        self.pos = position;
        self.yaw = yaw;
        self.pitch = pitch;
        self.roll = roll;
    }

    pub(super) fn same_pose(&self, other: &Fly) -> bool {
        self.pos == other.pos && self.yaw == other.yaw && self.pitch == other.pitch && self.roll == other.roll
    }
}

impl SceneView {
    // ------------------------------------------------------------------ the editor camera

    /// Goes to a view, in a short flight when the user likes that.
    pub(super) fn go_to(&mut self, to: Fly, projection: Projection) {
        self.leave_camera(false);
        self.follow = None;
        self.projection = projection;
        if self.marks.smooth {
            self.flight = Some(Flight { from: self.cam, to, start: None });
        } else {
            self.cam = to;
        }
    }

    pub(super) fn advance(&mut self, ctx: &egui::Context, doc: &SceneDocument) {
        use std::f32::consts::{PI, TAU};
        let now = ctx.input(|i| i.time);
        if let Some(flight) = &mut self.flight {
            let k = (((now - *flight.start.get_or_insert(now)) / FLIGHT) as f32).clamp(0., 1.);
            let ease = k * k * (3. - 2. * k);
            let (a, b) = (flight.from, flight.to);
            let mix = |from: f32, to: f32| from + (to - from) * ease;
            self.cam.pos = a.pos.lerp(b.pos, ease);
            // The short way around.
            self.cam.yaw = a.yaw + ((b.yaw - a.yaw + PI).rem_euclid(TAU) - PI) * ease;
            self.cam.pitch = mix(a.pitch, b.pitch);
            self.cam.roll = mix(a.roll, b.roll);
            self.cam.distance = mix(a.distance, b.distance);
            if k >= 1. {
                self.cam = Fly { speed: self.cam.speed, ..b };
                self.flight = None;
            }
            ctx.request_repaint();
        }
        if let Some((id, last)) = &mut self.follow {
            if let Some(oid) = doc.object(id) {
                let now = doc.world.scene.world_position(oid);
                self.cam.pos += now - *last;
                *last = now;
            } else {
                self.follow = None;
            }
        }
        if let Some(through) = &self.through {
            match lens(doc, &through.id) {
                Some(camera) => self.cam.take_pose(camera.position, camera.rotation),
                None => self.leave_camera(true),
            }
        }
    }

    /// What navigation did this frame. While looking through a camera it either steers the node or leaves the camera.
    pub(super) fn commit_navigation(
        &mut self,
        ctx: &egui::Context,
        doc: &mut SceneDocument,
        before: (Fly, Projection),
        events: &mut Vec<SceneEvent>,
    ) {
        let moved = !self.cam.same_pose(&before.0);
        let Some(through) = &mut self.through else { return };
        let now = ctx.input(|i| i.time);
        let height = match (self.projection, before.1) {
            (Projection::Ortho(new), Projection::Ortho(old)) if new == old => None,
            (Projection::Ortho(new), _) => Some(new),
            _ => None,
        };
        self.projection = before.1;
        if (moved || height.is_some()) && through.steer {
            let id = through.id.clone();
            let commands = match height {
                Some(height) => {
                    let value = Value::Float(f64::from(height));
                    Ok(vec![Command::SetProperty { node: id.clone(), path: "camera.ortho".into(), value }])
                }
                None => doc.pose_commands(&id, self.cam.pos, self.cam.rotation()),
            };
            match commands.and_then(|commands| doc.apply_continuous(Command::Batch(commands))) {
                Ok(_) => through.written = Some(now),
                Err(e) => {
                    through.steer = false;
                    events.push(SceneEvent::Error(e));
                }
            }
        } else if moved || height.is_some() {
            // Free navigation starts where the camera stands. The camera itself stays.
            self.projection = through.before.1;
            self.through = None;
            self.cam.roll = 0.;
            events.push(SceneEvent::Info(t("camera.left").into()));
            return;
        }
        if let Some(at) = through.written {
            if now - at > SETTLE && !ctx.input(|i| i.pointer.any_down()) {
                through.written = None;
                doc.end_interaction();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
    }

    /// Straight front, side or top view around the current pivot; the same command again shows the opposite side.
    pub fn standard_view(&mut self, axis: usize) {
        let mut to = self.cam;
        to.roll = 0.;
        to.align(axis);
        self.go_to(to, self.projection);
    }

    /// The view keeps its distance to the selected node while that node moves.
    pub fn follow_selection(&mut self, doc: &SceneDocument) -> bool {
        if self.follow.take().is_some() {
            return false;
        }
        if let Some(id) = doc.primary()
            && let Some(oid) = doc.object(id)
        {
            self.focus(doc, id);
            self.follow = Some((id.clone(), doc.world.scene.world_position(oid)));
        }
        self.follow.is_some()
    }

    // ------------------------------------------------------------------ camera commands

    /// The camera a command means: the selected one, the one being looked through, the pinned one, else the active one.
    pub fn command_camera(&self, doc: &SceneDocument) -> Option<NodeId> {
        let selected = doc.selection().iter().rev().find(|id| has_camera(doc, id)).cloned();
        selected
            .or_else(|| self.through.as_ref().map(|t| t.id.clone()))
            .or_else(|| self.preview.pinned.clone())
            .filter(|id| has_camera(doc, id))
            .or_else(|| doc.id_of(doc.world.scene.active_camera_node()?))
    }

    pub fn align_camera(&self, doc: &mut SceneDocument) -> Result<NodeId, String> {
        let id = self.command_camera(doc).ok_or_else(|| t("camera.none").to_owned())?;
        let commands = doc.pose_commands(&id, self.cam.pos, self.cam.rotation())?;
        doc.apply(Command::Batch(commands))?;
        doc.note_as("history.camera");
        Ok(id)
    }

    pub fn align_view(&mut self, doc: &SceneDocument) -> Result<(), String> {
        let camera = self.command_camera(doc).and_then(|id| lens(doc, &id)).ok_or_else(|| t("camera.none").to_owned())?;
        let mut to = self.cam;
        to.take_pose(camera.position, camera.rotation);
        // The horizon of the editor stays level; looking through the camera shows its tilt.
        to.roll = 0.;
        self.go_to(to, camera.ortho.map_or(Projection::Perspective, Projection::Ortho));
        Ok(())
    }

    pub fn create_camera(&mut self, doc: &mut SceneDocument) -> Result<NodeId, String> {
        let view = self.camera(doc);
        let first = doc.world.scene.active_camera_node().is_none();
        let id = doc.create(&NewNode::Camera, None, Vec3::ZERO)?;
        let mut commands = doc.pose_commands(&id, view.position, view.rotation)?;
        let set = |path: &str, value: Value| Command::SetProperty { node: id.clone(), path: path.into(), value };
        commands.push(set("camera.fov", Value::Float(f64::from(view.fov))));
        commands.push(set("camera.ortho", view.ortho.map_or(Value::None, |h| Value::Float(f64::from(h)))));
        commands.push(set("camera.active", Value::Bool(first)));
        // Part of the creation: undo removes the camera, not only its place.
        doc.extend_last(Command::Batch(commands))?;
        Ok(id)
    }

    pub fn look_through(&mut self, doc: &SceneDocument) -> Result<(), String> {
        let id = self.command_camera(doc).ok_or_else(|| t("camera.none").to_owned())?;
        self.enter(id);
        Ok(())
    }

    fn enter(&mut self, id: NodeId) {
        let before = self.through.take().map_or((self.cam, self.projection), |t| t.before);
        self.flight = None;
        self.follow = None;
        self.through = Some(Through { id, steer: false, before, written: None });
    }

    pub fn looking_through(&self) -> bool {
        self.through.is_some()
    }

    /// Back to the view from before (or stay where the camera is).
    pub fn leave_camera(&mut self, restore: bool) {
        let Some(through) = self.through.take() else { return };
        if restore {
            let speed = self.cam.speed;
            (self.cam, self.projection) = through.before;
            self.cam.speed = speed;
        }
        self.cam.roll = 0.;
    }

    pub fn toggle_steer(&mut self, doc: &mut SceneDocument) -> Result<bool, String> {
        if self.through.is_none() {
            self.look_through(doc)?;
        }
        let Some(through) = &mut self.through else { return Ok(false) };
        if !through.steer && doc.is_locked(&through.id) {
            return Err(tf("lock.refused", &[("name", &doc.display_name(&through.id))]));
        }
        through.steer = !through.steer;
        doc.end_interaction();
        Ok(through.steer)
    }

    // ------------------------------------------------------------------ bookmarks

    fn bookmark(&self, name: String, slot: Option<u8>) -> Bookmark {
        let (ortho, perspective) = match self.projection {
            Projection::Scene => (None, false),
            Projection::Perspective => (None, true),
            Projection::Ortho(height) => (Some(height), false),
        };
        Bookmark {
            name,
            slot,
            position: self.cam.pos.to_array(),
            angles: [self.cam.yaw, self.cam.pitch, self.cam.roll],
            distance: self.cam.distance,
            ortho,
            perspective,
            fov: self.fov,
        }
    }

    /// Saves the view under a digit (replacing what was there) or as a new entry. Returns its name.
    pub fn save_bookmark(&mut self, slot: Option<u8>) -> String {
        let old = slot.and_then(|n| self.bookmarks.iter().position(|b| b.slot == Some(n)));
        // A new entry takes the first free digit, so it can be reached at once.
        let slot = slot.or_else(|| (1..=9).find(|n| self.bookmarks.iter().all(|b| b.slot != Some(*n))));
        let name = old.map_or_else(
            || {
                let names = std::iter::once(slot.map_or(1, usize::from)).chain(1..);
                names
                    .map(|n| tf("bookmarks.default", &[("n", &n)]))
                    .find(|name| self.bookmarks.iter().all(|b| b.name != *name))
                    .unwrap_or_default()
            },
            |i| self.bookmarks[i].name.clone(),
        );
        let mark = self.bookmark(name.clone(), slot);
        match old {
            Some(i) => self.bookmarks[i] = mark,
            None => self.bookmarks.push(mark),
        }
        name
    }

    pub fn open_bookmark(&mut self, slot: u8) -> bool {
        let found = self.bookmarks.iter().find(|b| b.slot == Some(slot)).cloned();
        if let Some(mark) = &found {
            self.visit(mark);
        }
        found.is_some()
    }

    fn visit(&mut self, mark: &Bookmark) {
        if !mark.position.iter().chain(&mark.angles).chain([&mark.distance]).all(|x| x.is_finite()) {
            return;
        }
        let [yaw, pitch, roll] = mark.angles;
        let to = Fly { pos: Vec3::from_array(mark.position), yaw, pitch, roll, distance: mark.distance.max(0.05), speed: self.cam.speed };
        self.fov = mark.fov.map(|f| f.clamp(10., 120.));
        let projection = match (mark.ortho, mark.perspective) {
            (Some(height), _) => Projection::Ortho(height.clamp(0.001, 1e6)),
            (None, true) => Projection::Perspective,
            _ => Projection::Scene,
        };
        self.go_to(to, projection);
    }

    pub(super) fn bookmark_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if theme::icon_button_sized(ui, icon::PLUS, false, &Cmd::SaveBookmark.hint(), 22.).clicked() {
                self.save_bookmark(None);
            }
            theme::section_bar(ui, icon::MARKER, t("bookmarks.title"));
        });
        if self.bookmarks.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(t("bookmarks.empty")).small().color(theme::TEXT_DIM)).wrap());
            return;
        }
        let (mut visit, mut remove, mut replace) = (None, None, None);
        egui::ScrollArea::vertical().id_salt("view-bookmarks").max_height(190.).show(ui, |ui| {
            for i in 0..self.bookmarks.len() {
                ui.push_id(i, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        let digit = self.bookmarks[i].slot.map_or(String::new(), |n| n.to_string());
                        if ui.add_sized([26., 24.], egui::Button::new(digit)).on_hover_text(t("bookmarks.go")).clicked() {
                            visit = Some(i);
                        }
                        let width = (ui.available_width() - 78.).max(40.);
                        ui.add_sized([width, 24.], egui::TextEdit::singleline(&mut self.bookmarks[i].name));
                        if theme::icon_button_sized(ui, icon::ARROW_RIGHT, false, t("bookmarks.go"), 22.).clicked() {
                            visit = Some(i);
                        }
                        if theme::icon_button_sized(ui, icon::CAMERA_RESET, false, t("bookmarks.replace"), 22.).clicked() {
                            replace = Some(i);
                        }
                        if theme::icon_button_sized(ui, icon::TRASH, false, t("bookmarks.remove"), 22.).clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
        });
        ui.checkbox(&mut self.marks.smooth, t("bookmarks.smooth"));
        ui.add(egui::Label::new(egui::RichText::new(t("bookmarks.keys")).small().color(theme::TEXT_DIM)).wrap());
        if let Some(i) = visit {
            let mark = self.bookmarks[i].clone();
            self.visit(&mark);
        }
        if let Some(i) = replace {
            let old = self.bookmarks[i].clone();
            self.bookmarks[i] = self.bookmark(old.name, old.slot);
        }
        if let Some(i) = remove {
            self.bookmarks.remove(i);
        }
    }

    pub fn marks(&self) -> (&ViewState, &[Bookmark]) {
        (&self.marks, &self.bookmarks)
    }

    pub fn restore_marks(&mut self, marks: ViewState, bookmarks: Vec<Bookmark>) {
        self.marks = marks;
        self.marks.preview_width = self.marks.preview_width.clamp(150., 900.);
        self.bookmarks = bookmarks;
        // Everything tied to a node belongs to the scene that was open before.
        self.leave_camera(true);
        self.follow = None;
        self.flight = None;
        self.preview.pinned = None;
        self.preview.closed = None;
    }

    // ------------------------------------------------------------------ frames in space

    pub(super) fn camera_bounds(&self, doc: &SceneDocument, line: &mut dyn FnMut(Vec3, Vec3, Stroke)) {
        if !self.marks.camera_bounds || self.clean {
            return;
        }
        let active = doc.world.scene.active_camera_node();
        for &oid in doc.world.scene.camera_nodes() {
            let Some(id) = doc.id_of(oid) else { continue };
            if doc.masked(&id) || self.through.as_ref().is_some_and(|t| t.id == id) {
                continue;
            }
            let Some(camera) = lens(doc, &id) else { continue };
            let chosen = doc.is_selected(&id) || self.preview.pinned.as_ref() == Some(&id);
            let near = camera.near.max(0.01);
            // A far plane kilometres away says nothing. Short stubs keep a scene with many cameras readable.
            let far = camera.far.min(if chosen { 24. } else { 1.4 }).max(near * 1.01);
            let color = if chosen {
                theme::ACCENT
            } else if active == Some(oid) {
                theme::INFO
            } else {
                theme::TEXT_DIM
            };
            let stroke = Stroke::new(if chosen { 1.6 } else { 1. }, color.gamma_multiply(if chosen { 0.95 } else { 0.6 }));
            let frame = |depth: f32| {
                let half = camera.ortho.map_or_else(|| depth * (camera.fov.to_radians() * 0.5).tan(), |h| h * 0.5);
                let center = camera.position + camera.forward() * depth;
                let (x, y) = (camera.right() * half * self.aspect, camera.up() * half);
                [center - x - y, center + x - y, center + x + y, center - x + y]
            };
            let (a, b) = (frame(near), frame(far));
            for i in 0..4 {
                line(a[i], a[(i + 1) % 4], stroke);
                line(b[i], b[(i + 1) % 4], stroke);
                line(a[i], b[i], stroke);
            }
            // The triangle over the frame shows which way is up.
            let up = camera.up() * (b[3] - b[0]).length() * 0.14;
            let (left, right) = (b[3].lerp(b[2], 0.38), b[3].lerp(b[2], 0.62));
            let tip = (b[3] + b[2]) * 0.5 + up;
            line(left, tip, stroke);
            line(tip, right, stroke);
        }
    }

    /// The part of the view the game shows, dimmed around, and the state of the mode.
    pub(super) fn camera_frame(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let Some(through) = &self.through else { return };
        let (steer, name) = (through.steer, doc.display_name(&through.id));
        let paint = ui.painter_at(rect);
        let size = if rect.width() / rect.height() > self.aspect {
            vec2(rect.height() * self.aspect, rect.height())
        } else {
            vec2(rect.width(), rect.width() / self.aspect)
        };
        let frame = Rect::from_center_size(rect.center(), size);
        let shade = Color32::from_black_alpha(120);
        for part in [
            Rect::from_min_max(rect.min, Pos2::new(frame.left(), rect.bottom())),
            Rect::from_min_max(Pos2::new(frame.right(), rect.top()), rect.max),
            Rect::from_min_max(rect.min, Pos2::new(rect.right(), frame.top())),
            Rect::from_min_max(Pos2::new(rect.left(), frame.bottom()), rect.max),
        ] {
            if part.is_positive() {
                paint.rect_filled(part, 0., shade);
            }
        }
        let color = if steer { theme::WARN } else { theme::INFO };
        paint.rect_stroke(frame.shrink(1.), 0., Stroke::new(if steer { 2.5 } else { 1.2 }, color), egui::StrokeKind::Inside);
        let state = if steer { t("camera.steering") } else { t("camera.viewing") };
        let text = format!("{}  {name}  ·  {state}", icon::CAMERA);
        let mut command = None;
        self.pill(ui, rect, 0, &text, color, |ui| {
            let (glyph, hint) = if steer { (icon::LOCK, t("camera.stop_steering")) } else { (icon::LOCK_OPEN, t("camera.start_steering")) };
            if theme::icon_button_sized(ui, glyph, steer, &crate::keys::with_keys(hint, Cmd::LockCamera), 22.).clicked() {
                command = Some(Cmd::LockCamera);
            }
            if theme::icon_button_sized(ui, icon::CLOSE, false, t("cmd.exit_camera"), 22.).clicked() {
                command = Some(Cmd::ExitCamera);
            }
        });
        match command {
            Some(Cmd::LockCamera) => {
                if let Err(e) = self.toggle_steer(doc) {
                    events.push(SceneEvent::Error(e));
                }
            }
            Some(_) => {
                doc.end_interaction();
                self.leave_camera(true);
            }
            None => {}
        }
    }

    /// A small state badge under the toolbars: line `row` of the stack in the middle of the view.
    pub(super) fn pill(&self, ui: &mut egui::Ui, rect: Rect, row: usize, text: &str, color: Color32, tail: impl FnOnce(&mut egui::Ui)) {
        let top = rect.top() + 52. + row as f32 * 36.;
        if top + 32. > rect.bottom() || rect.width() < 220. {
            return;
        }
        let font = FontId::proportional(12.5);
        let natural = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color).size().x;
        let width = natural.min(rect.width() - 190.) + 78.;
        let area = Rect::from_min_size(Pos2::new(rect.center().x - width * 0.5, top), vec2(width, 30.));
        // Swallow clicks on the badge itself: they must not select what is behind it.
        ui.interact(area, ui.id().with(("view-pill", row)), egui::Sense::click());
        let edge = Stroke::new(1., color.gamma_multiply(0.7));
        ui.painter().rect(area, theme::RADIUS, theme::PANEL.gamma_multiply(0.95), edge, egui::StrokeKind::Inside);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("view-pill-row", row))
                .max_rect(area.shrink2(vec2(8., 3.)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        child.spacing_mut().item_spacing.x = 3.;
        child.add_sized([width - 72., 22.], egui::Label::new(egui::RichText::new(text).font(font).color(color)).truncate());
        tail(&mut child);
    }

    // ------------------------------------------------------------------ preview window

    fn preview_target(&self, doc: &SceneDocument) -> Option<NodeId> {
        let pinned = self.preview.pinned.clone().filter(|id| has_camera(doc, id));
        let selected = || doc.primary().filter(|id| has_camera(doc, id) && self.preview.closed.as_ref() != Some(id)).cloned();
        pinned.or_else(selected).filter(|id| self.through.as_ref().is_none_or(|t| t.id != *id))
    }

    fn render_preview(&mut self, gpu: &egui_wgpu::RenderState, doc: &mut SceneDocument, id: &NodeId, size: (u32, u32)) {
        let Some(camera) = lens(doc, id) else { return };
        let preview = &mut self.preview;
        let key = (doc.path().to_owned(), doc.revision(), doc.world.assets.mesh_edits(), size, id.clone());
        if preview.drawn.as_ref() == Some(&key) {
            if preview.warm == 0 {
                return;
            }
            preview.warm -= 1;
        } else {
            preview.warm = 12;
        }
        if preview.renderer.is_none() {
            match Renderer::from_device(gpu.instance.clone(), &gpu.adapter, gpu.device.clone(), gpu.queue.clone(), size.0, size.1) {
                Ok(renderer) => preview.renderer = Some(renderer),
                Err(e) => {
                    preview.error = Some(e);
                    preview.drawn = Some(key);
                    return;
                }
            }
        }
        let Some(renderer) = &mut preview.renderer else { return };
        if preview.shot.as_ref().is_none_or(|s| (s.texture.width(), s.texture.height()) != size) {
            renderer.resize(size.0, size.1);
            let old = preview.shot.take().map(|s| s.id);
            let (texture, view, id) = super::make_target(gpu, "spark camera preview", size, old);
            preview.shot = Some(Shot { texture, view, id });
        }
        let Some(shot) = &preview.shot else { return };
        let saved = doc.world.scene.camera;
        doc.world.scene.camera = camera;
        doc.world.canvas.set_output_size(size.0, size.1);
        let world = &doc.world;
        let result = crate::workspace::run_guarded(|| renderer.render_to_view(world, &shot.view, VIEW_FORMAT));
        doc.world.scene.camera = saved;
        preview.error = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) | Err(e) => Some(e),
        };
        preview.drawn = Some(key);
    }

    /// A window in the corner of the view with the picture of the selected (or pinned) camera.
    pub(super) fn camera_preview(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        if doc.primary() != self.preview.closed.as_ref() {
            self.preview.closed = None;
        }
        let target = if self.marks.camera_preview && !self.clean { self.preview_target(doc) } else { None };
        let (Some(id), Some(gpu)) = (target, self.gpu.clone()) else { return };
        if rect.width() < 330. || rect.height() < 210. {
            return;
        }
        let free = Rect::from_min_max(rect.min + vec2(58., 52.), rect.max - vec2(10., 10.));
        let widest = free.width().min((free.height() - HEADER) * self.aspect).max(150.);
        let width = self.marks.preview_width.clamp(150., widest);
        let body = if self.preview.collapsed { 0. } else { width / self.aspect };
        let size = vec2(width, body + HEADER);
        let room = (free.size() - size).max(egui::Vec2::ZERO);
        self.preview.offset = self.preview.offset.clamp(egui::Vec2::ZERO, room);
        let window = Rect::from_min_size(free.max - size - self.preview.offset, size);
        let base = ui.id().with("camera-preview");
        ui.interact(window, base, egui::Sense::click_and_drag());
        let paint = ui.painter_at(rect);
        paint.rect(window, theme::RADIUS, theme::PANEL, Stroke::new(1., theme::BORDER), egui::StrokeKind::Outside);

        if !self.preview.collapsed {
            let ppp = ui.ctx().pixels_per_point();
            let picture = Rect::from_min_max(window.min + vec2(0., HEADER), window.max);
            let pixels = ((picture.width() * ppp).round().max(1.) as u32, (picture.height() * ppp).round().max(1.) as u32);
            self.render_preview(&gpu, doc, &id, pixels);
            if self.preview.warm > 0 {
                ui.ctx().request_repaint();
            }
            if let Some(shot) = &self.preview.shot {
                paint.image(shot.id, picture, Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)), Color32::WHITE);
            }
            if let Some(error) = &self.preview.error {
                let text = paint.layout(error.clone(), FontId::proportional(11.5), theme::ERROR, picture.width() - 12.);
                paint.galley(picture.min + vec2(6., 6.), text, theme::ERROR);
            }
        }

        let header = Rect::from_min_size(window.min, vec2(width, HEADER));
        let grip = ui.interact(header, base.with("move"), egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
        if grip.dragged() {
            self.preview.offset -= grip.drag_delta();
        }
        if grip.double_clicked() {
            self.preview.collapsed = !self.preview.collapsed;
        }
        let active = doc.object(&id).is_some() && doc.world.scene.active_camera_node() == doc.object(&id);
        let pinned = self.preview.pinned.is_some();
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(base.with("row"))
                .max_rect(header.shrink2(vec2(6., 1.)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 1.;
        if theme::icon_button_sized(&mut row, icon::CLOSE, false, t("camera.close"), 20.).clicked() {
            self.preview.pinned = None;
            self.preview.closed = Some(id.clone());
        }
        let (fold, fold_hint) =
            if self.preview.collapsed { (icon::CARET_RIGHT, t("camera.expand")) } else { (icon::CARET_DOWN, t("camera.collapse")) };
        if theme::icon_button_sized(&mut row, fold, false, fold_hint, 20.).clicked() {
            self.preview.collapsed = !self.preview.collapsed;
        }
        if theme::icon_button_sized(&mut row, icon::FRAME, false, t("camera.fullscreen"), 20.).clicked() {
            self.enter(id.clone());
            events.push(SceneEvent::Command(Cmd::Maximize));
        }
        if theme::icon_button_sized(&mut row, icon::MARKER, pinned, t("camera.pin"), 20.).clicked() {
            self.preview.pinned = if pinned { None } else { Some(id.clone()) };
        }
        let hint = if active { t("camera.is_active") } else { t("cmd.activate_camera") };
        if theme::icon_button_sized(&mut row, icon::RUN, active, hint, 20.).clicked()
            && !active
            && let Err(e) = doc.activate_camera(&id)
        {
            events.push(SceneEvent::Error(e));
        }
        row.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let title = egui::RichText::new(format!("{}  {}", icon::CAMERA, doc.display_name(&id))).size(12.);
            let title = title.color(if pinned { theme::ACCENT } else { theme::TEXT });
            ui.add(egui::Label::new(title).truncate().selectable(false).sense(egui::Sense::hover()));
        });

        if !self.preview.collapsed {
            // The window hangs on its lower right corner, so the opposite one resizes it.
            let corner = Rect::from_min_size(window.min - vec2(5., 5.), vec2(13., 13.));
            let resize = ui.interact(corner, base.with("resize"), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeNwSe);
            if resize.dragged() {
                let d = resize.drag_delta();
                let by = if d.x.abs() > (d.y * self.aspect).abs() { d.x } else { d.y * self.aspect };
                self.marks.preview_width = (width - by).clamp(150., widest);
            }
            if resize.hovered() || resize.dragged() {
                let p = window.min;
                paint.line_segment([p, p + vec2(16., 0.)], Stroke::new(2.5, theme::ACCENT));
                paint.line_segment([p, p + vec2(0., 16.)], Stroke::new(2.5, theme::ACCENT));
            }
        }
    }

    pub(super) fn free_preview(&mut self) {
        if let (Some(gpu), Some(shot)) = (&self.gpu, self.preview.shot.take()) {
            gpu.renderer.write().free_texture(&shot.id);
        }
        self.preview.renderer = None;
        self.preview.drawn = None;
    }

    pub fn toggle_preview(&mut self) {
        self.marks.camera_preview = !self.marks.camera_preview;
        self.preview.closed = None;
        if !self.marks.camera_preview {
            self.free_preview();
        }
    }
}
