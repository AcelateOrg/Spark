//! The scene view: the edited document drawn by the engine on egui's GPU device, a fly camera, picking and the
//! move / rotate / scale gizmos. No script runs here: the document world is drawn as it is.
//!
//! Every gizmo drag is one command per frame through `SceneDocument::apply_continuous` (one undo step per drag), so
//! the inspector, the hierarchy, undo and the live game all see the same edits.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Stroke};
use eframe::egui_wgpu::{self, wgpu};
use engine::physics::ColliderDebug;
use engine::{Camera, Command, Mat4, NodeId, ObjectId, Quat, Renderer, Vec2, Vec3};
use spark_reflect::Value;

use super::document::{SceneDocument, euler_degrees};
use super::gizmo::{Delta, Drag, Gizmo, Handle, NodeStart, Space, Tool, apply_delta};
use super::{AssetDrag, SceneEvent};
use crate::i18n::t;
use crate::keys::{Cmd, with_keys};
use crate::theme;

mod build;
mod camera;
mod compass;
mod drops;
mod interaction;
mod paint;
mod peers;
mod shape;
mod solids;
mod tools;
pub(crate) use camera::has_camera;
use compass::Projection;
pub(crate) use drops::{AssetKind, assign, attach_script, game_file, refusal};

const VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const AXIS_COLORS: [Color32; 3] = [theme::AXES[0], theme::AXES[1], theme::AXES[2]];
const HOT: Color32 = Color32::from_rgb(0xff, 0xd8, 0x40);
/// Half the extent of the ground grid, in meters.
const GRID: i32 = 30;

struct Target {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    size: (u32, u32),
}

/// The editor camera of the scene view.
#[derive(Clone, Copy, Debug)]
struct Fly {
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    /// Tilt of the horizon: only while looking through a game camera that has one.
    roll: f32,
    speed: f32,
    /// Orbit pivot is `pos + forward * distance`, so panning carries it along.
    distance: f32,
}

impl Default for Fly {
    fn default() -> Self {
        Self { pos: Vec3::new(6.0, 5.0, 10.0), yaw: 0.54, pitch: -0.33, roll: 0.0, speed: 8.0, distance: 12.5 }
    }
}

impl Fly {
    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch) * Quat::from_rotation_z(self.roll)
    }
    fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }
    fn right(&self) -> Vec3 {
        self.rotation() * Vec3::X
    }
}

enum DragTarget {
    Nodes(Vec<(NodeId, NodeStart)>),
    Part(Box<shape::Start>),
}

/// A gizmo drag in progress.
struct Dragging {
    drag: Drag,
    target: DragTarget,
    last: Option<Delta>,
    /// The nodes are copies made when this drag began: Escape removes them too.
    copies: bool,
    /// An edit of this drag reached the document: Escape undoes it. A drag whose every edit failed made no undo step,
    /// and an undo would revert an earlier, unrelated edit.
    applied: bool,
}

impl Dragging {
    fn apply(&mut self, doc: &mut SceneDocument, delta: Delta) -> Result<(), String> {
        self.last = Some(delta);
        let command = match &self.target {
            DragTarget::Nodes(nodes) => drag_command(self.drag.tool, delta, self.drag.gizmo.origin, nodes),
            DragTarget::Part(start) => {
                let Some(command) = start.command(delta, self.applied) else { return Ok(()) };
                command
            }
        };
        doc.apply_continuous(command)?;
        if let DragTarget::Part(start) = &mut self.target {
            start.revision = doc.revision();
        }
        self.applied = true;
        Ok(())
    }

    fn cancel(self, doc: &mut SceneDocument) {
        doc.end_interaction();
        if self.applied {
            let _ = doc.undo();
        }
        if self.copies {
            let _ = doc.undo();
        }
    }
}

struct ColliderOutline {
    sensor: bool,
    selected: bool,
    lines: Vec<[Vec3; 2]>,
}

/// Keep shape building (including convex hulls) off the repaint path while the document is unchanged.
#[derive(Default)]
struct ColliderOverlay {
    debug: ColliderDebug,
    scene: std::path::PathBuf,
    all: bool,
    revision: Option<(u64, u64, bool)>,
    selected: Vec<ObjectId>,
    outlines: Vec<ColliderOutline>,
}

impl ColliderOverlay {
    fn outlines(&mut self, doc: &SceneDocument) -> &[ColliderOutline] {
        // A mesh reload replaces its data in place without touching the document's undo history or revision.
        let revision = (doc.revision(), doc.world.assets.mesh_edits(), self.all);
        let selected = || doc.selection().iter().filter_map(|id| doc.object(id));
        if self.scene == doc.path() && self.revision == Some(revision) && selected().eq(self.selected.iter().copied()) {
            return &self.outlines;
        }
        self.scene = doc.path().to_owned();
        self.revision = Some(revision);
        self.selected.clear();
        self.selected.extend(selected());
        self.outlines.clear();
        if self.all {
            let selected: std::collections::HashSet<_> = self.selected.iter().copied().collect();
            for (id, object) in doc.world.scene.iter() {
                if let Some(body) = &object.body
                    && !selected.contains(&id)
                {
                    let mut lines = Vec::new();
                    self.debug.lines(&doc.world, id, |line| lines.push(line));
                    self.outlines.push(ColliderOutline { sensor: body.sensor, selected: false, lines });
                }
            }
        }
        // Draw the active selection last, and never walk the entire scene
        // when only the selected-body overlay is enabled.
        for &id in &self.selected {
            if let Some(body) = &doc.world.scene[id].body {
                let mut lines = Vec::new();
                self.debug.lines(&doc.world, id, |line| lines.push(line));
                self.outlines.push(ColliderOutline { sensor: body.sensor, selected: true, lines });
            }
        }
        &self.outlines
    }
}

pub struct SceneView {
    gpu: Option<egui_wgpu::RenderState>,
    /// The interface pass being drawn.
    pass: u64,
    renderer: Option<Renderer>,
    target: Option<Target>,
    cam: Fly,
    projection: Projection,
    gizmo_pixels: f32,
    gizmo_stroke: f32,
    tool: Tool,
    space: Space,
    snap: bool,
    surface_drop: bool,
    grid: bool,
    colliders: ColliderOverlay,
    shape: Option<shape::Session>,
    brush: paint::Brush,
    builder: build::Builder,
    shaper: solids::Shaper,
    move_step: f32,
    rotate_step_deg: f32,
    scale_step: f32,
    dragging: Option<Dragging>,
    /// The handle under the primary press, before the drag threshold.
    candidate: Option<Dragging>,
    secondary: Option<Pos2>,
    keyboard: Option<egui::Id>,
    looking: bool,
    through: Option<camera::Through>,
    flight: Option<camera::Flight>,
    preview: camera::Preview,
    /// The view moves with this node.
    follow: Option<(NodeId, Vec3)>,
    /// Where the view was put while looking along with someone.
    along: Option<Fly>,
    marks: crate::project_state::ViewState,
    bookmarks: Vec<crate::project_state::Bookmark>,
    bookmarks_open: bool,
    /// Own field of view of the editor camera (`None` = the scene's).
    fov: Option<f32>,
    /// Width / height of the game's window, for previews and camera frames.
    pub(crate) aspect: f32,
    view_aspect: f32,
    icons: bool,
    handles: bool,
    clean: bool,
    /// The handles sit in the middle of the selection instead of on the pivot.
    centered: bool,
    /// Marks and handles of extensions.
    pub(crate) tools: crate::extensions::Tools,
    marquee: Option<Pos2>,
    ghost: Option<drops::Ghost>,
    error: Option<String>,
    /// The GPU refused this device (`SPK-1501`): no renderer is ever built, so the view shows the reason.
    gpu_error: Option<String>,
}

