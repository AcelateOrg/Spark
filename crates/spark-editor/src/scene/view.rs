//! The scene view: the edited document drawn by the engine on egui's GPU device, a fly camera, picking and the
//! move / rotate / scale gizmos. No script runs here: the document world is drawn as it is.
//!
//! Every gizmo drag is one command per frame through `SceneDocument::apply_continuous` (one undo step per drag), so
//! the inspector, the hierarchy, undo and the live game all see the same edits.

use std::path::Path;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Stroke};
use eframe::egui_wgpu::{self, wgpu};
use engine::physics::ColliderDebug;
use engine::{Camera, Command, Mat4, NodeId, ObjectId, Quat, Renderer, Vec2, Vec3};
use spark_reflect::Value;

use super::document::{SceneDocument, euler_degrees};
use super::gizmo::{Delta, Drag, Gizmo, Handle, NodeStart, Space, Tool, apply_delta};
use super::{AssetDrag, SceneEvent};
use crate::i18n::t;
use crate::theme;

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
    speed: f32,
}

impl Default for Fly {
    fn default() -> Self {
        Self { pos: Vec3::new(6.0, 5.0, 10.0), yaw: 0.54, pitch: -0.33, speed: 8.0 }
    }
}

impl Fly {
    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
    fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }
    fn right(&self) -> Vec3 {
        self.rotation() * Vec3::X
    }
}

/// A gizmo drag in progress.
struct Dragging {
    drag: Drag,
    /// Every moved node and where it started.
    nodes: Vec<(NodeId, NodeStart)>,
    last: Option<Delta>,
    /// An edit of this drag reached the document: Escape undoes it. A drag whose every edit failed made no undo step,
    /// and an undo would revert an earlier, unrelated edit.
    applied: bool,
}

impl Dragging {
    fn apply(&mut self, doc: &mut SceneDocument, delta: Delta) -> Result<(), String> {
        self.last = Some(delta);
        doc.apply_continuous(drag_command(self.drag.tool, delta, self.drag.gizmo.origin, &self.nodes))?;
        self.applied = true;
        Ok(())
    }

    fn cancel(self, doc: &mut SceneDocument) {
        doc.end_interaction();
        if self.applied {
            let _ = doc.undo();
        }
    }
}

struct ColliderOutline {
    sensor: bool,
    lines: Vec<[Vec3; 2]>,
}

/// Keep shape building (including convex hulls) off the repaint path while the document is unchanged.
#[derive(Default)]
struct ColliderOverlay {
    debug: ColliderDebug,
    revision: Option<(u64, u64)>,
    selected: Vec<ObjectId>,
    outlines: Vec<ColliderOutline>,
}

impl ColliderOverlay {
    fn outlines(&mut self, doc: &SceneDocument) -> &[ColliderOutline] {
        // A mesh reload replaces its data in place without touching the document's undo history or revision.
        let revision = (doc.revision(), doc.world.assets.mesh_edits());
        let selected = || doc.selection().iter().filter_map(|id| doc.object(id));
        if self.revision == Some(revision) && selected().eq(self.selected.iter().copied()) {
            return &self.outlines;
        }
        self.revision = Some(revision);
        self.selected.clear();
        self.selected.extend(selected());
        self.outlines.clear();
        for &id in &self.selected {
            if let Some(body) = &doc.world.scene[id].body {
                let mut lines = Vec::new();
                self.debug.lines(&doc.world, id, |line| lines.push(line));
                self.outlines.push(ColliderOutline { sensor: body.sensor, lines });
            }
        }
        &self.outlines
    }
}

