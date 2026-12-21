//! Per-frame workspace UI loop, background polling, menu bar, shortcuts, and dock layout.

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, RichText};
use egui_dock::DockArea;

use crate::app::AppAction;
use crate::i18n::{self, t, tf};
use crate::process::{JobKind, Level, editor_line};
use crate::scene::document::{DiskChange, SceneDocument};
use crate::scene::{SceneEvent, live};
use crate::settings::Settings;
use crate::theme::{self, icon};
use crate::toasts::Toasts;

use super::game::{GameState, SessionEvent};
use super::palette;
use super::viewer::{ShortcutScope, Viewer, global_shortcuts, insert_presets, shortcut_fires};
use super::viewport::ViewportEvent;
use super::watcher::Watcher;
use super::{Action, Dialog, Tab, Workspace, tab_visible};

/// Split docks can show both views. The last click in the authored scene keeps its sidebars until the user returns to Play.
fn show_play_panels(dock: &egui_dock::DockState<Tab>, playing: bool, scene_focus: bool) -> bool {
    playing && tab_visible(dock, &Tab::Viewport) && !(scene_focus && tab_visible(dock, &Tab::SceneView))
}

impl Action {
    fn needs_scene_input(&self) -> bool {
        matches!(
            self,
            Self::SaveActive
                | Self::SaveScene
                | Self::SaveAll
                | Self::SaveAllAndCloseProject
                | Self::SaveAndOpenScene(_)
                | Self::CloseProject
                | Self::CloseActive
                | Self::Run
                | Self::Restart
                | Self::TogglePlay
                | Self::FirstFrame
                | Self::Reload
                | Self::ReloadViewport
                | Self::Check
                | Self::Build
                | Self::ConfirmLaunch(_)
        )
    }
}