impl Default for SceneView {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneView {
    pub(crate) fn rendered_scene(&self) -> bool {
        self.target.is_some() && self.renderer.is_some() && self.error.is_none() && self.gpu_error.is_none()
    }

    pub fn new() -> Self {
        Self {
            gpu: None,
            renderer: None,
            pass: 0,
            target: None,
            cam: Fly::default(),
            projection: Projection::Scene,
            gizmo_pixels: 88.,
            gizmo_stroke: 2.5,
            tool: Tool::Move,
            space: Space::World,
            snap: false,
            surface_drop: true,
            grid: true,
            colliders: ColliderOverlay::default(),
            shape: None,
            brush: paint::Brush::default(),
            builder: build::Builder::default(),
            shaper: solids::Shaper::default(),
            move_step: 0.5,
            rotate_step_deg: 15.0,
            scale_step: 0.1,
            dragging: None,
            candidate: None,
            secondary: None,
            keyboard: None,
            looking: false,
            through: None,
            flight: None,
            preview: Default::default(),
            follow: None,
            along: None,
            marks: Default::default(),
            bookmarks: Vec::new(),
            bookmarks_open: false,
            fov: None,
            aspect: 16. / 9.,
            view_aspect: 16. / 9.,
            icons: true,
            handles: true,
            clean: false,
            centered: false,
            tools: Default::default(),
            marquee: None,
            ghost: None,
            error: None,
            gpu_error: None,
        }
    }

    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        if self.gpu.is_none() {
            self.gpu = gpu.cloned();
        }
    }

