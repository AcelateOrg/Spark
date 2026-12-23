//! Commands of the scene view that are not about one gizmo: switches, the camera menu, rectangle selection, isolation.

use super::{DragTarget, Dragging, SceneView, Space, Tool};
use crate::i18n::{t, tf};
use crate::keys::Cmd;
use crate::scene::SceneEvent;
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};
use eframe::egui::{self, Rect, Stroke};
use engine::{NodeId, Vec2, Vec3};

impl Dragging {
    /// Alt+drag: the drag moves fresh copies and leaves the originals.
    pub(super) fn copy(&mut self, doc: &mut SceneDocument) -> Result<(), String> {
        let DragTarget::Nodes(nodes) = &mut self.target else { return Ok(()) };
        let ids: Vec<NodeId> = nodes.iter().map(|(id, _)| id.clone()).collect();
        let copies = doc.duplicate(&ids)?;
        for ((id, _), copy) in nodes.iter_mut().zip(copies) {
            *id = copy;
        }
        self.copies = true;
        Ok(())
    }
}

/// A menu entry that shows the current key of its command.
fn entry(ui: &mut egui::Ui, glyph: &str, cmd: Cmd, enabled: bool) -> egui::Response {
    theme::menu_action(ui, glyph, cmd.label(), &cmd.keys(), enabled)
}

impl SceneView {
    /// Switches the workspace reaches by key, menu and palette. `false` = not one of them.
    pub fn switch(&mut self, cmd: Cmd, doc: &mut SceneDocument) -> bool {
        match cmd {
            Cmd::ToolSolids => {
                if let Err(e) = self.toggle_shaping(doc) {
                    log::error!("{e}");
                }
            }
            Cmd::ToolSelect => self.set_tool(Tool::Select),
            Cmd::ToolMove => self.set_tool(Tool::Move),
            Cmd::ToolRotate => self.set_tool(Tool::Rotate),
            Cmd::ToolScale => self.set_tool(Tool::Scale),
            Cmd::ToggleAxes => self.space = if self.space == Space::World { Space::Local } else { Space::World },
            Cmd::TogglePivot => self.centered = !self.centered,
            Cmd::ToggleSnap => self.snap = !self.snap,
            Cmd::ToggleGrid => self.grid = !self.grid,
            Cmd::ToggleIcons => self.icons = !self.icons,
            Cmd::ToggleGizmo => self.handles = !self.handles,
            Cmd::CleanView => self.clean = !self.clean,
            Cmd::CameraBounds => self.marks.camera_bounds = !self.marks.camera_bounds,
            Cmd::CameraPreview => self.toggle_preview(),
            Cmd::Bookmarks => self.bookmarks_open = !self.bookmarks_open,
            Cmd::Projection => {
                let camera = self.camera(doc);
                self.leave_camera(false);
                self.toggle_projection(&camera);
            }
            Cmd::ViewFront => self.standard_view(4),
            Cmd::ViewSide => self.standard_view(0),
            Cmd::ViewTop => self.standard_view(2),
            _ => return false,
        }
        true
    }

    /// Whether a switch is on, for a check mark in menus.
    pub fn state(&self, cmd: Cmd) -> Option<bool> {
        Some(match cmd {
            Cmd::ToggleSnap => self.snap,
            Cmd::ToggleGrid => self.grid,
            Cmd::ToggleIcons => self.icons,
            Cmd::ToggleGizmo => self.handles,
            Cmd::CleanView => self.clean,
            Cmd::CameraBounds => self.marks.camera_bounds,
            Cmd::CameraPreview => self.marks.camera_preview,
            Cmd::LookThrough => self.looking_through(),
            _ => return None,
        })
    }

    pub(super) fn selection_center(&self, doc: &SceneDocument) -> Vec3 {
        let mut bounds = engine::Aabb::EMPTY;
        for oid in doc.selected_roots().iter().filter_map(|id| doc.object(id)) {
            bounds = bounds.union(&doc.branch_bounds(oid));
        }
        if bounds.is_empty() { Vec3::ZERO } else { (bounds.min + bounds.max) * 0.5 }
    }