impl Workspace {
    // ------------------------------------------------------------------ frame

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        gpu: Option<&eframe::egui_wgpu::RenderState>,
        settings: &mut Settings,
        toasts: &mut Toasts,
    ) -> Option<AppAction> {
        let ctx = ui.ctx().clone();
        // The assistant's endpoint lives in the editor settings (URL, model, key variable; never the key).
        if self.assistant.provider == 1 && settings.ai_endpoint.as_ref() != Some(&self.assistant.endpoint) {
            settings.ai_endpoint = Some(self.assistant.endpoint.clone());
        }
        self.viewport.set_gpu(gpu);
        self.scene_view.set_gpu(gpu);
        self.assets.set_gpu(gpu);
        self.material_preview.set_gpu(gpu);
        self.animation_preview.set_gpu(gpu);
        self.particle_preview.set_gpu(gpu);
        // The Profiler panel is the only reason the in-editor game pays for frame timing (a disabled profile reads no
        // clock). Do this before the panels draw: the game may advance in this very frame.
        self.sync_profiler();
        if !self.watcher_started {
            self.watcher_started = true;
            match Watcher::new(&self.project.root, &ctx) {
                Ok(w) => self.watcher = Some(w),
                Err(e) => log::warn!("file watcher: {e}"),
            }
        }
        self.play_key = settings.play_key;
        self.poll(toasts);
        if !self.viewport.play_active() && self.before_play.is_some() {
            self.return_from_play();
        }
        self.poll_assistant(&ctx);
        // Keep shared file pickers usable when the Project drawer is folded.
        self.explorer.palette_index(&ctx);
        if let Some(text) = self.shot_ask.take() {
            self.show_tab(Tab::Assistant);
            self.assistant_send(text, settings, true);
        }

        let mut actions = Vec::new();
        if !tab_visible(&self.dock, &Tab::Viewport) {
            self.viewport.release_focus(ui.ctx());
        }
        self.shortcuts(ui, &mut actions);

        egui::Panel::top("ws-topbar")
            .frame(
                egui::Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin { left: 8, right: 8, top: 3, bottom: 3 })
                    .stroke(egui::Stroke::new(1.0, theme::BORDER)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.top_bar(ui, &mut actions, &settings.layout_profiles));
        egui::Panel::bottom("ws-status")
            .frame(
                egui::Frame::new()
                    .fill(theme::INPUT_BG)
                    .inner_margin(egui::Margin::symmetric(8, 1))
                    .stroke(egui::Stroke::new(1.0, theme::BORDER)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.status_bar(ui, &mut actions));
        let close = ctx.input(|i| i.viewport().close_requested());
        crate::scene::set_finish_edit(&ctx, close || actions.iter().any(Action::needs_scene_input));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::same(1))).show(ui, |ui| {
            if self.viewport.maximized && tab_visible(&self.dock, &Tab::Viewport) {
                self.viewport.ui(ui, self.scene.as_mut(), &mut actions);
            } else {
                self.viewport.maximized = false;
                self.dock_ui(ui, settings, &mut actions);
            }
        });
        if self.palette.mode().is_some() {
            let (index, status) = self.explorer.palette_index(&ctx);
            let revision = self.scene.as_ref().map(|s| (s.path().to_owned(), s.revision()));
            let key = palette::Source { index, revision, transport: self.transport_state() };
            if self.palette.stale(&key) {
                let entries = self.palette_entries(&ctx);
                self.palette.refresh(key, entries);
            }
            if let Some(action) = self.palette.ui(&ctx, status) {
                actions.push(action);
            }
        }

        crate::scene::set_finish_edit(&ctx, false);
        let rejected = actions.iter().any(|a| matches!(a, Action::Toast(true, _)));
        let mut result = self.dialogs(&ctx, settings, &mut actions);
        for action in actions {
            if action.needs_scene_input()
                && (rejected || self.editing_scene())
                && !matches!(action, Action::CloseProject | Action::CloseActive)
            {
                if !rejected {
                    toasts.warning(t("studio.pending"));
                }
                continue;
            }
            if let Some(a) = self.handle(action, settings, toasts) {
                result = Some(a);
            }
        }
        if self.game.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        result
    }

    /// Game output, file changes.
    pub(super) fn poll(&mut self, toasts: &mut Toasts) {
        let (mut lines, events) = self.game.poll(&self.clock);
        self.problems.observe(&mut lines);
        self.console.extend(lines);
        for e in events {
            match e {
                SessionEvent::CheckDone(report) => {
                    self.problems.set_check(report.as_ref());
                    match &report {
                        Some(r) if r.ok && self.problems.build_failed() => toasts.info(t("problems.checked_build_failed")),
                        Some(r) if r.ok => toasts.success(t("game.check_ok")),
                        Some(r) => {
                            toasts.error(tf("game.check_errors", &[("count", &r.diagnostics().count())]));
                            self.show_tab(Tab::Problems);
                        }
                        None => toasts.error(t("game.check_no_report")),
                    }
                }
                SessionEvent::ScriptError(msg) => {
                    self.problems.set_runtime(msg.as_deref());
                    if msg.is_some() {
                        toasts.error(t("game.script_error"));
                    }
                }
                SessionEvent::GameExited => {
                    self.problems.set_runtime(None);
                    self.failed_nodes.clear();
                }
                SessionEvent::GameConnected => {
                    self.failed_nodes.clear();
                    self.live_behind = self.scene.as_ref().is_some_and(SceneDocument::is_dirty);
                }
                // What the game loaded is what is on disk.
                SessionEvent::LevelLoaded => self.live_behind = self.scene.as_ref().is_some_and(SceneDocument::is_dirty),
                SessionEvent::LiveRejected(message) => {
                    self.console.push(editor_line(JobKind::Run, Level::Warn, message, &self.clock));
                    self.fall_behind(toasts);
                }
                SessionEvent::ObjectScriptFailed(node, message) => {
                    self.console.push(editor_line(JobKind::Run, Level::Error, message, &self.clock));
                    if let Ok(id) = engine::NodeId::new(&node) {
                        self.failed_nodes.insert(id);
                    }
                }
                SessionEvent::BuildDone(ok) => {
                    self.problems.finish_build(ok);
                    if ok {
                        toasts.success(tf("game.build_ok_path", &[("path", &self.project.root.join("dist").display())]));
                    } else {
                        toasts.error(t("game.build_failed_toast"));
                        self.show_tab(Tab::Problems);
                    }
                }
                SessionEvent::ImportDone { ok: true, message } => toasts.success(message),
                SessionEvent::ImportDone { ok: false, message } => {
                    toasts.error(message);
                    self.show_tab(Tab::Console);
                }
            }
        }

        // Live link: the running game follows the edits of the scene document (its undo and redo too).
        if let Some(doc) = &mut self.scene {
            let path = doc.game_path();
            if self.game.takes_commands() && self.game.plays(&path) && !self.live_behind {
                let mut lost = false;
                for cmd in doc.take_applied() {
                    let empty = matches!(&cmd, engine::Command::Batch(v) if v.is_empty());
                    let sent = live::live_json(&cmd).is_some_and(|json| self.game.send_command(json, &path));
                    if !sent && !empty {
                        // Nothing after a gap: later edits would meet a different state.
                        lost = true;
                        break;
                    }
                }
                if lost {
                    self.fall_behind(toasts);
                }
            } else {
                doc.drop_applied();
            }
        }

        self.console.extend(self.viewport.take_log(&self.clock));
        for e in self.viewport.take_events() {
            match e {
                ViewportEvent::Error(msg) => {
                    self.problems.set_runtime(msg.as_deref());
                    if msg.is_some() {
                        toasts.error(t("game.script_error"));
                    }
                }
                ViewportEvent::Watch { paused } => {
                    if paused {
                        toasts.info(t("watch.paused"));
                    }
                    self.show_tab(Tab::Debug);
                }
                ViewportEvent::Panicked(text) => {
                    self.problems.set_runtime(Some(&text));
                    self.console.push(editor_line(JobKind::Run, Level::Error, text, &self.clock));
                    toasts.error(t("viewport.panicked_toast"));
                    self.show_tab(Tab::Console);
                }
            }
        }

        if self.drafts.due() {
            self.write_drafts();
        }

        let changes = self.watcher.as_ref().map(Watcher::changes).unwrap_or_default();
        if !changes.is_empty() {
            if let Some(super::Dialog::ExportPlan(preview)) = &mut self.dialog {
                preview.stale = true;
            }
            self.viewport.files_changed(&changes);
            self.assets.files_changed(&changes);
            self.explorer.invalidate();
            for doc in self.docs.iter_mut() {
                if changes.contains(&doc.path) && !doc.on_disk_change() {
                    log::info!("{} was removed on disk", doc.path.display());
                }
                if let Some(tiles) = doc.tiles_mut() {
                    tiles.files_changed(&changes);
                }
            }
            self.scene_files_changed(&changes, toasts);
        }
    }

    /// The game and the document went apart: say so once, and how to get back.
    fn fall_behind(&mut self, toasts: &mut Toasts) {
        if !self.live_behind {
            self.live_behind = true;
            toasts.warning(t("live.behind"));
        }
        if let Some(doc) = &mut self.scene {
            doc.drop_applied();
        }
    }

    /// Files changed on disk (an agent, git, another editor): see [`SceneDocument::disk_change`].
    pub(super) fn scene_files_changed(&mut self, changes: &std::collections::HashSet<PathBuf>, toasts: &mut Toasts) {
        let Some(doc) = &mut self.scene else { return };
        let change = doc.disk_change(changes);
        match change {
            DiskChange::Nothing => {}
            DiskChange::Reload => match doc.reload() {
                Ok(()) => {
                    toasts.info(tf("scene.reloaded", &[("name", &doc.file_name())]));
                    return;
                }
                Err(e) => toasts.error(e),
            },
            DiskChange::Conflict => doc.conflict = true,
        }
        for error in doc.refresh_render_assets(changes) {
            toasts.error(error);
        }
        let report = doc.reload_prefab_dependencies(changes);
        if !report.instances.is_empty() {
            toasts.info(t("scene.prefab_reloaded"));
        }
        for w in report.warnings {
            toasts.warning(w);
        }
        for e in report.errors {
            toasts.error(e);
        }
        if change == DiskChange::Conflict && self.dialog.is_none() {
            self.open_dialog(Dialog::SceneConflict);
        }
    }

    /// The layer list and brush inspector can own dock focus while the map
    /// still owns edits. A hidden file must never intercept scene shortcuts.
    pub(super) fn visible_map(&self) -> Option<PathBuf> {
        // A map can stay visible in a second split while Game or a studio owns
        // the sidebars. The last open document is not the active work surface.
        let Tab::Doc(path) = self.work_tab()? else { return None };
        super::tilemap::is_map(path).then(|| path.clone())
    }

    /// These commands act on the editable scene only. In particular,
    /// selecting a running object must not target a hidden edit selection.
    pub(super) fn scene_commands(&self) -> bool {
        self.scene.is_some() && !self.play_panels() && self.visible_asset().is_none() && self.visible_map().is_none()
    }

    /// An explicit Scene menu action can edit an open scene. Save and undo
    /// instead follow the clicked authoring panel or the current work area.
    pub(super) fn scene_shortcuts(&self) -> bool {
        (self.scene_focus || self.work_area() == super::chrome::WorkArea::Scene) && self.scene_commands()
    }

    pub(super) fn scene_selection(&self) -> Option<super::SceneSelection> {
        if self.work_area() != super::chrome::WorkArea::Scene || !self.scene_commands() {
            return None;
        }
        let doc = self.scene.as_ref()?;
        let mut title = doc.name(doc.primary()?);
        if doc.selection().len() > 1 {
            title.push_str(&format!(" +{}", doc.selection().len() - 1));
        }
        let file = doc.path().file_name().unwrap_or_default().to_string_lossy();
        title.push_str(&format!(" · {file}"));
        Some(super::SceneSelection { path: doc.path().to_owned(), revision: doc.revision(), nodes: doc.selection().to_vec(), title })
    }

    pub(super) fn can_add_component(&self) -> bool {
        self.scene_commands() && self.scene.as_ref().is_some_and(|doc| self.inspector.matches_selection(doc))
    }

    pub(super) fn play_panels(&self) -> bool {
        self.work_area() == super::chrome::WorkArea::Game && show_play_panels(&self.dock, self.viewport.play_active(), self.scene_focus)
    }

    /// The inspector follows the active split even after a sidebar takes focus.
    pub(super) fn visible_asset(&self) -> Option<&std::path::Path> {
        let Tab::Asset(path) = self.work_tab()? else { return None };
        Some(path.as_path())
    }

    pub(super) fn shortcuts(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        // A dialog is open, or the game in the viewport has the keyboard (F5 is its key then). While a text field is
        // being edited, editor-wide keys still work; only undoing the scene would steal the field's own undo.
        let dialog = self.dialog.is_some() || self.palette.mode().is_some() || ui.ctx().memory(|m| m.top_modal_layer().is_some());
        let game = self.viewport.wants_keyboard();
        let typing = ui.ctx().text_edit_focused()
            && !self.hierarchy.owns_keyboard(ui.ctx())
            && !self.scene_view.owns_keyboard(ui.ctx())
            && !self.animation_preview.owns_keyboard(ui.ctx());
        if !dialog
            && !game
            && !typing
            && self.work_area() == super::chrome::WorkArea::Game
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11))
        {
            self.viewport.maximized = !self.viewport.maximized;
        }
        if !dialog
            && !game
            && !typing
            && !self.scene_view.wants_keyboard()
            && matches!(self.work_tab(), Some(Tab::SceneView))
            && let Some(doc) = &self.scene
            && let Some(id) = doc.primary()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F))
        {
            self.scene_view.focus(doc, id);
            self.hierarchy.reveal(doc, id);
        }
        let active_map = self.visible_map();
        let has_history = match &active_map {
            // JSON mode leaves the key to TextEdit, never to a hidden scene.
            Some(path) => self.docs.get(path).is_some_and(|d| d.is_tilemap()),
            // A script tab without keyboard focus is not permission to undo the scene.
            None => self.scene_shortcuts(),
        };
        if has_history && !self.scene_view.wants_keyboard() {
            let scene_keys = [
                (KeyboardShortcut::new(ctrl_shift, Key::Z), Action::SceneRedo),
                (KeyboardShortcut::new(ctrl, Key::Z), Action::SceneUndo),
                (KeyboardShortcut::new(ctrl, Key::Y), Action::SceneRedo),
            ];
            let on = shortcut_fires(ShortcutScope::Scene, dialog, game, typing);
            ui.input_mut(|i| {
                for (shortcut, action) in scene_keys {
                    if !on || !i.consume_shortcut(&shortcut) {
                        continue;
                    }
                    if let Some(path) = &active_map {
                        if let Some(doc) = self.docs.get_mut(path) {
                            doc.tile_history(matches!(action, Action::SceneRedo));
                        }
                    } else {
                        actions.push(action);
                    }
                }
            });
        }
        let mut table = global_shortcuts();
        for (binding, action) in &mut table {
            if matches!(action, Action::TogglePlay) && binding.modifiers == Modifiers::NONE {
                binding.logical_key = self.play_key.key();
            }
        }
        let on = shortcut_fires(ShortcutScope::Global, dialog, game, typing);
        ui.input_mut(|i| {
            for (shortcut, action) in table {
                if on && i.consume_shortcut(&shortcut) {
                    actions.push(action);
                }
            }
        });
    }

    // ------------------------------------------------------------------ chrome

    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, compact: bool, profiles: &toml::Table) {
        let ctx = ui.ctx().clone();
        let fmt = |s: &KeyboardShortcut| ctx.format_shortcut(s);
        let sc_save = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S));
        let sc_save_all = fmt(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S));
        let sc_close = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::W));
        let sc_settings = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma));
        let sc_restart = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::F5));
        let sc_first = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::F7));
        let sc_reload = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::R));
        let root = self.project.root.clone();
        let item = |ui: &mut egui::Ui, text: &str, shortcut: &str, enabled: bool| -> bool {
            ui.set_min_width((ui.ctx().content_rect().width() - 32.).clamp(118., 242.));
            let clicked = ui.add_enabled(enabled, egui::Button::new(text).min_size(egui::vec2(0., 25.)).shortcut_text(shortcut)).clicked();
            if clicked {
                ui.close();
            }
            clicked
        };
        let state = self.transport_state();
        let running = self.game.state() != GameState::Stopped;
        let live = self.game.is_connected() && self.game.state() != GameState::Stopping;
        let has_doc = self.active_doc.is_some() || self.visible_asset().is_some();

        let mut menus = |ui: &mut egui::Ui| {
            ui.menu_button(t("menu.file"), |ui| {
                if item(ui, &format!("{}   {}", icon::SCENE, t("scene.new")), "", true) {
                    actions.push(Action::NewScene(root.join("scenes")));
                }
                if item(ui, &format!("{}   {}", icon::FILE_PLUS, t("menu.new_file")), "", true) {
                    actions.push(Action::NewFile(self.explorer.target_dir()));
                }
                if item(ui, &format!("{}   {}", icon::FOLDER_PLUS, t("menu.new_folder")), "", true) {
                    actions.push(Action::NewFolder(self.explorer.target_dir()));
                }
                if item(ui, &format!("{}   {}", icon::IMPORT, t("intake.menu")), "", self.game.write_blocker().is_none()) {
                    actions.push(Action::ImportAssets { dir: self.explorer.target_dir(), files: Vec::new() });
                }
                ui.separator();
                if item(ui, &format!("{}   {}", icon::SAVE, t("menu.save")), &sc_save, has_doc || self.scene.is_some()) {
                    actions.push(Action::SaveActive);
                }
                if item(
                    ui,
                    &format!("{}   {}", icon::SCENE, t("scene.save")),
                    "",
                    self.scene_commands() && self.scene.as_ref().is_some_and(|doc| doc.is_dirty()),
                ) {
                    actions.push(Action::SaveScene);
                }
                if item(ui, &format!("{}   {}", icon::SAVE, t("menu.save_all")), &sc_save_all, self.has_unsaved()) {
                    actions.push(Action::SaveAll);
                }
                if item(ui, &format!("{}   {}", icon::CLOSE, t("menu.close_tab")), &sc_close, has_doc) {
                    actions.push(Action::CloseActive);
                }
                ui.separator();
                if item(ui, &format!("{}   {}", icon::BUILD, t("export.menu")), "", self.game.write_blocker().is_none()) {
                    actions.push(Action::PreviewExport);
                }
                if item(ui, &format!("{}   {}", icon::FOLDER_OPEN, t("menu.reveal_project")), "", true) {
                    actions.push(Action::Reveal(root.clone()));
                }
                if item(ui, &format!("{}   {}", icon::SETTINGS, t("project_options.title")), "", true) {
                    actions.push(Action::ProjectSettings);
                }
                if item(ui, &format!("{}   {}", icon::SETTINGS, t("settings.title")), &sc_settings, true) {
                    actions.push(Action::Settings);
                }
                ui.separator();
                if item(ui, &format!("{}   {}", icon::HOME, t("menu.close_project")), "", true) {
                    actions.push(Action::CloseProject);
                }
                if item(ui, &format!("{}   {}", icon::CLOSE, t("menu.exit")), "", true) {
                    actions.push(Action::Quit);
                }
            });
            ui.menu_button(t("shell.edit"), |ui| {
                if let Some(path) = self.context_doc() {
                    if self.docs.get(&path).is_some_and(|doc| doc.is_tilemap()) {
                        for (label, key, redo) in [(t("scene.undo"), Key::Z, false), (t("scene.redo"), Key::Y, true)] {
                            if item(ui, label, &fmt(&KeyboardShortcut::new(Modifiers::COMMAND, key)), true)
                                && let Some(doc) = self.docs.get_mut(&path)
                            {
                                doc.tile_history(redo);
                            }
                        }
                    } else {
                        super::documents::edit_menu(ui, &path, &mut self.docs);
                    }
                    return;
                }
                let open = self.scene_commands();
                let target = self.scene_selection();
                let (can_undo, can_redo) = self.scene.as_ref().map_or((false, false), |d| (d.can_undo(), d.can_redo()));

                let undo = self
                    .scene
                    .as_ref()
                    .and_then(|d| d.undo_label())
                    .map_or(t("scene.undo").to_string(), |l| format!("{}: {l}", t("scene.undo")));
                let redo = self
                    .scene
                    .as_ref()
                    .and_then(|d| d.redo_label())
                    .map_or(t("scene.redo").to_string(), |l| format!("{}: {l}", t("scene.redo")));
                if item(ui, &undo, &fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z)), open && can_undo) {
                    actions.push(Action::SceneUndo);
                }
                if item(ui, &redo, &fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y)), open && can_redo) {
                    actions.push(Action::SceneRedo);
                }
                ui.separator();
                ui.menu_button(format!("{}  {}", icon::PLUS, t("hierarchy.create")), |ui| {
                    for p in insert_presets() {
                        let text = RichText::new(format!("{}  {}", p.icon, t(p.label)));
                        if ui.add_enabled(open, egui::Button::new(text)).clicked() {
                            actions.push(Action::SceneCreate(p.node));
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.add_enabled(open, egui::Button::new(format!("{}  {}", icon::SEARCH, t("insert.more")))).clicked() {
                        actions.push(Action::OpenPalette(palette::Mode::Insert));
                        ui.close();
                    }
                });
                if item(ui, &format!("{}   {}", icon::PLUS, t("inspector.add_component")), "", self.can_add_component()) {
                    actions.push(Action::AddComponent);
                }
                if let Some(target) = target {
                    let keys = fmt(&KeyboardShortcut::new(Modifiers::COMMAND, Key::D));
                    if item(ui, &target.label(t("hierarchy.duplicate")), &keys, true) {
                        actions.push(Action::SceneDuplicate(target.clone()));
                    }
                    if item(ui, &target.label(t("hierarchy.delete")), "Del", true) {
                        actions.push(Action::SceneDelete(target));
                    }
                }
            });
            ui.menu_button(t("menu.game"), |ui| {
                let viewport_idle = !self.viewport.play_active();
                if item(ui, &format!("{} {}", icon::RUN, t("game.run")), self.play_key.label(), viewport_idle) {
                    actions.push(Action::TogglePlay);
                }
                if item(ui, &format!("{} {}", icon::RUN, t("game.run_devtools")), "", !running) {
                    actions.push(Action::Run);
                }
                if item(ui, &format!("{} {}", icon::STOP, t("game.stop")), "Shift+F5", running || !viewport_idle) {
                    actions.push(Action::Stop);
                }
                if item(
                    ui,
                    &format!("{} {}", icon::RESTART, t("game.restart")),
                    &sc_restart,
                    !matches!(state, GameState::Stopped | GameState::Stopping),
                ) {
                    actions.push(Action::Restart);
                }
                ui.separator();
                let paused = state == GameState::Paused;
                let can_control = matches!(state, GameState::Running | GameState::Paused);
                let pause = if paused { t("game.resume") } else { t("game.pause") };
                if item(ui, pause, "F6", can_control) {
                    actions.push(Action::TogglePause);
                }
                if item(ui, &format!("{}   {}", icon::FIRST_FRAME, t("game.first_frame")), &sc_first, state == GameState::Stopped) {
                    actions.push(Action::FirstFrame);
                }
                if item(ui, &format!("{}   {}", icon::STEP, t("game.step")), "F7", can_control) {
                    actions.push(Action::Step);
                }
                if item(ui, &format!("{}   {}", icon::RELOAD, t("game.reload")), &sc_reload, live) {
                    actions.push(Action::Reload);
                }
                ui.separator();
                if item(ui, &format!("{} {}", icon::CHECK, t("game.check")), "F8", !self.game.is_checking()) {
                    actions.push(Action::Check);
                }
                if item(ui, &format!("{} {}", icon::BUILD, t("game.build")), "", self.game.write_blocker().is_none()) {
                    actions.push(Action::Build);
                }
                if item(ui, &format!("{}   {}", icon::FOLDER, t("menu.open_dist")), "", root.join("dist").is_dir()) {
                    actions.push(Action::Reveal(root.join("dist")));
                }
            });
            ui.menu_button(t("menu.view"), |ui| {
                for (glyph, caption, shortcut, action) in [
                    (icon::SCENE, t("workspace.mode_scene"), "Alt+1", Action::ShowTab(Tab::SceneView)),
                    (icon::VIEWPORT, t("workspace.mode_game"), "Alt+2", Action::ShowTab(Tab::Viewport)),
                    (icon::CODE, t("workbench.code"), "Alt+3", Action::ShowScript),
                ] {
                    if item(ui, &format!("{glyph}  {caption}"), shortcut, true) {
                        actions.push(action);
                    }
                }
                ui.separator();
                ui.menu_button(t("layouts.title"), |ui| {
                    super::layout_profiles::menu(ui, profiles, self.layout_snapshot().as_ref(), actions)
                });
                if let Some((_, folded)) = self.drawer_state()
                    && item(ui, if folded { t("workbench.unfold") } else { t("workbench.fold") }, "Ctrl+J", true)
                {
                    actions.push(Action::ToggleDrawer);
                }
                if item(ui, &format!("{}   {}", icon::FOLDER, t("tab.explorer")), "Ctrl+Shift+E", true) {
                    actions.push(Action::FocusProject);
                }
                for (tab, label, shortcut) in [
                    (Tab::Hierarchy, t("tab.hierarchy"), ""),
                    (Tab::Inspector, t("tab.inspector"), ""),
                    (Tab::Assistant, t("tab.assistant"), "Ctrl+L"),
                    (Tab::Console, t("tab.console"), ""),
                    (Tab::Problems, t("tab.problems"), ""),
                    (Tab::Debug, t("tab.debug"), ""),
                    (Tab::Profiler, t("tab.profiler"), ""),
                    (Tab::Scene, t("tab.scene"), ""),
                ] {
                    if item(ui, label, shortcut, true) {
                        actions.push(Action::ShowTab(tab));
                    }
                }
                ui.menu_button(t("workbench.previews"), |ui| {
                    for (tab, label) in [
                        (Tab::MaterialPreview, t("tab.material_preview")),
                        (Tab::AnimationPreview, t("tab.animation_preview")),
                        (Tab::ParticlePreview, t("tab.particle_preview")),
                    ] {
                        if item(ui, label, "", true) {
                            actions.push(Action::ShowTab(tab));
                        }
                    }
                });
            });
            ui.menu_button(t("menu.help"), |ui| {
                let docs = root.join("docs");
                if item(ui, &format!("{}   {}", icon::FILE_TEXT, t("menu.api_docs")), "", docs.is_dir()) {
                    actions.push(Action::Reveal(docs.clone()));
                }
                let agents = root.join("AGENTS.md");
                if item(ui, "AGENTS.md", "", agents.is_file()) {
                    actions.push(Action::OpenFile(agents));
                }
                ui.separator();
                ui.label(RichText::new(format!("{} {}", t("app.name"), crate::VERSION)).small().color(theme::TEXT_DIM));
            });
        };
        if compact {
            menus(ui);
        } else {
            egui::MenuBar::new().ui(ui, menus);
        }
    }

    fn localize_dock(&mut self) {
        let lang = i18n::lang();
        if self.dock_lang == Some(lang) {
            return;
        }
        self.dock_lang = Some(lang);
        let tr = &mut self.dock.translations;
        tr.tab_context_menu.close_button = t("dock.close").into();
        tr.tab_context_menu.eject_button = t("dock.eject").into();
        tr.tab_context_menu.hide_tab_bar_button = t("dock.hide_tab_bar").into();
        tr.tab_context_menu.show_tab_bar_button = t("dock.show_tab_bar").into();
        tr.leaf.close_button_disabled_tooltip = t("dock.cannot_close").into();
        tr.leaf.close_all_button = t("dock.close_all").into();
        tr.leaf.minimize_button = t("dock.minimize").into();
    }

    fn dock_ui(&mut self, ui: &mut egui::Ui, settings: &Settings, actions: &mut Vec<Action>) {
        self.localize_dock();
        let bounds = ui.available_rect_before_wrap();
        let geometry = self.fit_dock(bounds.size());
        if let Some(fit) = &mut self.layout_fit {
            fit.resize(&mut self.dock, bounds, geometry.is_some());
        }
        // Flush dock edges share a single divider.
        let mut style = egui_dock::Style::from_egui(ui.style());
        let top = egui::CornerRadius::ZERO;
        let bottom = egui::CornerRadius::ZERO;
        style.main_surface_border_stroke = egui::Stroke::NONE;
        style.tab_bar.bg_fill = theme::INPUT_BG;
        style.tab_bar.hline_color = theme::BORDER;
        style.tab_bar.height = 30.0;
        style.tab_bar.corner_radius = top;
        style.separator.width = 3.0;
        // One-row browser + controls. The default 175 pt minimum made resized drawers snap back on large screens.
        style.separator.extra = 96.0;
        style.separator.extra_interact_width = 4.0;
        style.separator.color_idle = theme::BG;
        style.separator.color_hovered = theme::ACCENT_DIM;
        style.separator.color_dragged = theme::ACCENT;
        style.tab.tab_body.bg_fill = theme::PANEL;
        style.tab.tab_body.stroke = egui::Stroke::NONE;
        style.tab.tab_body.corner_radius = bottom;
        style.tab.tab_body.inner_margin = egui::Margin::same(6);
        style.tab.spacing = 0.0;
        style.tab.minimum_width = Some(68.0);
        let tab_style = |bg: egui::Color32, text: egui::Color32| egui_dock::TabInteractionStyle {
            outline_color: egui::Color32::TRANSPARENT,
            corner_radius: egui::CornerRadius::ZERO,
            bg_fill: bg,
            text_color: text,
        };
        style.tab.active = tab_style(theme::PANEL, theme::TEXT);
        style.tab.focused = tab_style(theme::SURFACE, theme::TEXT);
        style.tab.inactive = tab_style(theme::INPUT_BG, theme::TEXT_DIM);
        style.tab.hovered = tab_style(theme::SURFACE, theme::TEXT);
        style.tab.active_with_kb_focus = style.tab.active.clone();
        style.tab.focused_with_kb_focus = style.tab.focused.clone();
        style.tab.inactive_with_kb_focus = style.tab.inactive.clone();
        style.tab.hline_below_active_tab_name = false;
        style.buttons.close_tab_color = theme::TEXT_FAINT;
        style.buttons.close_tab_active_color = theme::TEXT;
        style.buttons.close_tab_bg_fill = theme::RAISED;
        style.overlay.selection_color = theme::ACCENT.gamma_multiply(0.35);

        self.assistant.document_host = self.assistant_document();
        // The `ant` CLI is asked for credentials only once the assistant is actually shown.
        let ai_ready = if tab_visible(&self.dock, &Tab::Assistant) { self.assistant_ready() } else { Ok(()) };
        // The last script remains the save target while other tabs have focus.
        // Only a *visible* tile map takes over the scene sidebars.
        let tilemap = self.visible_map().filter(|path| self.docs.get(path).is_some_and(|d| d.is_tilemap()));
        let asset = self.visible_asset().map(std::path::Path::to_path_buf);
        let drawer = self.drawer_state().map(|(tab, folded)| (tab.clone(), folded));
        let current = self.work_tab().cloned();
        let pinned = self.scene.as_ref().is_some_and(|doc| self.inspector.pinned_to(doc));
        let separate = tab_visible(&self.dock, &Tab::Inspector) && !pinned;
        let dock_groups = self.dock.iter_leaves().filter_map(|(path, leaf)| Some((path, leaf.tabs.get(leaf.active.0)?.clone()))).collect();
        let open_paths = self
            .dock
            .iter_all_tabs()
            .filter_map(|(_, tab)| match tab {
                Tab::Asset(path) | Tab::Doc(path) => Some(path.to_owned()),
                _ => None,
            })
            .collect();
        let mut viewer = Viewer {
            open_paths,
            dock_groups,
            current,
            pinned,
            separate,
            clicked_work: None,
            drawer,
            root: &self.project.root,
            tilemap: tilemap.as_deref(),
            asset: asset.as_deref(),
            play_panels: tilemap.is_none() && self.play_panels(),
            live_behind: self.live_behind,
            docs: &mut self.docs,
            drafts: &self.drafts,
            explorer: &mut self.explorer,
            console: &mut self.console,
            problems: &mut self.problems,
            profiler: &mut self.profiler,
            game: &mut self.game,
            viewport: &mut self.viewport,
            assets: &mut self.assets,
            scene: &mut self.scene,
            hierarchy: &mut self.hierarchy,
            inspector: &mut self.inspector,
            scene_view: &mut self.scene_view,
            material_preview: &mut self.material_preview,
            animation_preview: &mut self.animation_preview,
            particle_preview: &mut self.particle_preview,
            assistant: &mut self.assistant,
            ai_ready,
            assistant_action: None,
            failed_nodes: &self.failed_nodes,
            scene_events: Vec::new(),
            clicked_scene: None,
            settings,
            actions,
        };
        DockArea::new(&mut self.dock)
            .window_bounds(bounds)
            .style(style)
            .show_leaf_collapse_buttons(false)
            .show_add_buttons(false)
            .show_add_popup(false)
            .show_leaf_close_all_buttons(false)
            .show_inside(ui, &mut viewer);
        let scene_events = std::mem::take(&mut viewer.scene_events);
        let clicked_scene = viewer.clicked_scene;
        let clicked_work = viewer.clicked_work.take();
        let assistant_action = viewer.assistant_action.take();
        self.resized_splits(geometry);
        if let Some(action) = assistant_action {
            self.assistant_action(action, settings);
        }
        if let Some(tab) = clicked_work.or_else(|| self.focused_work().cloned()).filter(|tab| tab_visible(&self.dock, tab)) {
            if let Tab::Doc(path) = &tab {
                self.active_doc = Some(path.clone());
            }
            self.recent_work = Some(tab);
        }
        // Keyboard shortcuts (save, undo) follow the panel that was clicked last: a click in the 3D view does not
        // move the dock's focus, a click into a panel does.
        if let Some(scene) = clicked_scene {
            self.scene_focus = scene;
        }
        for e in scene_events {
            match e {
                SceneEvent::Error(m) => actions.push(Action::Toast(true, m)),
                SceneEvent::Info(m) => actions.push(Action::Toast(false, m)),
                SceneEvent::Focus(id) => {
                    if let Some(doc) = &self.scene {
                        self.scene_view.focus(doc, &id);
                        self.hierarchy.reveal(doc, &id);
                        self.scene_focus = true;
                        self.show_tab(Tab::SceneView);
                    }
                }
                SceneEvent::OpenFile(path) => actions.push(Action::OpenFile(path)),
                SceneEvent::SaveScene => actions.push(Action::SaveScene),
                SceneEvent::SculptTerrain(target) => {
                    if let Err(e) = self.open_terrain_brush(*target) {
                        actions.push(Action::Toast(true, e));
                    }
                }
                SceneEvent::MaterialWorkbench => actions.push(Action::ShowTab(Tab::MaterialPreview)),
                SceneEvent::AnimationTimeline => actions.push(Action::ShowTab(Tab::AnimationPreview)),
                SceneEvent::ShowHierarchy => actions.push(Action::ShowTab(Tab::Hierarchy)),
                SceneEvent::MakePrefab(id) => actions.push(Action::MakePrefab(id)),
            }
        }
        // The active document was closed by its tab button.
        if let Some(p) = &self.active_doc
            && self.docs.get(p).is_none()
        {
            self.active_doc = self.dock.iter_all_tabs().find_map(|(_, t)| if let Tab::Doc(p) = t { Some(p.clone()) } else { None });
        }
    }

    // ------------------------------------------------------------------ dialogs
}