    pub(crate) fn owns_keyboard(&self, ctx: &egui::Context) -> bool {
        self.keyboard.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// Camera movement and live drags own input until they are finished.
    pub fn wants_keyboard(&self) -> bool {
        self.looking || self.dragging.is_some()
    }

    /// The camera the view draws with (pose of the fly camera, lens of the scene camera).
    fn camera(&self, doc: &SceneDocument) -> Camera {
        if let Some(mut c) = self.through.as_ref().and_then(|t| camera::lens(doc, &t.id)) {
            // A view narrower than the game still shows the whole frame.
            let fit = (self.aspect / self.view_aspect).max(1.);
            c.fov = (2. * ((c.fov.to_radians() * 0.5).tan() * fit).atan()).to_degrees().min(170.);
            c.ortho = c.ortho.map(|height| height * fit);
            return c;
        }
        let mut c = doc.world.scene.camera;
        if let Some(fov) = self.fov {
            c.fov = fov;
        }
        c.position = self.cam.pos;
        c.rotation = self.cam.rotation();
        c.ortho = match self.projection {
            Projection::Scene => c.ortho,
            Projection::Perspective => None,
            Projection::Ortho(height) => Some(height),
        };
        c
    }

    /// Where new nodes go: the ground point in front of the camera, 3 to 30 m away.
    pub fn spawn_point(&self) -> Vec3 {
        spawn_point(self.cam.pos, self.cam.forward())
    }

    /// The first look at a scene with a landscape: from its camera, since the usual place near the origin may be underground.
    pub fn start_view(&mut self, doc: &SceneDocument) {
        let scene = &doc.world.scene;
        if doc.world.terrains.is_empty() {
            return;
        }
        if let Some(id) = scene.active_camera_node() {
            let (_, rotation, position) = scene.world_matrix(id).to_scale_rotation_translation();
            let (yaw, pitch, _) = rotation.to_euler(engine::EulerRot::YXZ);
            self.cam = Fly { pos: position, yaw, pitch, ..Fly::default() };
        }
    }

    /// Moves the camera so the node fills the view.
    pub fn focus(&mut self, doc: &SceneDocument, id: &NodeId) {
        // The whole selection, when the node belongs to one.
        let ids = if doc.is_selected(id) { doc.selection() } else { std::slice::from_ref(id) };
        let mut bounds = engine::Aabb::EMPTY;
        for oid in ids.iter().filter_map(|id| doc.object(id)) {
            let (center, radius) = node_sphere(doc, oid);
            let own = engine::Aabb { min: center - Vec3::splat(radius * 0.58), max: center + Vec3::splat(radius * 0.58) };
            bounds = bounds.union(&own);
        }
        if bounds.is_empty() {
            return;
        }
        let center = (bounds.min + bounds.max) * 0.5;
        let radius = ((bounds.max - bounds.min).length() * 0.5).max(0.25);
        let fov = self.fov.unwrap_or(doc.world.scene.camera.fov).clamp(10.0, 120.0).to_radians();
        let mut to = self.cam;
        to.roll = 0.0;
        to.distance = (radius / (fov * 0.5).tan() * 1.4).max(1.5);
        to.pos = center - to.forward() * to.distance;
        let projection =
            if self.through.is_none() && self.camera(doc).ortho.is_some() { Projection::Ortho(2.8 * radius) } else { self.projection };
        self.go_to(to, projection);
    }

    fn ensure_gpu(&mut self, size: (u32, u32)) -> bool {
        let Some(rs) = &self.gpu else { return false };
        if self.renderer.is_none() {
            match Renderer::from_device(rs.instance.clone(), &rs.adapter, rs.device.clone(), rs.queue.clone(), size.0, size.1) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    log::error!("scene view: {e}");
                    self.gpu_error = Some(e);
                    return false;
                }
            }
        }
        let Some(renderer) = &mut self.renderer else { return false };
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return true;
        }
        renderer.resize(size.0, size.1);
        let (texture, view, id) = make_target(rs, "spark scene view", size, self.target.as_ref().map(|old| old.id));
        self.target = Some(Target { _texture: texture, view, id, size });
        true
    }

    fn render(&mut self, doc: &mut SceneDocument) {
        let cam = self.camera(doc);
        let (Some(r), Some(target)) = (&mut self.renderer, &self.target) else { return };
        let saved = doc.world.scene.camera;
        doc.world.scene.camera = cam;
        doc.world.canvas.set_output_size(target.size.0, target.size.1);
        // The panel that asks for it draws after the view, so its wish is one pass old.
        let moment = doc.moment.clone().filter(|m| m.pass + 2 >= self.pass);
        let shown = moment.as_ref().and_then(|m| {
            let owner = doc.object(&m.owner)?;
            engine::sequence::preview(&mut doc.world, owner, m.time)
        });
        if let Some(camera) = shown.as_ref().and_then(|s| s.camera).filter(|_| moment.is_some_and(|m| m.look)) {
            doc.world.scene.camera = camera;
        }
        let mut masked = Vec::new();
        for (oid, branch) in doc.mask() {
            let node = &mut doc.world.scene[oid];
            if branch {
                masked.push((oid, std::mem::replace(&mut node.visible, false), None));
            } else {
                masked.push((oid, node.visible, node.mesh.take()));
            }
        }
        doc.world.prepare_view();
        let world = &doc.world;
        let result = crate::workspace::run_guarded(|| r.render_to_view(world, &target.view, VIEW_FORMAT));
        doc.world.scene.camera = saved;
        // In reverse: a node can be both hidden and outside the isolated set.
        for (oid, visible, mesh) in masked.into_iter().rev() {
            doc.world.scene[oid].visible = visible;
            if mesh.is_some() {
                doc.world.scene[oid].mesh = mesh;
            }
        }
        if let Some(shown) = shown {
            shown.restore(&mut doc.world);
        }
        self.error = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) | Err(e) => Some(e),
        };
    }

    // ------------------------------------------------------------------ ui

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        doc: &mut SceneDocument,
        hierarchy: &mut super::hierarchy::HierarchyPanel,
        events: &mut Vec<SceneEvent>,
    ) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        if self.gpu.is_none() {
            ui.put(rect, egui::Label::new(RichText::new(t("viewport.no_gpu")).color(theme::TEXT_DIM)));
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
        let size = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
        if rect.width() < 2.0 || rect.height() < 2.0 || !self.ensure_gpu(size) {
            // A refused device (`SPK-1501`) builds no renderer, so the view shows the reason instead of nothing.
            if let Some(e) = &self.gpu_error {
                ui.put(rect, egui::Label::new(RichText::new(e).color(theme::ERROR)).wrap());
            }
            return;
        }
        self.view_aspect = rect.width() / rect.height();
        self.advance(ui.ctx(), doc);
        let before = (self.cam, self.projection);
        self.interact(ui, &response, doc, hierarchy, events);
        self.commit_navigation(ui.ctx(), doc, before, events);
        self.drop_assets(&response, doc, events);
        self.pass = ui.ctx().cumulative_pass_nr();
        self.render(doc);
        if doc.world.view_is_growing() {
            ui.ctx().request_repaint();
        }
        if let Some(target) = &self.target {
            ui.painter().image(target.id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        self.overlay(ui, rect, doc);
        self.paint_ghost(ui, rect, doc);
        self.paint_cursor(ui, rect, doc);
        self.build_cursor(ui, rect, doc);
        self.shape_cursor(ui, rect, doc);
        if response.has_focus() {
            theme::focus_ring(ui, rect.shrink(1.));
        }
        self.camera_frame(ui, rect, doc, events);
        if self.clean {
            let mut leave = false;
            self.pill(ui, rect, 1, &format!("{}  {}", theme::icon::EYE, crate::keys::Cmd::CleanView.hint()), theme::TEXT_DIM, |ui| {
                leave = theme::icon_button_sized(ui, theme::icon::CLOSE, false, t("sceneview.leave_clean"), 22.).clicked();
            });
            self.clean = !leave;
            return;
        }
        self.toolbars(ui, rect, doc, events);
        let before = (self.cam, self.projection);
        self.orientation_gizmo(ui, rect, doc);
        self.commit_navigation(ui.ctx(), doc, before, events);
        if self.shaping() {
            self.shape_tools(ui, rect, doc, events);
        } else {
            self.shape_controls(ui, rect, doc);
            self.paint_controls(ui, rect, doc, events);
            self.build_controls(ui, rect, doc, events);
        }
        self.isolation_pill(ui, rect, doc);
        self.camera_preview(ui, rect, doc, events);
    }

    /// The floating toolbars over the view: the tools on the left (Q / W / E / R), the view options on the right.
    fn toolbars(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        use theme::icon;
        let short = rect.height() < 148.;
        let tiny = rect.height() < 96.;
        let strip = if short {
            Rect::from_min_size(rect.left_bottom() + egui::vec2(6., -40.), egui::vec2(rect.width() - 12., 36.))
        } else {
            Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), egui::vec2(40.0, rect.height() - 20.0))
        };
        let mut left = ui.new_child(egui::UiBuilder::new().id_salt("transform-tools").max_rect(strip).layout(if short {
            egui::Layout::left_to_right(egui::Align::Center)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        }));
        theme::overlay_frame().show(&mut left, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::splat(2.);
            let side = if short {
                ((strip.width() - if tiny { 74. } else { 24. }) / 6.).clamp(16., 28.)
            } else {
                ((rect.height() - 48.) / 6.).min(28.)
            };
            for (tool, glyph, label, key) in [
                (Tool::Select, icon::SELECT, "sceneview.select", Cmd::ToolSelect),
                (Tool::Move, icon::MOVE, "sceneview.move", Cmd::ToolMove),
                (Tool::Rotate, icon::ROTATE, "sceneview.rotate", Cmd::ToolRotate),
                (Tool::Scale, icon::SCALE, "sceneview.scale", Cmd::ToolScale),
            ] {
                let label = if self.shape.is_some() && tool == Tool::Scale { "view_tools.size" } else { label };
                if theme::icon_button_sized(ui, glyph, self.tool == tool, &with_keys(t(label), key), side).clicked() {
                    self.set_tool(tool);
                }
            }
            ui.add_space(2.0);
            if !short {
                let (line, _) = ui.allocate_exact_size(egui::vec2(side, 1.0), egui::Sense::hover());
                ui.painter().hline(line.x_range().shrink(4.0), line.center().y, Stroke::new(1.0, Color32::from_white_alpha(20)));
            }
            ui.add_space(2.0);
            if theme::icon_button_sized(ui, icon::MODEL, self.shaping(), &with_keys(t("solids.start"), Cmd::ToolSolids), side).clicked()
                && let Err(e) = self.toggle_shaping(doc)
            {
                events.push(SceneEvent::Error(e));
            }
            if theme::icon_button_sized(ui, icon::FRAME, false, &with_keys(t("sceneview.frame"), Cmd::Frame), side).clicked() {
                if let Some(id) = doc.primary().cloned() {
                    self.focus(doc, &id);
                } else {
                    events.push(SceneEvent::Info(t("sceneview.nothing_selected").into()));
                }
            }
        });

        let mut controls = rect.shrink(10.);
        if !short {
            controls.min.x += 46.;
        }
        if controls.width() < 40. || controls.height() < 34. {
            return;
        }
        let mut right = ui.new_child(
            egui::UiBuilder::new().id_salt("scene-options").max_rect(controls).layout(egui::Layout::right_to_left(egui::Align::Min)),
        );
        theme::overlay_frame().show(&mut right, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.;
                let compact = controls.width() < 206. || tiny;
                let labels = controls.width() >= 425.;
                let view = if !tiny && (compact || labels) && controls.width() >= 100.0 {
                    theme::tool_button(
                        ui,
                        icon::EYE,
                        &format!("{} {}", t("menu.view"), icon::CARET_DOWN),
                        theme::TEXT_DIM,
                        t("view_tools.view"),
                    )
                } else {
                    theme::icon_button(ui, icon::EYE, false, t("view_tools.view"))
                };
                egui::Popup::from_toggle_button_response(&view)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .width(260.0)
                    .show(|ui| {
                        ui.set_width(260.0);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        if compact {
                            theme::section_bar(ui, icon::SNAP, t("sections.axes_help"));
                            self.axes_controls(ui);
                            ui.separator();
                            self.snap_controls(ui);
                            ui.separator();
                        }
                        theme::section_bar(ui, icon::CAMERA, t("sections.projection"));
                        let camera = self.camera(doc);
                        let mut ortho = camera.ortho.is_some();
                        if ui.checkbox(&mut ortho, t("view_tools.ortho")).changed() {
                            self.toggle_projection(&camera);
                        }
                        ui.label(t("sections.fly_speed")).on_hover_text(t("studio.nav"));
                        ui.spacing_mut().slider_width = 154.;
                        ui.add(egui::Slider::new(&mut self.cam.speed, 0.2..=500.).logarithmic(true).suffix(" m/s").max_decimals(1));
                        self.view_controls(ui, doc);
                        theme::section_bar(ui, icon::EYE, t("sections.display"));
                        self.display_controls(ui);
                        ui.collapsing(t("view_tools.handles"), |ui| {
                            ui.horizontal(|ui| {
                                for pixels in [64., 88., 120., 144.] {
                                    ui.selectable_value(&mut self.gizmo_pixels, pixels, format!("{pixels}"));
                                }
                            });
                            ui.add(egui::Slider::new(&mut self.gizmo_stroke, 1.5..=5.).text(t("view_tools.stroke")));
                        });
                        ui.checkbox(&mut self.colliders.all, t("sceneview.colliders")).on_hover_text(t("sceneview.colliders_hint"));
                        ui.collapsing(format!("{}  {}", icon::KEYBOARD, t("view_tools.keys")), |ui| {
                            ui.add(egui::Label::new(t("sceneview.help")).wrap());
                        });
                    });
                if !tiny && controls.width() >= 145. && theme::icon_button(ui, icon::GRID, self.grid, &Cmd::ToggleGrid.hint()).clicked() {
                    self.grid = !self.grid;
                }
                if !compact {
                    self.camera_menu(ui, events);
                }
                if !compact {
                    theme::divider(ui);
                    let effective = self.snap != ui.input(|i| i.modifiers.command);
                    let step = self.step_label(effective);
                    let snap = theme::tool_button(
                        ui,
                        icon::SNAP,
                        &if labels { format!("{step} {}", icon::CARET_DOWN) } else { String::new() },
                        if effective { theme::ACCENT } else { theme::TEXT_DIM },
                        t("sceneview.snap_hint"),
                    );
                    egui::Popup::from_toggle_button_response(&snap)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .width(254.0)
                        .show(|ui| {
                            ui.set_width(254.0);
                            self.snap_controls(ui);
                        });
                    theme::divider(ui);
                    let (glyph, name) = match self.effective_space() {
                        Space::World => (icon::WORLD, t("sceneview.world")),
                        Space::Local => (icon::LOCAL, t("sceneview.local")),
                    };
                    let axes = theme::tool_button(
                        ui,
                        glyph,
                        &if labels { format!("{name} {}", icon::CARET_DOWN) } else { String::new() },
                        theme::TEXT_DIM,
                        if self.tool == Tool::Scale { t("view_tools.own") } else { t("sceneview.space_hint") },
                    );
                    egui::Popup::from_toggle_button_response(&axes)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .width(242.0)
                        .show(|ui| {
                            ui.set_width(242.0);
                            self.axes_controls(ui);
                        });
                }
            });
        });
    }

    /// The scale handles follow the selected object's axes; scaling must not change the move/rotate preference.
    fn effective_space(&self) -> Space {
        if self.tool == Tool::Scale { Space::Local } else { self.space }
    }

    fn axes_controls(&mut self, ui: &mut egui::Ui) {
        ui.strong(t("view_tools.axes"));
        if self.tool == Tool::Scale {
            let label = if self.shape.is_some() { "view_tools.shape_axes" } else { "view_tools.own" };
            ui.add(egui::Label::new(t(label)).wrap());
        } else {
            ui.radio_value(&mut self.space, Space::World, t("view_tools.world"));
            ui.radio_value(&mut self.space, Space::Local, t("view_tools.local"));
        }
        ui.separator();
        ui.strong(crate::keys::with_keys(t("sceneview.pivot"), Cmd::TogglePivot));
        ui.radio_value(&mut self.centered, false, t("sceneview.pivot_own"));
        ui.radio_value(&mut self.centered, true, t("sceneview.pivot_center"));
    }

    fn step_label(&self, effective: bool) -> String {
        if !effective {
            return t("view_tools.off").into();
        }
        match self.tool {
            Tool::Select => t("view_tools.on").into(),
            Tool::Move => format!("{:.2} {}", self.move_step, t("view_tools.metres")),
            Tool::Rotate => format!("{:.1}°", self.rotate_step_deg),
            Tool::Scale if self.shape.is_some() => format!("{:.2} {}", self.move_step, t("view_tools.metres")),
            Tool::Scale => format!("{:.0}%", self.scale_step * 100.0),
        }
    }

    fn snap_controls(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.checkbox(&mut self.snap, t("view_tools.enable"));
        ui.checkbox(&mut self.surface_drop, t("view_tools.surface")).on_hover_text(t("view_tools.surface_hint"));
        ui.separator();
        let mut percent = self.scale_step * 100.0;
        egui::Grid::new("snap-steps").spacing(egui::vec2(12.0, 6.0)).show(ui, |ui| {
            ui.label(t("sceneview.move"));
            ui.add_sized(
                [92.0, 23.0],
                egui::DragValue::new(&mut self.move_step)
                    .speed(0.05)
                    .range(0.01..=100.0)
                    .max_decimals(2)
                    .suffix(format!(" {}", t("view_tools.metres"))),
            );
            ui.end_row();
            ui.label(t("sceneview.rotate"));
            ui.add_sized(
                [92.0, 23.0],
                egui::DragValue::new(&mut self.rotate_step_deg).speed(0.5).range(1.0..=180.0).max_decimals(1).suffix("°"),
            );
            ui.end_row();
            ui.label(t("sceneview.scale"));
            if ui
                .add_sized([92.0, 23.0], egui::DragValue::new(&mut percent).speed(1.0).range(1.0..=1000.0).max_decimals(0).suffix("%"))
                .changed()
            {
                self.scale_step = percent / 100.0;
            }
            ui.end_row();
        });
        ui.add(egui::Label::new(RichText::new(t("view_tools.ctrl")).small().color(theme::TEXT_DIM)).wrap());
    }

    /// Escape belongs to the view itself. Every other key is a command of the workspace.
    fn keys(&mut self, ui: &egui::Ui, response: &egui::Response, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        if self.dragging.is_some() || self.candidate.is_some() || self.marquee.is_some() {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.candidate = None;
                self.marquee = None;
                self.cancel_drag(doc);
            }
            return;
        }
        if self.looking
            || self.secondary.is_some()
            || (!response.has_focus() && (!response.hovered() || ui.ctx().egui_wants_keyboard_input()))
            || ui.ctx().text_edit_focused()
            || egui::Popup::is_any_open(ui.ctx())
        {
            return;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.shaping() {
                self.escape_shaping(doc);
                return;
            }
            self.finish_shape();
            self.leave_build(doc);
            if let Err(e) = self.finish_paint(doc) {
                events.push(SceneEvent::Error(e));
            }
        }
    }

    fn gizmo(&self, doc: &SceneDocument, cam: &Camera, screen: Vec2) -> Option<Gizmo> {
        if self.tool == Tool::Select || !self.handles || self.clean || self.painting() || self.building() || self.shaping() {
            return None;
        }
        if self.shape.is_some() {
            return self.shape_gizmo(doc, cam, screen);
        }
        if doc.masked(doc.primary()?) || doc.selection().iter().all(|id| doc.is_locked(id)) {
            return None;
        }
        let oid = doc.object(doc.primary()?)?;
        let world = doc.world.scene.world_matrix(oid);
        let origin = if self.centered { self.selection_center(doc) } else { world.w_axis.truncate() };
        // Keep the hit target finite at zero scale, so a failed world
        // drag can explain which parent needs repair in the inspector.
        let rotation = if world.determinant().is_normal() { world.to_scale_rotation_translation().1 } else { Quat::IDENTITY };
        let mut gizmo = Gizmo::new(origin, rotation, self.effective_space(), cam, screen.y);
        // Painting and picking share this size. Reserve the floating toolbar and the arrow tip.
        let (p, _) = cam.world_to_screen(origin, screen)?;
        let room = (p.x - 12.).min(screen.x - p.x - 12.).min(p.y - 56.).min(screen.y - p.y - 12.);
        if room < 18. {
            return None;
        }
        gizmo.size *= self.gizmo_pixels.min(room) / super::gizmo::GIZMO_PIXELS;
        Some(gizmo)
    }

    fn mouse(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let cam = self.camera(doc);
        if self.dragging.is_none() && !self.clean && self.tools.mouse(ui, response, &cam, rect) {
            self.candidate = None;
            return;
        }
        let screen = Vec2::new(rect.width(), rect.height());
        let local = |p: Pos2| Vec2::new(p.x - rect.min.x, p.y - rect.min.y);
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let primary = egui::PointerButton::Primary;
        if ui.input(|i| i.pointer.primary_pressed())
            && response.is_pointer_button_down_on()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let mouse = local(p);
            if self.shape.is_some() {
                self.candidate = self.shape_drag(doc, &cam, screen, mouse);
            } else if let Some(g) = self.gizmo(doc, &cam, screen)
                && let Some(handle) = g.hit(self.tool, &cam, screen, mouse)
                && let Some(drag) = Drag::begin(self.tool, handle, g, &cam, screen, mouse)
            {
                let nodes: Vec<_> = doc
                    .selected_roots()
                    .into_iter()
                    .filter(|id| !doc.is_locked(id))
                    .filter_map(|id| {
                        let oid = doc.object(&id)?;
                        let o = &doc.world.scene[oid];
                        let parent = o.parent().map_or(Mat4::IDENTITY, |p| doc.world.scene.world_matrix(p));
                        Some((id, NodeStart { local: o.transform, parent }))
                    })
                    .collect();
                if let Some(reason) = nodes.iter().find_map(|(id, node)| doc.checked_parent_inverse(id, node.parent).err()) {
                    self.candidate = None;
                    events.push(SceneEvent::Error(reason));
                    return;
                }
                self.candidate = Some(Dragging { drag, target: DragTarget::Nodes(nodes), last: None, copies: false, applied: false });
            }
        }
        if response.drag_started_by(primary) {
            self.dragging = self.candidate.take();
            if ui.input(|i| i.modifiers.alt)
                && let Some(drag) = &mut self.dragging
                && let Err(e) = drag.copy(doc)
            {
                self.dragging = None;
                events.push(SceneEvent::Error(e));
            }
            if self.dragging.is_none() && self.shape.is_none() && !response.dnd_hover_payload::<AssetDrag>().is_some() {
                self.marquee = ui.input(|i| i.pointer.press_origin());
            }
        } else if self.candidate.is_some() && !ui.input(|i| i.pointer.primary_down()) {
            self.candidate = None;
            return;
        }
        if let Some(d) = &mut self.dragging {
            if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
                let step = if self.snap != ctrl {
                    Some(match d.drag.tool {
                        Tool::Rotate => self.rotate_step_deg.to_radians(),
                        Tool::Scale => self.scale_step,
                        _ => self.move_step,
                    })
                } else {
                    None
                };
                if let Some(delta) = d.drag.update(&cam, screen, local(p), step)
                    && d.last != Some(delta)
                    && let Err(e) = d.apply(doc, delta)
                {
                    events.push(SceneEvent::Error(e));
                }
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.dragging = None;
                doc.end_interaction();
            }
            ui.ctx().request_repaint();
            return;
        }
        if self.marquee.is_some() {
            self.select_marquee(ui, rect, doc);
            return;
        }
        if response.clicked() {
            let Some(p) = response.interact_pointer_pos() else { return };
            match self.pick(doc, &cam, screen, local(p)) {
                Some(id) if ctrl || shift => doc.toggle(id),
                Some(id) => doc.select(id),
                None if !ctrl && !shift => doc.clear_selection(),
                None => {}
            }
        }
        if response.double_clicked()
            && let Some(id) = doc.primary().cloned()
        {
            self.focus(doc, &id);
        }
    }

    fn cancel_drag(&mut self, doc: &mut SceneDocument) {
        if let Some(d) = self.dragging.take() {
            d.cancel(doc);
        }
    }

    /// The node under the mouse: lights, cameras and empties by their icon, else the meshes.
    fn pick(&self, doc: &SceneDocument, cam: &Camera, screen: Vec2, mouse: Vec2) -> Option<NodeId> {
        if let Some(marker) = self.markers(doc, cam, screen).into_iter().find(|m| m.hit(mouse) && !doc.is_locked(m.id)) {
            return Some(marker.id.clone());
        }
        let (origin, dir) = cam.screen_to_ray(mouse, screen);
        let hit = pick_visible(doc, cam.position, origin, dir, cam.far.max(1000.))?;
        doc.id_of(hit.object)
    }

    // ------------------------------------------------------------------ overlay

    fn overlay(&mut self, ui: &egui::Ui, rect: Rect, doc: &SceneDocument) {
        let painter = ui.painter_at(rect);
        let cam = self.camera(doc);
        let screen = Vec2::new(rect.width(), rect.height());
        let to_pos = |p: Vec2| Pos2::new(rect.min.x + p.x, rect.min.y + p.y);
        let project = |p: Vec3| cam.world_to_screen(p, screen).map(|(px, _)| to_pos(px));
        let segment = |a: Vec3, b: Vec3, stroke: Stroke| {
            if let Some((a, b)) = clip_segment(&cam, a, b)
                && let (Some(pa), Some(pb)) = (project(a), project(b))
            {
                painter.line_segment([pa, pb], stroke);
            }
        };
        if self.grid && !self.clean {
            for i in -GRID..=GRID {
                let f = i as f32;
                let (color, width) = match i {
                    0 => (None, 1.5),
                    i if i % 10 == 0 => (Some(Color32::from_white_alpha(60)), 1.0),
                    _ => (Some(Color32::from_white_alpha(22)), 1.0),
                };
                let g = GRID as f32;
                segment(Vec3::new(f, 0.0, -g), Vec3::new(f, 0.0, g), Stroke::new(width, color.unwrap_or(AXIS_COLORS[2])));
                segment(Vec3::new(-g, 0.0, f), Vec3::new(g, 0.0, f), Stroke::new(width, color.unwrap_or(AXIS_COLORS[0])));
            }
        }
        self.camera_bounds(doc, &mut |a, b, stroke| segment(a, b, stroke));
        for marker in self.markers(doc, &cam, screen) {
            let p = to_pos(marker.pos);
            if marker.compact {
                // A quiet, hollow pivot is enough when the children already show the group.
                painter.circle_stroke(p, 4.5, Stroke::new(3.0, theme::PANEL.gamma_multiply(0.65)));
                painter.circle_stroke(p, 4.5, Stroke::new(1.25, theme::TEXT));
                continue;
            }
            let selected = marker.rank <= MarkerRank::Selected;
            let (glyph, tint) = super::hierarchy::kind_icon(doc, marker.id);
            let color = if selected {
                theme::ACCENT
            } else if glyph == theme::icon::EMPTY {
                theme::TEXT
            } else {
                tint
            };
            painter.circle_filled(p, 11.0, theme::PANEL.gamma_multiply(0.78));
            if selected {
                painter.circle_stroke(p, 11.0, Stroke::new(1.5, theme::ACCENT));
            }
            theme::symbol(&painter, p, glyph, 15.0, color);
        }
        // The extra visual bounds would obscure the editable collision volume.
        for id in doc.selection().iter().filter(|id| self.shape.is_none() && !self.shaping() && !self.clean && !doc.masked(id)) {
            let Some(oid) = doc.object(id) else { continue };
            let c = if let Some(bounds) = terrain_bounds(doc, oid) {
                bounds.corners()
            } else {
                let b = doc.world.scene[oid].local_bounds();
                if b.is_empty() {
                    continue;
                }
                let m = doc.world.scene.world_matrix(oid);
                box_corners(b.min, b.max).map(|p| m.transform_point3(p))
            };
            for (a, z) in BOX_EDGES {
                segment(c[a], c[z], Stroke::new(1.5, if doc.is_locked(id) { theme::WARN } else { theme::ACCENT }));
            }
        }
        self.paint_peers(&painter, doc, &project, &segment);
        for outline in if self.clean || self.shaping() { &[] } else { self.colliders.outlines(doc) } {
            let tint = if outline.sensor { Color32::from_rgb(228, 143, 255) } else { Color32::from_rgb(100, 235, 155) };
            let stroke = if outline.selected { Stroke::new(2., tint) } else { Stroke::new(1., tint.gamma_multiply(0.58)) };
            for &[a, b] in &outline.lines {
                if !outline.sensor {
                    segment(a, b, stroke);
                } else if let Some((a, b)) = clip_segment(&cam, a, b)
                    && let (Some(a), Some(b)) = (project(a), project(b))
                {
                    // Bound tessellation even when the camera intersects the
                    // shape: a near-clipped edge can project far offscreen.
                    let count = (a.distance(b) / 11.).ceil().clamp(1., 96.) as usize;
                    for k in 0..count {
                        let step = (b - a) / count as f32;
                        let start = a + step * k as f32;
                        painter.line_segment([start, start + step * 0.62], stroke);
                    }
                }
            }
        }
        if !self.clean {
            self.tools.paint(&painter, &cam, rect);
        }
        self.paint_shape(ui, rect, doc, &cam, screen);
        // The gizmo.
        if let Some(g) = self.gizmo(doc, &cam, screen) {
            let hover = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| rect.contains(*p))
                .and_then(|p| g.hit(self.tool, &cam, screen, Vec2::new(p.x - rect.min.x, p.y - rect.min.y)));
            let active = self.dragging.as_ref().map(|d| d.drag.handle);
            let color = |h: Handle, base: Color32| if active == Some(h) || (active.is_none() && hover == Some(h)) { HOT } else { base };
            for (axis, &axis_color) in AXIS_COLORS.iter().enumerate() {
                let c = color(Handle::Axis(axis), axis_color);
                // Keep the tool's silhouette visible even against a matching
                // grid or a white sky. Selection also changes weight, not just hue.
                let shadow = theme::AXIS_INK;
                let width = self.gizmo_stroke + if c == HOT { 1.5 } else { 0. };
                match self.tool {
                    Tool::Rotate => {
                        let ring = g.ring(axis);
                        for stroke in [Stroke::new(width + 2.5, shadow), Stroke::new(width, c)] {
                            for w in ring.windows(2) {
                                segment(w[0], w[1], stroke);
                            }
                        }
                    }
                    _ => {
                        let tip = g.tip(axis);
                        segment(g.origin, tip, Stroke::new(width + 3., shadow));
                        segment(g.origin, tip, Stroke::new(width, c));
                        if let Some(tip) = project(tip) {
                            if self.tool == Tool::Scale {
                                let rect = Rect::from_center_size(tip, egui::Vec2::splat(11. + width));
                                painter.rect_filled(rect.expand(1.5), 1., shadow);
                                painter.rect_filled(rect, 1., c);
                            } else if let Some(base) = project(g.origin) {
                                let d = (tip - base).normalized();
                                let foot = tip - d * (12. + width);
                                let wing = d.rot90() * (5. + width * 0.5);
                                painter.add(egui::Shape::convex_polygon(vec![tip, foot + wing, foot - wing], c, Stroke::new(1.5, shadow)));
                            }
                        }
                        if self.tool == Tool::Move {
                            let q = g.plane_corners(axis).map(project);
                            if let [Some(a), Some(b), Some(cc), Some(d)] = q {
                                let fill = color(Handle::Plane(axis), axis_color).gamma_multiply(0.35);
                                painter.add(egui::Shape::convex_polygon(vec![a, b, cc, d], fill, Stroke::new(1.0, axis_color)));
                            }
                        }
                    }
                }
            }
            if self.tool != Tool::Rotate
                && let Some(o) = project(g.origin)
            {
                painter.circle_stroke(o, 6.0, Stroke::new(5.0, theme::AXIS_INK));
                painter.circle_stroke(o, 6.0, Stroke::new(2.0, color(Handle::Center, Color32::WHITE)));
            }
        }
        if let Some(e) = &self.error {
            let short = if e.chars().count() > 96 { format!("{}...", e.chars().take(93).collect::<String>()) } else { e.clone() };
            let msg = format!("{} {}: {short}", theme::icon::WARN, t("editor_ui.viewport_render_error"));
            let galley = painter.layout(msg, FontId::proportional(11.5), theme::ERROR, (rect.width() - 48.0).max(120.0));
            let banner = Rect::from_center_size(
                egui::pos2(rect.center().x, rect.bottom() - 28.0 - galley.size().y * 0.5),
                galley.size() + egui::vec2(16.0, 8.0),
            );
            painter.rect(
                banner,
                6.0,
                Color32::from_rgba_unmultiplied(0x22, 0x14, 0x16, 0xee),
                Stroke::new(1.0, theme::ERROR.gamma_multiply(0.75)),
                egui::StrokeKind::Inside,
            );
            painter.galley(banner.min + egui::vec2(8.0, 4.0), galley, theme::ERROR);
        }
        if let Some(drag) = &self.dragging
            && let Some(delta) = drag.last
            && let Some(cursor) = ui.input(|i| i.pointer.latest_pos())
        {
            let local = |v: Vec3| {
                if let Handle::Axis(index) = drag.drag.handle {
                    format!("{} {:+.3}", ["X", "Y", "Z"][index], v.dot(drag.drag.gizmo.axes[index]))
                } else {
                    format!("{:.3}", v.length())
                }
            };
            let value = match delta {
                Delta::Translate(v) => format!("Δ{} {}", local(v), t("view_tools.metres")),
                Delta::Rotate { angle, .. } => format!("{:+.2}°", angle.to_degrees()),
                Delta::Scale(scale) => {
                    let i = if let Handle::Axis(i) = drag.drag.handle { i } else { 0 };
                    format!("×{:.3}", scale[i])
                }
            };
            let snap = self.step_label(self.snap != ui.input(|i| i.modifiers.command));
            let info = format!("{value}  ·  {}: {snap}  ·  Esc", t("view_tools.snap"));
            let text = painter.layout_no_wrap(info, FontId::proportional(12.), Color32::WHITE);
            let area = Rect::from_min_size(cursor + egui::vec2(16., 22.), text.size() + egui::vec2(12., 8.));
            let margin = egui::Vec2::splat(4.);
            let origin = area.min.min(rect.max - area.size() - margin).max(rect.min + margin);
            let area = Rect::from_min_size(origin, area.size());
            painter.rect_filled(area, theme::RADIUS, Color32::from_black_alpha(212));
            painter.galley(area.min + egui::vec2(6., 4.), text, Color32::WHITE);
        }
        if rect.height() < 197. {
            return;
        }
        if self.wants_keyboard() {
            let label = format!("{}   {:.1} m/s", theme::icon::CAMERA, self.cam.speed);
            let text = painter.layout_no_wrap(label, FontId::monospace(12.), theme::TEXT);
            let at = rect.right_bottom() - text.size() - egui::vec2(15., 14.);
            painter.rect_filled(Rect::from_min_size(at, text.size()).expand2(egui::vec2(7., 4.)), 3., Color32::from_black_alpha(185));
            painter.galley(at, text, theme::TEXT);
        }
    }
}