pub struct SceneView {
    gpu: Option<egui_wgpu::RenderState>,
    renderer: Option<Renderer>,
    target: Option<Target>,
    cam: Fly,
    tool: Tool,
    space: Space,
    snap: bool,
    surface_drop: bool,
    grid: bool,
    colliders: Option<ColliderOverlay>,
    move_step: f32,
    rotate_step_deg: f32,
    scale_step: f32,
    dragging: Option<Dragging>,
    looking: bool,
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
            target: None,
            cam: Fly::default(),
            tool: Tool::Move,
            space: Space::World,
            snap: false,
            surface_drop: false,
            grid: true,
            colliders: None,
            move_step: 0.5,
            rotate_step_deg: 15.0,
            scale_step: 0.1,
            dragging: None,
            looking: false,
            error: None,
            gpu_error: None,
        }
    }

    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        if self.gpu.is_none() {
            self.gpu = gpu.cloned();
        }
    }

    /// The right mouse button is held: WASD flies the camera.
    pub fn wants_keyboard(&self) -> bool {
        self.looking
    }

    /// The camera the view draws with (pose of the fly camera, lens of the scene camera).
    fn camera(&self, doc: &SceneDocument) -> Camera {
        let mut c = doc.world.scene.camera;
        c.position = self.cam.pos;
        c.rotation = self.cam.rotation();
        c
    }

    /// Where new nodes go: the ground point in front of the camera, 3 to 30 m away.
    pub fn spawn_point(&self) -> Vec3 {
        spawn_point(self.cam.pos, self.cam.forward())
    }

    /// Moves the camera so the node fills the view.
    pub fn focus(&mut self, doc: &SceneDocument, id: &NodeId) {
        let Some(oid) = doc.object(id) else { return };
        let (center, radius) = node_sphere(doc, oid);
        let fov = doc.world.scene.camera.fov.clamp(10.0, 120.0).to_radians();
        let distance = (radius / (fov * 0.5).tan() * 1.4).max(1.5);
        self.cam.pos = center - self.cam.forward() * distance;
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
        let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spark scene view"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[VIEW_FORMAT],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor { format: Some(VIEW_FORMAT), ..Default::default() });
        let egui_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut egui_renderer = rs.renderer.write();
        let id = match &self.target {
            Some(old) => {
                egui_renderer.update_egui_texture_from_wgpu_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => egui_renderer.register_native_texture(&rs.device, &egui_view, wgpu::FilterMode::Linear),
        };
        self.target = Some(Target { _texture: texture, view, id, size });
        true
    }

    fn render(&mut self, doc: &mut SceneDocument) {
        let cam = self.camera(doc);
        let (Some(r), Some(target)) = (&mut self.renderer, &self.target) else { return };
        let saved = doc.world.scene.camera;
        doc.world.scene.camera = cam;
        doc.world.canvas.set_output_size(target.size.0, target.size.1);
        let world = &doc.world;
        let result = crate::workspace::run_guarded(|| r.render_to_view(world, &target.view, VIEW_FORMAT));
        doc.world.scene.camera = saved;
        self.error = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) | Err(e) => Some(e),
        };
    }

    // ------------------------------------------------------------------ ui

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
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
        // No keyboard focus is taken: the view's keys work while it is hovered, and Ctrl+Z / Ctrl+S stay with the
        // workspace (a focused widget would make them look like typing).
        if response.clicked() || response.drag_started() {
            ui.ctx().memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        self.fly(ui, &response);
        self.keys(ui, &response, doc, events);
        self.mouse(ui, &response, rect, doc, events);
        let drop_hint = response.dnd_hover_payload::<AssetDrag>().and_then(|path| self.drop_asset(&path.0, &response, doc, events));
        self.render(doc);
        if let Some(target) = &self.target {
            ui.painter().image(target.id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        self.overlay(ui, rect, doc);
        if let Some((pos, label, valid)) = drop_hint {
            let paint = ui.painter_at(rect);
            let color = if valid { theme::OK } else { theme::WARN };
            paint.circle_stroke(pos, 7.0, Stroke::new(2.0, color));
            if !valid {
                ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
            }
            if rect.width() > 160.0 && rect.height() > 95.0 {
                let text = paint.layout(label.to_owned(), FontId::proportional(12.0), color, rect.width() - 24.0);
                let center = rect.center_bottom() - egui::vec2(0.0, text.size().y * 0.5 + 13.0);
                let area = Rect::from_center_size(center, text.size());
                paint.rect_filled(area.expand(5.0), theme::RADIUS, theme::PANEL);
                paint.galley(area.min, text, color);
            }
        }
        self.orientation_gizmo(ui, rect);
        self.toolbars(ui, rect, doc, events);
    }

    /// Interactive 3D orientation axis gizmo in the top-right corner of the viewport (s&box / Blender style).
    /// Displays camera-relative X/Y/Z axes; clicking an axis snaps the camera to view along it.
    fn orientation_gizmo(&mut self, ui: &mut egui::Ui, rect: Rect) {
        if rect.width() < 200.0 || rect.height() < 160.0 {
            return;
        }
        let radius = 26.0;
        let center = egui::pos2(rect.right() - radius - 18.0, rect.top() + 54.0 + radius);
        let gizmo_rect = Rect::from_center_size(center, egui::vec2((radius + 10.0) * 2.0, (radius + 10.0) * 2.0));
        let resp = ui.interact(gizmo_rect, ui.id().with("viewport-orientation-gizmo"), egui::Sense::click());
        let painter = ui.painter_at(rect);

        // Subtle dark circular backdrop when hovered or always faint.
        let bg_alpha = if resp.hovered() { 140 } else { 75 };
        painter.circle_filled(center, radius + 8.0, Color32::from_black_alpha(bg_alpha));
        if resp.hovered() {
            painter.circle_stroke(center, radius + 8.0, Stroke::new(1.0, Color32::from_white_alpha(28)));
        }

        let inv = self.cam.rotation().inverse();
        let axes = [
            (Vec3::X, AXIS_COLORS[0], "X", (std::f32::consts::FRAC_PI_2, 0.0_f32)),
            (Vec3::Y, AXIS_COLORS[1], "Y", (0.0_f32, -std::f32::consts::FRAC_PI_2 + 0.02)),
            (Vec3::Z, AXIS_COLORS[2], "Z", (0.0_f32, 0.0_f32)),
        ];

        struct AxisArm {
            depth: f32,
            end: Pos2,
            color: Color32,
            label: &'static str,
            snap: (f32, f32),
        }

        // Project and sort back-to-front by camera-space Z (smaller Z = farther in right-handed -Z forward).
        let mut items: Vec<AxisArm> = axes
            .into_iter()
            .map(|(dir, color, label, snap)| {
                let v = inv * dir;
                AxisArm { depth: v.z, end: center + egui::vec2(v.x * radius, -v.y * radius), color, label, snap }
            })
            .collect();
        items.sort_by(|a, b| a.depth.total_cmp(&b.depth));

        let hover_pos = resp.hover_pos();
        let mut clicked_snap = None;
        for arm in items {
            let dim = if arm.depth < -0.2 { arm.color.gamma_multiply(0.6) } else { arm.color };
            painter.line_segment([center, arm.end], Stroke::new(1.8, dim));
            let is_hot = hover_pos.is_some_and(|p| p.distance(arm.end) <= 9.0);
            let r = if is_hot { 8.5 } else { 7.0 };
            painter.circle_filled(arm.end, r, if is_hot { arm.color } else { dim });
            painter.text(arm.end, Align2::CENTER_CENTER, arm.label, FontId::proportional(9.5), Color32::WHITE);
            if is_hot && resp.clicked() {
                clicked_snap = Some(arm.snap);
            }
        }
        if let Some((yaw, pitch)) = clicked_snap {
            self.cam.yaw = yaw;
            self.cam.pitch = pitch;
        }
    }

    /// The floating toolbars over the view: the tools on the left (Q / W / E / R), the view options on the right.
    fn toolbars(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        use theme::icon;
        let strip = Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), egui::vec2(40.0, rect.height() - 20.0));
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::top_down(egui::Align::Min)));
        theme::overlay_frame().show(&mut left, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (tool, glyph, label, key) in [
                (Tool::Select, icon::SELECT, "sceneview.select", "Q"),
                (Tool::Move, icon::MOVE, "sceneview.move", "W"),
                (Tool::Rotate, icon::ROTATE, "sceneview.rotate", "E"),
                (Tool::Scale, icon::SCALE, "sceneview.scale", "R"),
            ] {
                if theme::icon_button_sized(ui, glyph, self.tool == tool, &format!("{} ({key})", t(label)), 28.0).clicked() {
                    self.tool = tool;
                }
            }
            ui.add_space(2.0);
            let (line, _) = ui.allocate_exact_size(egui::vec2(28.0, 1.0), egui::Sense::hover());
            ui.painter().hline(line.x_range().shrink(4.0), line.center().y, Stroke::new(1.0, Color32::from_white_alpha(20)));
            ui.add_space(2.0);
            if theme::icon_button_sized(ui, icon::FRAME, false, &format!("{} (F)", t("sceneview.frame")), 28.0).clicked() {
                if let Some(id) = doc.primary().cloned() {
                    self.focus(doc, &id);
                } else {
                    events.push(SceneEvent::Info(t("sceneview.nothing_selected").into()));
                }
            }
        });

        let bar = rect.shrink(10.0);
        if bar.width() < 90.0 || bar.height() < 34.0 {
            return;
        }
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Min)));
        theme::overlay_frame().show(&mut right, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Always keep both sets of controls available. On a narrow dock they share a single flyout.
                let compact = bar.width() < 460.0;
                let view = if bar.width() >= 160.0 {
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
                            self.axes_controls(ui);
                            ui.separator();
                            self.snap_controls(ui);
                            ui.separator();
                        }
                        ui.checkbox(&mut self.grid, t("sceneview.grid"));
                        let mut colliders = self.colliders.is_some();
                        if ui.checkbox(&mut colliders, t("sceneview.colliders")).on_hover_text(t("sceneview.colliders_hint")).changed() {
                            self.colliders = colliders.then(ColliderOverlay::default);
                        }
                        ui.collapsing(format!("{}  {}", icon::KEYBOARD, t("view_tools.keys")), |ui| {
                            ui.add(egui::Label::new(t("sceneview.help")).wrap());
                        });
                    });
                if !compact {
                    theme::divider(ui);
                    let step = self.step_label();
                    let snap = theme::tool_button(
                        ui,
                        icon::SNAP,
                        &format!("{}: {step} {}", t("view_tools.snap"), icon::CARET_DOWN),
                        if self.snap { theme::ACCENT } else { theme::TEXT_DIM },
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
                        &format!("{}: {name} {}", t("view_tools.axes"), icon::CARET_DOWN),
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
            ui.add(egui::Label::new(t("view_tools.own")).wrap());
        } else {
            ui.radio_value(&mut self.space, Space::World, t("view_tools.world"));
            ui.radio_value(&mut self.space, Space::Local, t("view_tools.local"));
        }
    }

    fn step_label(&self) -> String {
        if !self.snap {
            return t("view_tools.off").into();
        }
        match self.tool {
            Tool::Select => t("view_tools.on").into(),
            Tool::Move => format!("{:.2} {}", self.move_step, t("view_tools.metres")),
            Tool::Rotate => format!("{:.1}°", self.rotate_step_deg),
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

    fn fly(&mut self, ui: &egui::Ui, response: &egui::Response) {
        let (rmb, delta, wheel, keys, shift, dt) = ui.input(|i| {
            let k = |key| if i.key_down(key) { 1.0 } else { 0.0 };
            let keys = Vec3::new(k(egui::Key::D) - k(egui::Key::A), k(egui::Key::E) - k(egui::Key::Q), k(egui::Key::W) - k(egui::Key::S));
            (i.pointer.secondary_down(), i.pointer.delta(), i.smooth_scroll_delta.y, keys, i.modifiers.shift, i.stable_dt.min(0.1))
        });
        // An open view menu owns the wheel and right button, not the camera behind it.
        let hovered = !egui::Popup::is_any_open(ui.ctx()) && (response.hovered() || response.contains_pointer());
        if rmb && (hovered || self.looking) {
            self.looking = true;
            self.cam.yaw -= delta.x * 0.005;
            self.cam.pitch = (self.cam.pitch - delta.y * 0.005).clamp(-1.55, 1.55);
            if keys != Vec3::ZERO {
                let dir = self.cam.right() * keys.x + Vec3::Y * keys.y + self.cam.forward() * keys.z;
                self.cam.pos += dir.normalize_or_zero() * self.cam.speed * if shift { 3.0 } else { 1.0 } * dt;
            }
            if wheel != 0.0 {
                self.cam.speed = (self.cam.speed * 1.2f32.powf(wheel / 40.0)).clamp(0.2, 500.0);
            }
            ui.ctx().request_repaint();
        } else {
            self.looking = false;
            if hovered && wheel != 0.0 {
                self.cam.pos += self.cam.forward() * wheel / 40.0 * (self.cam.speed * 0.25).max(0.2);
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            let d = response.drag_delta();
            let k = self.cam.speed * 0.004;
            self.cam.pos += (-self.cam.right() * d.x + (self.cam.rotation() * Vec3::Y) * d.y) * k;
        }
    }

    fn keys(&mut self, ui: &egui::Ui, response: &egui::Response, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        if self.looking || !response.hovered() || ui.ctx().egui_wants_keyboard_input() || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let pressed = |k| ui.input(|i| i.key_pressed(k) && !i.modifiers.command);
        if pressed(egui::Key::Q) {
            self.tool = Tool::Select;
        }
        if pressed(egui::Key::W) {
            self.tool = Tool::Move;
        }
        if pressed(egui::Key::E) {
            self.tool = Tool::Rotate;
        }
        if pressed(egui::Key::R) {
            self.tool = Tool::Scale;
        }
        if pressed(egui::Key::F)
            && let Some(id) = doc.primary().cloned()
        {
            self.focus(doc, &id);
        }
        if pressed(egui::Key::Delete)
            && let Err(e) = doc.delete_selected()
        {
            events.push(SceneEvent::Error(e));
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::D))
            && let Err(e) = doc.duplicate_selected()
        {
            events.push(SceneEvent::Error(e));
        }
        if pressed(egui::Key::Escape) && self.dragging.is_some() {
            self.cancel_drag(doc);
        }
    }

    fn gizmo(&self, doc: &SceneDocument, cam: &Camera, screen: Vec2) -> Option<Gizmo> {
        if self.tool == Tool::Select {
            return None;
        }
        let oid = doc.object(doc.primary()?)?;
        let (_, rotation, origin) = doc.world.scene.world_matrix(oid).to_scale_rotation_translation();
        Some(Gizmo::new(origin, rotation, self.effective_space(), cam, screen.y))
    }

    fn mouse(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect, doc: &mut SceneDocument, events: &mut Vec<SceneEvent>) {
        let cam = self.camera(doc);
        let screen = Vec2::new(rect.width(), rect.height());
        let local = |p: Pos2| Vec2::new(p.x - rect.min.x, p.y - rect.min.y);
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        if response.drag_started_by(egui::PointerButton::Primary)
            && let (Some(g), Some(p)) = (self.gizmo(doc, &cam, screen), response.interact_pointer_pos())
        {
            let mouse = local(p);
            if let Some(handle) = g.hit(self.tool, &cam, screen, mouse)
                && let Some(drag) = Drag::begin(self.tool, handle, g, &cam, screen, mouse)
            {
                let nodes = doc
                    .selected_roots()
                    .into_iter()
                    .filter_map(|id| {
                        let oid = doc.object(&id)?;
                        let o = &doc.world.scene[oid];
                        let parent = o.parent().map_or(Mat4::IDENTITY, |p| doc.world.scene.world_matrix(p));
                        Some((id, NodeStart { local: o.transform, parent }))
                    })
                    .collect();
                self.dragging = Some(Dragging { drag, nodes, last: None, applied: false });
            }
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
        if let Some(marker) = self.markers(doc, cam, screen).into_iter().find(|m| m.hit(mouse)) {
            return Some(marker.id.clone());
        }
        let (origin, dir) = cam.screen_to_ray(mouse, screen);
        let hit = doc.world.pick_from_view(cam.position, origin, dir, cam.far.max(1000.0), None)?;
        doc.id_of(hit.object)
    }

    fn drop_asset(
        &self,
        path: &Path,
        response: &egui::Response,
        doc: &mut SceneDocument,
        events: &mut Vec<SceneEvent>,
    ) -> Option<(Pos2, &'static str, bool)> {
        let released = response.dnd_release_payload::<AssetDrag>().is_some();
        let Some(game) = super::hierarchy::prefab_game_path(doc.root(), path) else {
            if released {
                events.push(SceneEvent::Info(t("sceneview.drop_prefab_only").into()));
            }
            return None;
        };
        // A drag started in Project never hovers Scene in egui's sense. The DnD
        // response already checked contains_pointer; map the pointer to this dock.
        let (pointer, shift) = response.ctx.input(|i| (i.pointer.latest_pos(), i.modifiers.shift));
        let mut p = pointer?;
        if let Some(transform) = response.ctx.layer_transform_from_global(response.layer_id) {
            p = transform * p;
        }
        let rect = response.rect;
        let cam = self.camera(doc);
        let (o, d) = cam.screen_to_ray(Vec2::new(p.x - rect.min.x, p.y - rect.min.y), Vec2::new(rect.width(), rect.height()));
        let surface = self.surface_drop != shift;
        let at = if surface {
            surface_point(doc, cam.position, o, d, cam.far)
        } else {
            Some(super::gizmo::plane_hit(Vec3::ZERO, Vec3::Y, o, d).unwrap_or_else(|| self.spawn_point()))
        };
        if released {
            match at {
                Some(at) => {
                    if let Err(e) = place_prefab(doc, &game, at) {
                        events.push(SceneEvent::Error(e));
                    }
                }
                None => events.push(SceneEvent::Info(t("view_tools.no_surface").to_owned())),
            }
            return None;
        }
        let hint = if at.is_none() {
            t("view_tools.no_surface")
        } else if surface {
            t("view_tools.surface_target")
        } else {
            t("view_tools.ground_target")
        };
        Some((p, hint, at.is_some()))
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
        if self.grid {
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
        // Selection boxes.
        for id in doc.selection() {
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
                segment(c[a], c[z], Stroke::new(1.5, theme::ACCENT));
            }
        }
        if let Some(colliders) = &mut self.colliders {
            for outline in colliders.outlines(doc) {
                let color = if outline.sensor { Color32::from_rgb(228, 143, 255) } else { Color32::from_rgb(100, 235, 155) };
                let stroke = Stroke::new(1.5, color);
                for &[a, b] in &outline.lines {
                    segment(a, b, stroke);
                }
            }
        }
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
                match self.tool {
                    Tool::Rotate => {
                        let ring = g.ring(axis);
                        for w in ring.windows(2) {
                            segment(w[0], w[1], Stroke::new(2.0, c));
                        }
                    }
                    _ => {
                        segment(g.origin, g.tip(axis), Stroke::new(2.5, c));
                        if let Some(tip) = project(g.tip(axis)) {
                            if self.tool == Tool::Scale {
                                painter.rect_filled(Rect::from_center_size(tip, egui::vec2(9.0, 9.0)), 1.0, c);
                            } else {
                                painter.circle_filled(tip, 5.0, c);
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
        let info = format!("{}  ·  {:.1} m/s", doc.game_path(), self.cam.speed);
        let galley = painter.layout_no_wrap(info, FontId::proportional(11.5), Color32::from_gray(210));
        let at = rect.left_bottom() + egui::vec2(10.0, -10.0 - galley.size().y);
        painter.rect_filled(
            Rect::from_min_size(at - egui::vec2(6.0, 3.0), galley.size() + egui::vec2(12.0, 6.0)),
            6.0,
            Color32::from_black_alpha(120),
        );
        painter.galley(at, galley, Color32::from_gray(210));
    }
}

impl Drop for SceneView {
    fn drop(&mut self) {
        if let (Some(rs), Some(target)) = (&self.gpu, &self.target) {
            rs.renderer.write().free_texture(&target.id);
        }
    }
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

/// Match object picking: snap to actual triangles of the frontmost visible mesh, not a collider or its AABB.
fn surface_point(doc: &SceneDocument, eye: Vec3, origin: Vec3, ray: Vec3, far: f32) -> Option<Vec3> {
    doc.world.pick_from_view(eye, origin, ray, far, None).map(|h| h.point).filter(|p| p.is_finite())
}

/// SceneDocument takes positions in the parent's space. A nested instance must hit the
/// same displayed point even if the open prefab's own root is rotated, scaled or offset.
pub(crate) fn place_prefab(doc: &mut SceneDocument, prefab: &str, position: Vec3) -> Result<NodeId, String> {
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
    let b = terrain_bounds(doc, oid).unwrap_or_else(|| doc.world.scene.world_bounds(oid));
    if b.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_pivots_share_drawing_and_picking_without_stealing_mesh_clicks() {
        use super::super::document::NewNode;

        let mut doc = SceneDocument::new_scene(Path::new("."), Path::new("crowded.scene"));
        let view = SceneView::new();
        let cam = Camera { position: Vec3::Z * 10.0, rotation: Quat::IDENTITY, ortho: Some(6.0), ..Camera::default() };
        let screen = Vec2::new(800.0, 600.0);
        let pick = |doc: &SceneDocument, x: f32| view.pick(doc, &cam, screen, Vec2::new(x, 300.0));
        // Two groups 30 points apart across a cell edge. The nearer group wins.
        let far = doc.create(&NewNode::Empty, None, Vec3::X * 0.4).unwrap();
        let mesh = doc.create(&NewNode::cube(), Some(&far), Vec3::NEG_Z).unwrap();
        let near = doc.create(&NewNode::Empty, None, Vec3::new(0.1, 0.0, 1.0)).unwrap();
        doc.create(&NewNode::cube(), Some(&near), Vec3::Y * 2.0).unwrap();
        let empty = doc.create(&NewNode::Empty, None, Vec3::NEG_X).unwrap();
        let camera = doc.create(&NewNode::Camera, None, Vec3::NEG_X).unwrap();
        doc.create(&NewNode::Empty, None, Vec3::X).unwrap();
        let lamp = doc.create(&NewNode::PointLight, None, Vec3::X).unwrap();
        doc.clear_selection();
        let markers = view.markers(&doc, &cam, screen);
        assert_eq!(markers.len(), 3);
        assert!(markers.iter().any(|m| m.id == &near && m.compact));
        assert_eq!(pick(&doc, 300.0), Some(camera.clone()));
        assert_eq!(pick(&doc, 500.0), Some(lamp));
        assert_eq!(pick(&doc, 410.0), Some(near));
        assert_eq!(pick(&doc, 440.0), Some(mesh.clone()), "hidden parent must yield to the visible surface");
        assert_eq!(pick(&doc, 419.0), Some(mesh.clone()), "no invisible full-size hit area around the compact pivot");
        doc.select(mesh.clone());
        assert_eq!(pick(&doc, 440.0), Some(mesh), "a parent at the move handle does not take selection");
        doc.clear_selection();
        let zoom = Camera { ortho: Some(3.0), ..cam };
        assert_eq!(view.pick(&doc, &zoom, screen, Vec2::new(480.0, 300.0)), Some(far), "zoom restores individual pivots");
        doc.set_selection(vec![camera, empty.clone()]);
        assert_eq!(pick(&doc, 300.0), Some(empty), "active selection wins even at coincident pivots");
    }

    #[test]
    fn terrain_focus_and_picking_follow_the_visible_owner_and_view_lod() {
        use super::super::document::NewNode;
        use engine::{Color, ImageData, TerrainComponent, TerrainSpec};
        use spark_reflect::Reflect;

        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-terrain-pick-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut map = image::GrayImage::new(33, 33);
        // An odd-index summit exists only in LOD 0. LOD 1 skips that sample.
        map.put_pixel(11, 13, image::Luma([255]));
        map.save(root.join("ridge.png")).unwrap();
        let mut doc = SceneDocument::new_scene(&root, &root.join("level.scene"));
        let pivot = Vec3::new(5.0, 3.0, -2.0);
        let node = doc.create(&NewNode::Empty, None, pivot).unwrap();
        let selection = std::slice::from_ref(&node);
        let spec = TerrainComponent { width: 64.0, depth: 64.0, height_scale: 16.0, chunk_size: 16, heightmap: "ridge.png".into() };
        doc.add_component(selection, "terrain", Some(spec.to_value())).unwrap();
        doc.create(&NewNode::cube(), Some(&node), Vec3::X * 500.0).unwrap();
        let owner = doc.object(&node).unwrap();
        let (center, radius) = node_sphere(&doc, owner);
        assert!((center.x - pivot.x).abs() < 1e-4 && (center.z - pivot.z).abs() < 1e-4);
        assert!((45.0..55.0).contains(&radius), "frame all four chunks without the remote child: {radius}");
        let mut view = SceneView::new();
        view.focus(&doc, &node);
        assert!((center - view.cam.pos).normalize().dot(view.cam.forward()) > 0.999);

        let foot = pivot + Vec3::new(-10.0, 0.0, -6.0);
        let origin = foot + Vec3::Y * 30.0;
        let ray = Vec3::NEG_Y;
        let hit = doc.world.pick(origin, ray, 100.0, None).unwrap();
        assert_eq!(hit.object, owner);
        assert!((hit.point.y - pivot.y - 16.0).abs() < 1e-4);
        assert!(doc.world.pick(origin, ray, 100.0, Some(owner)).is_none());
        let far_eye = foot + Vec3::Y * 150.0;
        let snap = surface_point(&doc, far_eye, origin, ray, 100.0).unwrap();
        assert!((snap.y - pivot.y).abs() < 1e-4, "must snap to the rendered coarse mesh: {snap}");
        let mut camera = Camera { position: origin, rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2), ..Default::default() };
        let screen = Vec2::new(800.0, 600.0);
        assert_eq!(view.pick(&doc, &camera, screen, screen * 0.5).as_ref(), Some(&node));

        doc.set_property(selection, "visible", Value::Bool(false), false).unwrap();
        let texture = doc.world.assets.add_texture(ImageData::solid(Color::WHITE));
        doc.world.create_terrain(TerrainSpec::flat(Vec2::splat(64.0), 9, 10.0, texture)).unwrap();
        assert!(doc.world.pick(origin, ray, 100.0, None).is_none(), "hidden and runtime-only surfaces stay out of picking");
        camera.position = pivot + Vec3::Y * 30.0;
        assert!(view.pick(&doc, &camera, screen, screen * 0.5).is_none(), "no hidden pivot or transient icon");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn twenty_prefab_pivots_follow_a_sloped_mesh_and_survive_save() {
        use super::super::document::NewNode;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("spark-surface-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("post.prefab"),
            r#"[prefab]
format_version = 2

[[node]]
id = "root"
name = "Post"

[[node]]
id = "lamp"
parent = "root"
name = "Lamp"

[node.mesh]
primitive = "box"
size = [0.1, 0.2, 0.1]
"#,
        )
        .unwrap();
        let scene = root.join("level.scene");
        let mut doc = SceneDocument::new_scene(&root, &scene);
        let ramp = doc.create(&NewNode::plane(), None, Vec3::new(0.0, 2.0, 0.0)).unwrap();
        let angle = 0.18_f32;
        doc.set_property(std::slice::from_ref(&ramp), "transform.rotation", euler_degrees(Quat::from_rotation_z(angle)), false).unwrap();
        let outside = Vec3::new(20., 12., 0.);
        assert!(surface_point(&doc, outside, outside, -Vec3::Y, 100.).is_none());
        let mut placed = Vec::new();
        for i in 0..20 {
            let x = (i % 5) as f32 * 1.5 - 3.;
            let z = (i / 5) as f32 * 1.5 - 2.25;
            let above = Vec3::new(x, 12., z);
            let hit = surface_point(&doc, above, above, -Vec3::Y, 100.).unwrap();
            assert!((hit.y - 2. - x * angle.tan()).abs() < 1e-4);
            let id = place_prefab(&mut doc, "post.prefab", hit).unwrap();
            placed.push((id, hit));
        }
        doc.undo().unwrap();
        assert!(doc.object(&placed[19].0).is_none());
        doc.redo().unwrap();
        doc.set_property(std::slice::from_ref(&placed[7].0), "transform.scale", Value::Vec3([1.25; 3]), false).unwrap();
        doc.save().unwrap();
        let restored = SceneDocument::open(&root, &scene).unwrap();
        for (i, (id, hit)) in placed.iter().enumerate() {
            let oid = restored.object(id).unwrap();
            assert!(restored.world.scene.world_position(oid).distance(*hit) < 0.001);
            assert_eq!(restored.world.scene[oid].transform.scale, Vec3::splat(if i == 7 { 1.25 } else { 1.0 }));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn collider_overlay_follows_part_edits_undo_and_in_place_mesh_reload() {
        use engine::{ColliderPart, MeshSource};
        use spark_reflect::ReflectField;

        struct Folder(std::path::PathBuf);
        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Folder(std::env::temp_dir().join(format!("spark-collider-overlay-{}", std::process::id())));
        std::fs::create_dir_all(&root.0).unwrap();
        std::fs::write(
            root.0.join("tri.gltf"),
            r#"{
              "asset":{"version":"2.0"},
              "buffers":[{"uri":"tri.bin","byteLength":36}],
              "bufferViews":[{"buffer":0,"byteLength":36}],
              "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
              "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
              "nodes":[{"name":"piece","mesh":0}],"scene":0,"scenes":[{"nodes":[0]}]
            }"#,
        )
        .unwrap();
        let vertices = root.0.join("tri.bin");
        let write = |x: f32| {
            let bytes: Vec<u8> = [0.0, 0.0, 0.0, x, 0.0, 0.0, 0.0, 1.0, 0.0].into_iter().flat_map(f32::to_le_bytes).collect();
            std::fs::write(&vertices, bytes).unwrap();
        };
        write(1.0);

        let mut doc = SceneDocument::new_scene(&root.0, &root.0.join("level.scene"));
        let id = doc.create(&super::super::document::NewNode::Empty, None, Vec3::ZERO).unwrap();
        let sel = std::slice::from_ref(&id);
        let asset = MeshSource::Asset { asset: "tri.gltf".into(), node: "piece".into(), primitive: 0 };
        doc.set_mesh(sel, &asset).unwrap();
        doc.add_component(sel, "body", None).unwrap();
        doc.set_property(sel, "body.kind", Value::Enum { variant: "static".into(), fields: Vec::new() }, false).unwrap();
        doc.select(id.clone());
        let object = doc.object(&id).unwrap();
        let mesh = doc.world.scene[object].mesh;
        let mut overlay = ColliderOverlay::default();
        let max_x = |overlay: &mut ColliderOverlay, doc: &SceneDocument| {
            overlay.outlines(doc)[0].lines.iter().flatten().map(|p| p.x).reduce(f32::max).unwrap()
        };
        assert_eq!(max_x(&mut overlay, &doc), 1.0);
        let parts = vec![ColliderPart { position: Vec3::X * 3.0, ..ColliderPart::default() }];
        doc.set_property(sel, "body.colliders", parts.to_val(), false).unwrap();
        assert_eq!(max_x(&mut overlay, &doc), 3.5);
        doc.undo().unwrap();
        assert_eq!(max_x(&mut overlay, &doc), 1.0);
        doc.redo().unwrap();
        assert_eq!(max_x(&mut overlay, &doc), 3.5);
        doc.undo().unwrap();

        let before = doc.revision();
        let changes = [vertices.clone()].into();
        std::fs::write(&vertices, "bad vertices").unwrap();
        assert_eq!(doc.refresh_render_assets(&changes).len(), 1);
        assert_eq!(max_x(&mut overlay, &doc), 1.0);
        write(2.0);
        assert!(doc.refresh_render_assets(&changes).is_empty());
        assert_eq!(doc.revision(), before);
        assert_eq!(doc.object(&id), Some(object));
        assert_eq!(doc.world.scene[object].mesh, mesh);
        assert_eq!(max_x(&mut overlay, &doc), 2.0);
        doc.set_selection(Vec::new());
        assert!(overlay.outlines(&doc).is_empty());
    }

    #[test]
    fn segments_are_clipped_at_the_near_plane() {
        let cam = Camera { position: Vec3::ZERO, rotation: Quat::IDENTITY, ..Camera::default() };
        // The camera looks along -Z.
        assert!(clip_segment(&cam, Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, 1.0)).is_none());
        let (a, b) = clip_segment(&cam, Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -5.0)).unwrap();
        assert!(a.z < 0.0 && b.z == -5.0, "{a} {b}");
        let (a, b) = clip_segment(&cam, Vec3::new(1.0, 0.0, -2.0), Vec3::new(1.0, 0.0, -9.0)).unwrap();
        assert_eq!((a, b), (Vec3::new(1.0, 0.0, -2.0), Vec3::new(1.0, 0.0, -9.0)));
    }

    #[test]
    fn new_nodes_go_on_the_ground_in_front_of_the_camera() {
        let p = spawn_point(Vec3::new(0.0, 5.0, 10.0), Vec3::new(0.0, -1.0, -1.0).normalize());
        assert!(p.y.abs() < 1e-5 && (p.z - 5.0).abs() < 1e-4, "{p}");
        // Far away: at most 30 m along the ground direction... and on the ground.
        let p = spawn_point(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, -0.01, -1.0).normalize());
        assert!(p.y.abs() < 1e-5 && p.z >= -30.5 && p.z < -20.0, "{p}");
        // Looking up: straight ahead.
        let p = spawn_point(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 0.5, -1.0).normalize());
        assert_eq!(p.y, 0.0);
    }

    #[test]
    fn box_has_8_corners_and_12_edges_of_its_size() {
        let c = box_corners(Vec3::ZERO, Vec3::new(1.0, 2.0, 3.0));
        let total: f32 = BOX_EDGES.iter().map(|(a, b)| c[*a].distance(c[*b])).sum();
        assert!((total - 4.0 * (1.0 + 2.0 + 3.0)).abs() < 1e-5);
    }

    #[test]
    fn escape_after_a_failed_drag_keeps_the_earlier_edit() {
        let root = std::env::temp_dir().join(format!("spark-editor-view-{}-drag", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut doc = SceneDocument::new_scene(&root, &root.join("a.scene"));
        let cube = doc.create(&super::super::document::NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.end_interaction();
        let cam = Camera { position: Vec3::new(0.0, 0.0, 10.0), rotation: Quat::IDENTITY, ..Camera::default() };
        let screen = Vec2::new(800.0, 600.0);
        let gizmo = Gizmo::new(Vec3::ZERO, Quat::IDENTITY, Space::World, &cam, screen.y);
        let drag = Drag::begin(Tool::Scale, Handle::Center, gizmo, &cam, screen, Vec2::new(400.0, 300.0)).unwrap();
        let start = NodeStart { local: engine::Transform::IDENTITY, parent: Mat4::IDENTITY };
        // Every edit of this drag fails (the node is gone): Escape must not undo the creation of the cube.
        let mut d = Dragging { drag, nodes: vec![(NodeId::new("gone1234").unwrap(), start)], last: None, applied: false };
        assert!(d.apply(&mut doc, Delta::Scale(Vec3::splat(2.0))).is_err());
        d.cancel(&mut doc);
        assert!(doc.object(&cube).is_some(), "an unrelated earlier edit was undone");
        // A drag that changed something is undone by Escape.
        let mut d = Dragging { drag, nodes: vec![(cube.clone(), start)], last: None, applied: false };
        d.apply(&mut doc, Delta::Scale(Vec3::splat(2.0))).unwrap();
        assert_eq!(doc.world.scene[doc.object(&cube).unwrap()].transform.scale, Vec3::splat(2.0));
        d.cancel(&mut doc);
        assert_eq!(doc.world.scene[doc.object(&cube).unwrap()].transform.scale, Vec3::ONE);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_drag_command_sets_only_what_the_tool_changes() {
        let start = NodeStart { local: engine::Transform::IDENTITY, parent: Mat4::IDENTITY };
        let nodes = vec![(NodeId::new("a").unwrap(), start)];
        let Command::Batch(m) = drag_command(Tool::Move, Delta::Translate(Vec3::X), Vec3::ZERO, &nodes) else { panic!() };
        assert_eq!(m.len(), 1);
        let Command::Batch(r) = drag_command(Tool::Rotate, Delta::Rotate { axis: Vec3::Y, angle: 1.0 }, Vec3::ZERO, &nodes) else {
            panic!()
        };
        assert_eq!(r.len(), 2);
        let Command::Batch(s) = drag_command(Tool::Scale, Delta::Scale(Vec3::splat(2.0)), Vec3::ZERO, &nodes) else { panic!() };
        assert!(matches!(&s[0], Command::SetProperty { path, value: Value::Vec3([2.0, 2.0, 2.0]), .. } if path == "transform.scale"));
    }
}