    /// Objects that lie mostly in the rectangle. Ctrl or Shift adds to the selection.
    pub(super) fn select_marquee(&mut self, ui: &egui::Ui, rect: Rect, doc: &mut SceneDocument) {
        let (Some(from), Some(to)) = (self.marquee, ui.input(|i| i.pointer.latest_pos())) else { return };
        let area = Rect::from_two_pos(from, rect.clamp(to));
        if ui.input(|i| i.pointer.primary_down()) {
            let paint =
                ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.id().with("scene-marquee"))).with_clip_rect(rect);
            paint.rect(area, 1., theme::ACCENT.gamma_multiply(0.14), Stroke::new(1., theme::ACCENT), egui::StrokeKind::Inside);
            ui.ctx().request_repaint();
            return;
        }
        self.marquee = None;
        let cam = self.camera(doc);
        let screen = Vec2::new(rect.width(), rect.height());
        let scene = &doc.world.scene;
        let mut found = Vec::new();
        for (oid, node) in scene.objects() {
            let Some(id) = doc.id_of(oid) else { continue };
            // Pure pivots are picked by their icon: a group would otherwise come along with every one of its children.
            let group = node.mesh.is_none() && !node.child_ids().is_empty();
            if group || !scene.is_visible(oid) || doc.masked(&id) || doc.is_locked(&id) {
                continue;
            }
            let bounds = scene.world_bounds(oid);
            let inside = |p: Vec3| {
                cam.world_to_screen(p, screen)
                    .is_some_and(|(p, depth)| (0.0..=1.0).contains(&depth) && area.contains(egui::pos2(rect.min.x + p.x, rect.min.y + p.y)))
            };
            // Half of the corners as well: the floor under everything has its middle in every rectangle.
            let hit = if bounds.is_empty() {
                inside(scene.world_position(oid))
            } else {
                let corners = super::box_corners(bounds.min, bounds.max);
                inside((bounds.min + bounds.max) * 0.5) && corners.into_iter().filter(|p| inside(*p)).count() >= 4
            };
            if hit {
                found.push(id);
            }
        }
        let add = ui.input(|i| i.modifiers.command || i.modifiers.shift);
        if add {
            let mut all = doc.selection().to_vec();
            all.extend(found);
            found = all;
        }
        doc.set_selection(found);
    }

    pub(super) fn isolation_pill(&mut self, ui: &mut egui::Ui, rect: Rect, doc: &mut SceneDocument) {
        let row = usize::from(self.looking_through());
        let hidden = doc.hidden.iter().filter(|id| doc.object(id).is_some()).count();
        let (text, color, hint) = match &doc.isolated {
            Some(set) => {
                let count = set.iter().filter(|id| doc.object(id).is_some()).count();
                let hint = crate::keys::with_keys(t("isolation.exit"), Cmd::Isolate);
                (format!("{}  {}", icon::LOCAL, tf("isolation.active", &[("n", &count)])), theme::ACCENT, hint)
            }
            None if hidden > 0 => {
                let text = tf("isolation.hidden", &[("n", &hidden)]);
                (format!("{}  {text}", icon::EYE_SLASH), theme::TEXT_DIM, Cmd::ShowAll.hint())
            }
            None => return,
        };
        let mut leave = false;
        self.pill(ui, rect, row, &text, color, |ui| {
            leave = theme::icon_button_sized(ui, icon::CLOSE, false, &hint, 22.).clicked();
        });
        if leave {
            // Leaving isolation keeps what was hidden before it.
            if doc.isolated.take().is_none() {
                doc.hidden.clear();
            }
        }
    }

    pub(super) fn display_controls(&mut self, ui: &mut egui::Ui) {
        for (cmd, value) in [
            (Cmd::ToggleGrid, &mut self.grid),
            (Cmd::ToggleIcons, &mut self.icons),
            (Cmd::ToggleGizmo, &mut self.handles),
            (Cmd::CameraBounds, &mut self.marks.camera_bounds),
            (Cmd::CleanView, &mut self.clean),
        ] {
            ui.checkbox(value, cmd.hint());
        }
        let mut preview = self.marks.camera_preview;
        if ui.checkbox(&mut preview, t("cmd.camera_preview")).changed() {
            self.toggle_preview();
        }
    }

    /// Field of view of the editor camera and the straight views.
    pub(super) fn view_controls(&mut self, ui: &mut egui::Ui, doc: &mut SceneDocument) {
        ui.horizontal(|ui| {
            let mut fov = self.fov.unwrap_or(doc.world.scene.camera.fov);
            ui.label(t("sceneview.fov"));
            if ui.add(egui::DragValue::new(&mut fov).range(10.0..=120.0).speed(0.5).max_decimals(1).suffix("°")).changed() {
                self.fov = Some(fov);
            }
            if self.fov.is_some() && theme::icon_button_sized(ui, icon::UNDO, false, t("sceneview.fov_reset"), 20.).clicked() {
                self.fov = None;
            }
        });
        ui.horizontal(|ui| {
            for cmd in [Cmd::ViewFront, Cmd::ViewSide, Cmd::ViewTop] {
                if ui.button(cmd.label()).on_hover_text(cmd.hint()).clicked() {
                    self.switch(cmd, doc);
                }
            }
        });
    }

    /// The button with camera commands and saved views.
    pub(super) fn camera_menu(&mut self, ui: &mut egui::Ui, events: &mut Vec<SceneEvent>) {
        let button =
            theme::icon_button(ui, icon::CAMERA, self.looking_through(), &crate::keys::with_keys(t("camera.menu"), Cmd::Bookmarks));
        let id = button.id.with("camera-menu");
        if button.clicked() {
            self.bookmarks_open = !self.bookmarks_open;
        }
        let mut open = self.bookmarks_open;
        let mut chosen = None;
        egui::Popup::menu(&button)
            .id(id)
            .open_bool(&mut open)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(286.)
            .show(|ui| {
                ui.set_width(286.);
                for (glyph, cmd) in [
                    (icon::CAMERA, Cmd::AlignCamera),
                    (icon::FRAME, Cmd::AlignView),
                    (icon::PLUS, Cmd::CreateCamera),
                    (icon::RUN, Cmd::ActivateCamera),
                    (icon::EYE, Cmd::LookThrough),
                    (icon::LOCK, Cmd::LockCamera),
                ] {
                    if entry(ui, glyph, cmd, true).clicked() {
                        chosen = Some(cmd);
                    }
                }
                if entry(ui, icon::CLOSE, Cmd::ExitCamera, self.looking_through()).clicked() {
                    chosen = Some(Cmd::ExitCamera);
                }
                ui.separator();
                self.bookmark_list(ui);
            });
        // The button toggles by itself; a click outside is the popup's.
        if !button.clicked() {
            self.bookmarks_open = open;
        }
        if let Some(cmd) = chosen {
            self.bookmarks_open = false;
            events.push(SceneEvent::Command(cmd));
        }
    }
}