impl Drop for SceneView {
    fn drop(&mut self) {
        self.free_preview();
        if let (Some(rs), Some(target)) = (&self.gpu, &self.target) {
            rs.renderer.write().free_texture(&target.id);
        }
    }
}

/// A texture the engine renders into and egui draws. `old` is the egui id to reuse.
fn make_target(
    rs: &egui_wgpu::RenderState,
    label: &str,
    size: (u32, u32),
    old: Option<egui::TextureId>,
) -> (wgpu::Texture, wgpu::TextureView, egui::TextureId) {
    let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[VIEW_FORMAT],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor { format: Some(VIEW_FORMAT), ..Default::default() });
    let egui_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut egui_renderer = rs.renderer.write();
    let id = match old {
        Some(id) => {
            egui_renderer.update_egui_texture_from_wgpu_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear, id);
            id
        }
        None => egui_renderer.register_native_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear),
    };
    (texture, view, id)
}

/// The command for the current state of a drag: the changed transform properties of every moved node, in one batch.
fn drag_command(tool: Tool, delta: Delta, pivot: Vec3, nodes: &[(NodeId, NodeStart)]) -> Command {
    let mut cmds = Vec::new();
    for (id, start) in nodes {
        let t = apply_delta(delta, pivot, start);
        let set = |path: &str, value: Value| Command::SetProperty { node: id.clone(), path: path.into(), value };
        if matches!(tool, Tool::Move | Tool::Rotate) {
            cmds.push(set("transform.position", Value::Vec3(t.position.to_array())));
        }
        if tool == Tool::Rotate {
            cmds.push(set("transform.rotation", euler_degrees(t.rotation)));
        }
        if tool == Tool::Scale {
            cmds.push(set("transform.scale", Value::Vec3(t.scale.to_array())));
        }
    }
    Command::Batch(cmds)
}

/// Clicks go through what the view hides and through locked objects.
fn pick_visible(doc: &SceneDocument, eye: Vec3, origin: Vec3, ray: Vec3, far: f32) -> Option<engine::PickHit> {
    doc.cast(eye, origin, ray, far, SceneDocument::untouchable)
}

/// Match object picking: snap to actual triangles of the frontmost visible mesh, not a collider or its AABB.
/// A locked floor is still a floor.
fn surface_point(doc: &SceneDocument, eye: Vec3, origin: Vec3, ray: Vec3, far: f32) -> Option<Vec3> {
    let hidden = |doc: &SceneDocument, oid: ObjectId| doc.id_of(oid).is_some_and(|id| doc.masked(&id));
    doc.cast(eye, origin, ray, far, hidden).map(|h| h.point).filter(|p| p.is_finite())
}

/// SceneDocument takes positions in the parent's space. A nested instance must hit the
/// same displayed point even if the open prefab's own root is rotated, scaled or offset.
pub(super) fn root_position(doc: &SceneDocument, position: Vec3) -> Result<Vec3, String> {
    let local = if doc.kind() == engine::doc::FileKind::Prefab
        && let Some(root) = doc.roots().first().and_then(|id| doc.object(id))
    {
        let parent = doc.world.scene.world_matrix(root);
        if !parent.is_finite() || parent.determinant().abs() < 1e-12 {
            return Err(t("view_tools.singular").to_owned());
        }
        parent.inverse().transform_point3(position)
    } else {
        position
    };
    if !local.is_finite() {
        return Err(t("view_tools.singular").to_owned());
    }
    Ok(local)
}

pub(crate) fn place_prefab(doc: &mut SceneDocument, prefab: &str, position: Vec3) -> Result<NodeId, String> {
    let local = root_position(doc, position)?;
    doc.instantiate_prefab(prefab, None, local)
}

/// Where new nodes go: the ground point the camera looks at, 3 to 30 m away (straight ahead at 8 m when the camera
/// looks up or along the ground).
pub fn spawn_point(pos: Vec3, forward: Vec3) -> Vec3 {
    let fallback = || {
        let p = pos + forward * 8.0;
        Vec3::new(p.x, 0.0, p.z)
    };
    match super::gizmo::plane_hit(Vec3::ZERO, Vec3::Y, pos, forward) {
        Some(hit) => {
            let d = hit - pos;
            let len = d.length();
            if len < 1e-3 {
                return fallback();
            }
            let p = pos + d / len * len.clamp(3.0, 30.0);
            Vec3::new(p.x, 0.0, p.z)
        }
        None => fallback(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MarkerRank {
    Primary,
    Selected,
    ActiveCamera,
    CameraOrLight,
    Empty,
    Group,
}

struct Marker<'a> {
    id: &'a NodeId,
    pos: Vec2,
    depth: f32,
    rank: MarkerRank,
    compact: bool,
}

impl Marker<'_> {
    fn hit(&self, mouse: Vec2) -> bool {
        let radius = if self.compact { 6.0 } else { 12.0 };
        self.pos.distance_squared(mouse) <= radius * radius
    }
}

impl SceneView {
    /// Resolve in logical screen points, never offsetting a target from its actual pivot.
    /// Both drawing and picking use this order; suppressed pivots must not intercept a mesh click.
    fn markers<'a>(&self, doc: &'a SceneDocument, cam: &Camera, screen: Vec2) -> Vec<Marker<'a>> {
        use std::collections::{HashMap, HashSet};
        if !self.icons || self.clean {
            return Vec::new();
        }
        const GAP: f32 = 26.0; // 22 pt icon, outline and breathing space
        const GROUP_GAP: f32 = 48.0; // also the search cell size
        let scene = &doc.world.scene;
        let active = scene.active_camera_node();
        let selection: HashSet<_> = doc.selection().iter().collect();
        let center = self.gizmo(doc, cam, screen).and_then(|g| cam.world_to_screen(g.origin, screen));
        let mut candidates = Vec::new();
        for (oid, node) in scene.objects() {
            if !shows_icon(doc, oid) {
                continue;
            }
            let Some(id) = doc.world.node_id_of(oid) else { continue };
            if doc.masked(id) || self.through.as_ref().is_some_and(|t| t.id == *id) {
                continue;
            }
            let Some((pos, depth)) = cam.world_to_screen(scene.world_position(oid), screen) else { continue };
            if !(0.0..=1.0).contains(&depth) || !(0.0..screen.x).contains(&pos.x) || !(0.0..screen.y).contains(&pos.y) {
                continue;
            }
            let rank = if doc.primary() == Some(id) {
                MarkerRank::Primary
            } else if selection.contains(id) {
                MarkerRank::Selected
            } else if active == Some(oid) {
                MarkerRank::ActiveCamera
            } else if node.camera().is_some() || node.light.is_some() {
                MarkerRank::CameraOrLight
            } else if node.child_ids().is_empty() {
                MarkerRank::Empty
            } else {
                // In particular, keep group roots out of the selected terrain's move handle.
                if center.is_some_and(|(p, _)| p.distance_squared(pos) < GAP * GAP) {
                    continue;
                }
                MarkerRank::Group
            };
            candidates.push(Marker { id, pos, depth, rank, compact: false });
        }
        // Nearest first for peers, stable node id for coincident pivots.
        candidates.sort_unstable_by(|a, b| a.rank.cmp(&b.rank).then_with(|| a.depth.total_cmp(&b.depth)).then_with(|| a.id.cmp(b.id)));
        // Only accepted points occupy cells. Check their neighbours too: a cell edge is not a gap.
        let mut cells = HashMap::<(i32, i32), Vec<usize>>::new();
        let mut kept: Vec<Marker<'a>> = Vec::new();
        'next: for mut m in candidates {
            let x = (m.pos.x / GROUP_GAP) as i32;
            let y = (m.pos.y / GROUP_GAP) as i32;
            for row in y - 1..=y + 1 {
                for col in x - 1..=x + 1 {
                    let Some(indices) = cells.get(&(col, row)) else { continue };
                    for &index in indices {
                        let other = &mut kept[index];
                        let distance = m.pos.distance_squared(other.pos);
                        if m.rank == MarkerRank::Group && distance < GROUP_GAP * GROUP_GAP {
                            if other.rank == MarkerRank::Group {
                                other.compact = true;
                                continue 'next;
                            }
                            // The pivot still fits beside a light/camera in its smaller form.
                            m.compact = true;
                        }
                        if distance < GAP * GAP {
                            continue 'next;
                        }
                    }
                }
            }
            cells.entry((x, y)).or_default().push(kept.len());
            kept.push(m);
        }
        kept
    }
}

/// The same marker must be visible and clickable. An active terrain already has a surface:
/// an empty-node icon at its pivot would pick through another object in front of it.
fn shows_icon(doc: &SceneDocument, oid: ObjectId) -> bool {
    let node = &doc.world.scene[oid];
    node.mesh.is_none() && doc.world.scene.is_visible(oid) && (node.terrain_spec.is_none() || doc.world.terrain_for_object(oid).is_none())
}

/// Include the owner's own mesh and only the active terrain's registered render parts. The
/// collider, arbitrary child props and unrelated transient helpers do not enlarge its frame.
fn terrain_bounds(doc: &SceneDocument, owner: ObjectId) -> Option<engine::Aabb> {
    let scene = &doc.world.scene;
    scene.get(owner)?.terrain_spec.as_ref()?;
    let id = doc.world.terrain_for_object(owner)?;
    let terrain = doc.world.terrains.get(id)?;
    let root = terrain.object()?;
    let helper = scene.get(root)?;
    if !helper.is_transient() || helper.parent() != Some(owner) || helper.terrain() != Some(id) {
        return None;
    }
    let mut bounds = scene.world_bounds(owner);
    for part in terrain.chunk_objects() {
        if let Some(chunk) = scene.get(part)
            && chunk.is_transient()
            && chunk.parent() == Some(root)
            && chunk.terrain() == Some(id)
            && chunk.mesh.is_some()
        {
            bounds = bounds.union(&scene.world_bounds(part));
        }
    }
    (!bounds.is_empty()).then_some(bounds)
}

/// Center and radius of what a node shows (its mesh bounds, or 1 m around it).
fn node_sphere(doc: &SceneDocument, oid: ObjectId) -> (Vec3, f32) {
    let b = terrain_bounds(doc, oid).unwrap_or_else(|| doc.branch_bounds(oid));
    if b.is_empty() || b.min == b.max {
        return (doc.world.scene.world_position(oid), 1.0);
    }
    ((b.min + b.max) * 0.5, ((b.max - b.min).length() * 0.5).max(0.25))
}

/// The part of a segment in front of the camera's near plane (`None` when it is all behind).
pub fn clip_segment(cam: &Camera, a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
    let near = cam.near.max(0.01) * 1.5;
    let f = cam.forward();
    let (da, db) = ((a - cam.position).dot(f) - near, (b - cam.position).dot(f) - near);
    match (da >= 0.0, db >= 0.0) {
        (true, true) => Some((a, b)),
        (false, false) => None,
        (true, false) => Some((a, a + (b - a) * (da / (da - db)))),
        (false, true) => Some((b + (a - b) * (db / (db - da)), b)),
    }
}

/// The 8 corners of a box; index bits: x (1), y (2), z (4).
fn box_corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z })
    })
}

/// The 12 edges of [`box_corners`].
const BOX_EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
