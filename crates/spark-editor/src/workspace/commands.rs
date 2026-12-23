//! Every command of [`crate::keys`] is run here, whether it came from a key, a menu, the palette or a panel. The same
//! place decides whether a command can run now, and why not.

use std::path::PathBuf;

use eframe::egui;

use crate::app::AppAction;
use crate::i18n::{t, tf};
use crate::keys::{self, Cmd, Scope};
use crate::project_state::ViewState;
use crate::scene::document::{SceneDocument, Settle, is_scene_file};
use crate::scene::view::has_camera;
use crate::settings::Settings;
use crate::toasts::Toasts;

use super::game::GameState;
use super::viewer::{ShortcutScope, shortcut_fires};
use super::{Action, Dialog, Tab, Workspace, palette, tab_visible};

impl Workspace {
    // ------------------------------------------------------------------ keyboard

    pub(super) fn shortcuts(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        // A dialog is open, or the game in the viewport has the keyboard (F5 is its key then). While a text field is
        // being edited, editor-wide keys still work; only undoing the scene would steal the field's own undo.
        let dialog = self.dialog.is_some() || self.palette.mode().is_some() || ctx.memory(|m| m.top_modal_layer().is_some());
        let game = self.viewport.wants_keyboard();
        let tree = self.hierarchy.owns_keyboard(&ctx);
        let typing =
            ctx.text_edit_focused() && !tree && !self.scene_view.owns_keyboard(&ctx) && !self.animation_preview.owns_keyboard(&ctx);
        if !shortcut_fires(ShortcutScope::Global, dialog, game, typing) {
            return;
        }
        let mut found = Vec::new();
        if self.debugger.paused() {
            found.extend(ui.input_mut(|i| keys::take(i, Scope::Paused, typing, |_| true)));
        }
        let document = self.context_doc();
        let map = self.visible_map().filter(|path| self.docs.get(path).is_some_and(|d| d.is_visual()));
        if document.is_some() && map.is_none() {
            found.extend(ui.input_mut(|i| keys::take(i, Scope::Code, typing, |_| true)));
        }
        let files = self.explorer.owns_keyboard(&ctx);
        let busy = self.scene_view.wants_keyboard();
        if let Some(path) = &map {
            if !typing {
                for (cmd, redo) in [(Cmd::Redo, true), (Cmd::Undo, false)] {
                    if ui.input_mut(|i| keys::pressed(i, cmd))
                        && let Some(doc) = self.docs.get_mut(path)
                    {
                        doc.tile_history(redo);
                    }
                }
            }
        } else if self.scene_shortcuts() && shortcut_fires(ShortcutScope::Scene, dialog, game, typing) && !busy {
            // The Project list has its own copy, rename and delete, but undoing the scene stays possible there.
            let scene = |cmd: Cmd| {
                let own = matches!(cmd, Cmd::Delete | Cmd::Duplicate | Cmd::Rename);
                (!files || matches!(cmd, Cmd::Undo | Cmd::Redo)) && !(tree && own)
            };
            found.extend(ui.input_mut(|i| keys::take(i, Scope::Scene, false, scene)));
            let view = !files && matches!(self.work_tab(), Some(Tab::SceneView));
            if view && !egui::Popup::is_any_open(&ctx) {
                // End goes to the last row while the tree has the focus.
                found.extend(ui.input_mut(|i| keys::take(i, Scope::View, false, |cmd| !(tree && cmd == Cmd::DropFloor))));
                if let Some((save, slot)) = ui.input_mut(keys::slot) {
                    actions.push(Action::Bookmark(slot, save));
                }
            }
        }
        // In a script Alt+Left first returns from the module the caret came from.
        let module = document.as_ref().is_some_and(|path| typing && self.docs.can_return(path));
        let own_back = files || module;
        found.extend(ui.input_mut(|i| keys::take(i, Scope::Global, typing, |cmd| !(own_back && matches!(cmd, Cmd::Back | Cmd::Forward)))));
        actions.extend(found.into_iter().map(Action::Cmd));
        // After the keys of the editor, so an extension cannot take one of them away.
        if !typing && let Some(key) = self.extensions.pressed(&ctx) {
            actions.push(Action::ExtensionCommand(key));
        }
        // The extra mouse buttons go back and forward, like in a browser. The Project panel takes them over its own list.
        for (button, cmd) in [(egui::PointerButton::Extra1, Cmd::Back), (egui::PointerButton::Extra2, Cmd::Forward)] {
            if ui.input(|i| i.pointer.button_pressed(button)) && self.hovered_tab != Some(Tab::Explorer) {
                actions.push(Action::Cmd(cmd));
            }
        }
    }

    // ------------------------------------------------------------------ availability

    /// `Err` = why the command cannot run now (shown on the disabled menu entry).
    pub(super) fn can_run(&self, cmd: Cmd) -> Result<(), &'static str> {
        use Cmd as C;
        let need = |ok: bool, why: &'static str| if ok { Ok(()) } else { Err(why) };
        let state = self.transport_state();
        let controls = matches!(state, GameState::Running | GameState::Paused);
        let doc = self.scene.as_ref().filter(|_| self.scene_commands());
        let selected = doc.is_some_and(|d| !d.selection().is_empty());
        let scene = || if self.scene.is_none() { t("scene.none_open") } else { t("hierarchy.edit_scene") };
        let camera = || doc.is_some_and(|d| self.scene_view.command_camera(d).is_some());
        match cmd {
            C::Undo if self.context_doc().is_none() => {
                need(doc.is_some(), scene())?;
                need(doc.is_some_and(SceneDocument::can_undo), t("why.nothing_to_undo"))
            }
            C::Redo if self.context_doc().is_none() => {
                need(doc.is_some(), scene())?;
                need(doc.is_some_and(SceneDocument::can_redo), t("why.nothing_to_redo"))
            }
            C::Paste => {
                need(doc.is_some(), scene())?;
                need(self.clipboard.is_some(), t("why.clipboard_empty"))
            }
            C::ShowAll => {
                need(doc.is_some(), scene())?;
                need(doc.is_some_and(|d| !d.hidden.is_empty() || d.isolated.is_some()), t("why.nothing_hidden"))
            }
            C::UnlockAll => {
                need(doc.is_some(), scene())?;
                need(doc.is_some_and(|d| !d.locked.is_empty()), t("why.nothing_locked"))
            }
            C::ActivateCamera | C::LookThrough | C::LockCamera | C::AlignCamera | C::AlignView => {
                need(doc.is_some(), scene())?;
                need(camera(), t("camera.none"))
            }
            C::ExitCamera => need(self.scene_view.looking_through(), t("why.not_in_camera")),
            C::Isolate if doc.is_some_and(|d| d.isolated.is_some()) => Ok(()),
            C::Copy
            | C::Cut
            | C::Duplicate
            | C::Rename
            | C::Delete
            | C::Group
            | C::Ungroup
            | C::DropFloor
            | C::DropSurface
            | C::DropGroup
            | C::AlignNormal
            | C::Frame
            | C::Follow
            | C::Isolate
            | C::IsolateAdd
            | C::IsolateRemove
            | C::HideSelected
            | C::HideOthers
            | C::LockSelected
            | C::LockChildren
            | C::UnlockSelected => {
                need(doc.is_some(), scene())?;
                need(selected, t("sceneview.nothing_selected"))
            }
            _ if matches!(cmd.spec().scope, Scope::Scene | Scope::View) && self.context_doc().is_none() => need(doc.is_some(), scene()),
            C::Insert => need(doc.is_some(), scene()),
            C::Stop => need(state != GameState::Stopped, t("why.not_running")),
            C::Pause | C::Step => need(controls, t("why.not_running")),
            C::Restart => need(!matches!(state, GameState::Stopped | GameState::Stopping), t("why.not_running")),
            C::Reload => need(self.game.is_connected() && self.game.state() != GameState::Stopping, t("why.not_connected")),
            C::ToggleBreakpoint => need(self.debug_line().is_some(), t("debugger.no_script")),
            C::DebugContinue | C::StepOver | C::StepInto | C::StepOut => need(self.debugger.paused(), t("debugger.not_paused")),
            C::RunToCursor => {
                need(self.debugger.paused(), t("debugger.not_paused"))?;
                need(self.debug_line().is_some(), t("debugger.no_script"))
            }
            C::DebugPause => need(self.debugger.running() && !self.debugger.paused(), t("why.not_running")),
            C::FirstFrame => need(state == GameState::Stopped, t("why.running")),
            C::Check => need(!self.game.is_checking(), t("game.checking")),
            C::ReopenTab => need(!self.closed_tabs.is_empty(), t("why.no_closed_tab")),
            C::Back => need(self.visited_at > 0, t("why.no_history")),
            C::Forward => need(self.visited_at + 1 < self.visited.len(), t("why.no_history")),
            C::ProjectSearch | C::Save | C::SaveAs | C::SaveAll => Ok(()),
            _ => Ok(()),
        }
    }

    // ------------------------------------------------------------------ running

    pub(super) fn run_command(&mut self, cmd: Cmd, settings: &mut Settings, toasts: &mut Toasts) -> Option<AppAction> {
        use Cmd as C;
        if let Err(why) = self.can_run(cmd) {
            toasts.info(why);
            return None;
        }
        let action = match cmd {
            C::NewScene => Action::NewScene(self.project.root.join("scenes")),
            C::Open => return self.open_from_disk(toasts),
            C::Save => Action::SaveActive,
            C::SaveAs => {
                self.save_as(toasts);
                return None;
            }
            C::SaveAll => Action::SaveAll,
            C::Palette => Action::OpenPalette(palette::Mode::Commands),
            C::QuickOpen => Action::OpenPalette(palette::Mode::Files),
            C::ProjectSearch => Action::OpenPalette(palette::Mode::Text),
            C::Insert => Action::OpenPalette(palette::Mode::Insert),
            C::Assistant => Action::ShowTab(Tab::Assistant),
            C::Settings => Action::Settings,
            C::Keyboard => {
                self.open_dialog(Dialog::Settings(Box::new(crate::welcome::Preferences::keyboard(settings))));
                return None;
            }
            C::Undo => Action::SceneUndo,
            C::Redo => Action::SceneRedo,
            C::NextTab | C::PreviousTab => {
                self.cycle_tab(cmd == C::PreviousTab);
                return None;
            }
            C::CloseTab => Action::CloseActive,
            C::ReopenTab => {
                while let Some(tab) = self.closed_tabs.pop() {
                    if let Tab::Doc(path) | Tab::Asset(path) = &tab
                        && path.is_file()
                        && self.dock.find_tab(&tab).is_none()
                    {
                        let path = path.clone();
                        self.open_file(&path, None, toasts);
                        break;
                    }
                }
                return None;
            }
            C::Back | C::Forward => {
                self.travel(cmd == C::Forward);
                return None;
            }
            C::Maximize => {
                self.toggle_maximized();
                return None;
            }
            C::Drawer => Action::ToggleDrawer,
            C::Project => Action::FocusProject,
            C::ShowScene => Action::ShowTab(Tab::SceneView),
            C::ShowGame => Action::ShowTab(Tab::Viewport),
            C::ShowCode => Action::ShowScript,
            C::History => Action::ShowTab(Tab::History),
            C::Play => Action::TogglePlay,
            C::Stop => Action::Stop,
            C::Restart => Action::Restart,
            C::Pause => Action::TogglePause,
            C::Step => Action::Step,
            C::FirstFrame => Action::FirstFrame,
            C::Reload => Action::Reload,
            C::Check => Action::Check,
            C::Debugger => Action::ShowTab(Tab::Debugger),
            C::Git => Action::ShowTab(Tab::Git),
            C::Collab => Action::ShowTab(Tab::Collab),
            C::ToggleBreakpoint | C::RunToCursor | C::DebugContinue | C::DebugPause | C::StepOver | C::StepInto | C::StepOut => {
                self.debug_command(cmd);
                return None;
            }
            C::FilesCopy
            | C::FilesCut
            | C::FilesPaste
            | C::FilesDuplicate
            | C::FilesRename
            | C::FilesDelete
            | C::FilesFolder
            | C::FilesPath => {
                let mut actions = Vec::new();
                self.explorer.command(cmd, &mut actions);
                self.show_tab(Tab::Explorer);
                for action in actions {
                    self.handle(action, settings, toasts);
                }
                return None;
            }
            _ => {
                if let Err(e) = self.scene_command(cmd, toasts) {
                    toasts.error(e);
                }
                return None;
            }
        };
        self.handle(action, settings, toasts)
    }

    fn scene_command(&mut self, cmd: Cmd, toasts: &mut Toasts) -> Result<(), String> {
        use Cmd as C;
        let Some(doc) = &mut self.scene else { return Ok(()) };
        if self.scene_view.switch(cmd, doc) {
            return Ok(());
        }
        let selection = doc.selection().to_vec();
        match cmd {
            C::Copy | C::Cut => {
                let clip = if cmd == C::Cut { doc.cut_selected()? } else { doc.copy_selected()? };
                self.clipboard_text = Some(clip.names.join("\n"));
                self.clipboard = Some(clip);
            }
            C::Paste => {
                if let Some(clip) = &self.clipboard {
                    let ids = doc.paste(clip)?;
                    if let Some(id) = ids.first() {
                        self.hierarchy.reveal(doc, id);
                    }
                }
            }
            C::Duplicate => drop(doc.duplicate_selected()?),
            C::SelectAll => doc.select_all(),
            C::Delete => {
                if doc.delete_selected()? > 0 {
                    toasts.info(t("studio.deleted"));
                }
            }
            C::Rename => {
                if let Some(id) = doc.primary().cloned() {
                    if doc.is_locked(&id) {
                        return Err(tf("lock.refused", &[("name", &doc.display_name(&id))]));
                    }
                    self.hierarchy.reveal(doc, &id);
                    self.hierarchy.start_rename(id);
                    self.show_tab(Tab::Hierarchy);
                }
            }
            C::Group => {
                let id = doc.group_selected()?;
                self.hierarchy.reveal(doc, &id);
            }
            C::Ungroup => doc.ungroup_selected()?,
            C::DropFloor | C::DropSurface | C::DropGroup | C::AlignNormal => {
                let mode = match cmd {
                    C::DropSurface => Settle::Surface,
                    C::DropGroup => Settle::Group,
                    C::AlignNormal => Settle::Normal,
                    _ => Settle::Floor,
                };
                if doc.settle_selected(mode)? == 0 {
                    toasts.info(t("floor.nothing"));
                }
            }
            C::Frame => {
                if let Some(id) = doc.primary().cloned() {
                    self.scene_view.focus(doc, &id);
                    self.hierarchy.reveal(doc, &id);
                }
            }
            C::Follow => {
                let on = self.scene_view.follow_selection(doc);
                toasts.info(if on { t("sceneview.following") } else { t("sceneview.not_following") });
            }
            C::AlignCamera => {
                let id = self.scene_view.align_camera(doc)?;
                toasts.success(tf("camera.aligned", &[("name", &doc.display_name(&id))]));
            }
            C::AlignView => self.scene_view.align_view(doc)?,
            C::CreateCamera => {
                let id = self.scene_view.create_camera(doc)?;
                self.hierarchy.reveal(doc, &id);
            }
            C::ActivateCamera => {
                if let Some(id) = self.scene_view.command_camera(doc) {
                    doc.activate_camera(&id)?;
                    toasts.success(tf("camera.now_active", &[("name", &doc.display_name(&id))]));
                }
            }
            C::LookThrough => {
                let other = doc.primary().is_some_and(|id| has_camera(doc, id)) && !self.scene_view.looking_through();
                if self.scene_view.looking_through() && !other {
                    self.scene_view.leave_camera(true);
                } else {
                    self.scene_view.look_through(doc)?;
                }
            }
            C::LockCamera => drop(self.scene_view.toggle_steer(doc)?),
            C::ExitCamera => {
                doc.end_interaction();
                self.scene_view.leave_camera(true);
            }
            C::SaveBookmark => {
                let name = self.scene_view.save_bookmark(None);
                toasts.success(tf("bookmarks.saved", &[("name", &name)]));
            }
            C::Isolate => match doc.isolated.take() {
                Some(_) => {}
                None => doc.isolate(&selection),
            },
            C::IsolateAdd => doc.isolate_add(&selection),
            C::IsolateRemove => doc.isolate_remove(&selection),
            C::HideSelected => doc.hide(&selection),
            C::HideOthers => doc.hide_others(&selection),
            C::ShowAll => {
                doc.hidden.clear();
                doc.isolated = None;
            }
            C::LockSelected => doc.locked.extend(selection),
            C::LockChildren => {
                let branch = doc.branch(&selection);
                doc.locked.extend(branch);
            }
            C::UnlockSelected => {
                for id in doc.branch(&selection) {
                    doc.locked.remove(&id);
                }
            }
            C::UnlockAll => doc.locked.clear(),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn use_bookmark(&mut self, slot: u8, save: bool, toasts: &mut Toasts) {
        if save {
            let name = self.scene_view.save_bookmark(Some(slot));
            toasts.success(tf("bookmarks.saved", &[("name", &name)]));
        } else if !self.scene_view.open_bookmark(slot) {
            toasts.info(tf("bookmarks.none", &[("n", &slot)]));
        }
    }

    // ------------------------------------------------------------------ files

    /// A scene or a file of this project opens here, anything with a `game.toml` as another project.
    fn open_from_disk(&mut self, toasts: &mut Toasts) -> Option<AppAction> {
        let path = rfd::FileDialog::new()
            .set_title(t("cmd.open"))
            .set_directory(&self.project.root)
            .add_filter(t("open.filter"), &["scene", "prefab", "luau", "lua", "toml", "wgsl", "json", "md", "tmj"])
            .add_filter(t("open.all"), &["*"])
            .pick_file()?;
        self.open_outside(path, toasts)
    }

    /// Opens a path from outside the editor (a dialog, a file dropped on the window).
    pub(super) fn open_outside(&mut self, path: PathBuf, toasts: &mut Toasts) -> Option<AppAction> {
        let inside = path.canonicalize().is_ok_and(|p| self.project.root.canonicalize().is_ok_and(|root| p.starts_with(root)));
        let manifest = path.file_name().is_some_and(|n| n == spark_project::manifest::FILE);
        if inside && path.is_file() {
            self.open_startup_file(&path, toasts);
            return None;
        }
        if path.is_dir() || manifest || is_scene_file(&path) {
            let root = spark_project::find_root(&path);
            if let Err(e) = spark_project::detect(&root) {
                toasts.error(crate::app::describe(&e));
                return None;
            }
            if self.has_unsaved() {
                toasts.warning(t("open.save_first"));
                return None;
            }
            return Some(AppAction::OpenProject(if path.is_dir() { root } else { path }));
        }
        toasts.info(t("open.not_a_project"));
        None
    }

    /// Files dropped from the system anywhere but on the Project list go to its current folder.
    pub(super) fn outside_drop(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (hovering, files) = ctx
            .input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>()));
        if self.dialog.is_some() || self.palette.mode().is_some() {
            return;
        }
        if !files.is_empty() {
            if !actions.iter().any(|a| matches!(a, Action::ImportDropped(..))) {
                actions.push(Action::ImportDropped(self.explorer.target_dir(), files));
            }
        } else if hovering {
            let dir = self.explorer.target_dir();
            let folder = dir.strip_prefix(&self.project.root).unwrap_or(&dir).to_string_lossy().replace('\\', "/");
            let screen = ctx.content_rect();
            let paint = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("outside-drop")));
            paint.rect_stroke(screen.shrink(2.), 0., (2., crate::theme::ACCENT), egui::StrokeKind::Inside);
            let text = tf("intake.anywhere", &[("folder", &format!("/{folder}"))]);
            let galley = paint.layout_no_wrap(text, egui::FontId::proportional(14.), crate::theme::TEXT);
            let area = egui::Rect::from_center_size(screen.center_top() + egui::vec2(0., 60.), galley.size() + egui::vec2(24., 14.));
            paint.rect(area, 4., crate::theme::PANEL, (1., crate::theme::ACCENT), egui::StrokeKind::Inside);
            paint.galley(area.min + egui::vec2(12., 7.), galley, crate::theme::TEXT);
        }
    }

    /// Selects every node of the open scene that names this file in any of its components.
    pub(super) fn select_users(&mut self, path: &std::path::Path, toasts: &mut Toasts) {
        use spark_reflect::Value;
        fn names(value: &Value, file: &str) -> bool {
            match value {
                Value::Str(s) | Value::Asset(s) => s == file,
                Value::List(items) => items.iter().any(|v| names(v, file)),
                Value::Map(fields) | Value::Enum { fields, .. } => fields.iter().any(|(_, v)| names(v, file)),
                _ => false,
            }
        }
        let file = path.strip_prefix(&self.project.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        let Some(doc) = &mut self.scene else {
            toasts.info(t("scene.none_open"));
            return;
        };
        let components = &engine::registry::registry().components;
        let mut found = Vec::new();
        for (oid, node) in doc.world.scene.iter() {
            let Some(id) = doc.id_of(oid) else { continue };
            let used = components.iter().any(|c| (c.get)(node).is_some_and(|v| names(&v, &file)))
                || engine::MATERIAL_ASSETS.iter().any(|slot| doc.world.material_asset(&node.material, slot).as_deref() == Some(&*file))
                || doc.mesh_source(&id).is_some_and(|source| names(&spark_reflect::ReflectEnum::to_value(&source), &file))
                || doc.world.prefab_instance(&id).is_some_and(|instance| instance.path == file);
            if used {
                found.push(id);
            }
        }
        if found.is_empty() {
            toasts.info(tf("explorer.no_users", &[("name", &file)]));
            return;
        }
        toasts.info(tf("explorer.users", &[("n", &found.len()), ("name", &file)]));
        doc.set_selection(found);
        if let Some(id) = doc.primary().cloned() {
            self.scene_view.focus(doc, &id);
            self.hierarchy.reveal(doc, &id);
        }
        self.show_tab(Tab::SceneView);
    }

    fn save_as(&mut self, toasts: &mut Toasts) {
        let document = self.context_doc();
        let source = match (&document, &self.scene) {
            (Some(path), _) => path.clone(),
            (None, Some(scene)) if self.scene_commands() => scene.path().to_owned(),
            _ => {
                toasts.info(t("save_as.nothing"));
                return;
            }
        };
        let extension = source.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let mut picker = rfd::FileDialog::new().set_title(t("cmd.save_as"));
        if let (Some(dir), Some(name)) = (source.parent(), source.file_name()) {
            picker = picker.set_directory(dir).set_file_name(name.to_string_lossy());
        }
        if !extension.is_empty() {
            picker = picker.add_filter(&extension, &[&extension]);
        }
        let Some(picked) = picker.save_file() else { return };
        // The dialog returns absolute paths; keep the project's own spelling of them.
        let folder = picked.parent().and_then(|dir| dir.canonicalize().ok());
        let relative = self.project.root.canonicalize().ok().and_then(|root| Some(folder?.strip_prefix(root).ok()?.to_path_buf()));
        let (Some(relative), Some(name)) = (relative, picked.file_name()) else {
            toasts.error(t("save_as.outside"));
            return;
        };
        let target = self.project.root.join(relative).join(name);
        if target.exists() && target != source {
            toasts.error(tf("dialog.exists", &[("name", &name.to_string_lossy())]));
            return;
        }
        let result = if document.is_some() {
            match self.docs.get(&source) {
                Some(doc) => engine::file_tx::save(&target, None, doc.text.as_bytes()).map(|_| ()).map_err(|e| e.to_string()),
                None => return,
            }
        } else {
            match &mut self.scene {
                Some(doc) => doc.save_as(&target),
                None => return,
            }
        };
        match result {
            Ok(()) => {
                self.explorer.invalidate();
                if document.is_some() {
                    self.open_file(&target, None, toasts);
                }
                toasts.success(tf("save_as.done", &[("name", &name.to_string_lossy())]));
            }
            Err(e) => toasts.error(e),
        }
    }

    // ------------------------------------------------------------------ tabs

    /// The next tab in the group of the current document.
    fn cycle_tab(&mut self, back: bool) {
        let Some(at) = self.work_tab().and_then(|tab| self.dock.find_tab(tab)) else { return };
        let next = self.dock.leaf(at.node_path()).ok().and_then(|leaf| {
            let count = leaf.tabs.len();
            leaf.tabs.get((at.tab.0 + if back { count - 1 } else { 1 }) % count).cloned()
        });
        if let Some(tab) = next {
            self.show_tab(tab);
        }
    }

    /// Remembers where the user has been. Going back and forth moves inside the list instead of growing it.
    pub(super) fn note_visit(&mut self) {
        let Some(tab) = self.work_tab().cloned() else { return };
        if self.visited.get(self.visited_at) == Some(&tab) {
            return;
        }
        if !self.visited.is_empty() {
            self.visited.truncate(self.visited_at + 1);
        }
        self.visited.push(tab);
        if self.visited.len() > 64 {
            self.visited.remove(0);
        }
        self.visited_at = self.visited.len() - 1;
    }

    fn travel(&mut self, forward: bool) {
        let mut at = self.visited_at;
        loop {
            let next = if forward { at + 1 } else { at.wrapping_sub(1) };
            let Some(tab) = self.visited.get(next).cloned() else { return };
            at = next;
            if self.dock.find_tab(&tab).is_some() {
                self.visited_at = at;
                self.show_tab(tab);
                return;
            }
        }
    }

    pub(super) fn tab_closed(&mut self, tab: Tab) {
        if matches!(tab, Tab::Doc(_) | Tab::Asset(_)) {
            self.closed_tabs.retain(|t| *t != tab);
            self.closed_tabs.push(tab);
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
    }

    /// Closes the other files in the group of `tab` (or only the ones after it). Pinned ones stay; a file with unsaved
    /// edits asks as usual.
    pub(super) fn close_others(&mut self, tab: &Tab, after: bool) {
        let Some(at) = self.dock.find_tab(tab) else { return };
        let Ok(leaf) = self.dock.leaf(at.node_path()) else { return };
        let files: Vec<Tab> = leaf
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, other)| if after { *i > at.tab.0 } else { *other != tab })
            .map(|(_, other)| other.clone())
            .filter(|other| !self.is_pinned(other))
            .collect();
        for other in files {
            match other {
                Tab::Doc(path) => self.request_close_doc(path),
                Tab::Asset(path) => self.close_asset(&path),
                _ => {}
            }
        }
    }

    fn pin_key(&self, tab: &Tab) -> Option<String> {
        let (Tab::Doc(path) | Tab::Asset(path)) = tab else { return None };
        Some(path.strip_prefix(&self.project.root).unwrap_or(path).to_string_lossy().replace('\\', "/"))
    }

    fn is_pinned(&self, tab: &Tab) -> bool {
        self.pin_key(tab).is_some_and(|key| self.local.state.pinned_tabs.contains(&key))
    }

    pub(super) fn toggle_pin(&mut self, tab: &Tab) {
        let Some(key) = self.pin_key(tab) else { return };
        let pins = &mut self.local.state.pinned_tabs;
        if pins.contains(&key) {
            pins.retain(|p| *p != key);
        } else {
            pins.push(key);
        }
    }

    /// One panel over the whole window: the one under the pointer, else the current document.
    fn toggle_maximized(&mut self) {
        if self.maximized.take().is_some() {
            return;
        }
        if self.viewport.maximized {
            self.viewport.maximized = false;
            return;
        }
        let tab = self.hovered_tab.clone().or_else(|| self.work_tab().cloned());
        match tab.filter(|tab| tab_visible(&self.dock, tab)) {
            // The game view has its own full size with its own controls.
            Some(Tab::Viewport) => self.viewport.maximized = true,
            Some(tab) => self.maximized = Some(tab),
            None => {}
        }
    }

    // ------------------------------------------------------------------ local marks of the project

    /// Locks, view bookmarks and preview settings of the scene that was just opened.
    pub(super) fn load_marks(&mut self) {
        let Some(doc) = &mut self.scene else { return };
        let marks = self.local.scene(&doc.game_path()).clone();
        doc.locked = marks.locked.iter().filter_map(|id| engine::NodeId::new(id).ok()).filter(|id| doc.object(id).is_some()).collect();
        self.inspector.favorites.clone_from(&self.local.state.favorites);
        self.inspector.folded = self.local.state.folded.iter().cloned().collect();
        self.scene_view.restore_marks(self.local.state.view.clone(), marks.bookmarks);
        self.scene_view.start_view(doc);
    }

    /// Puts what changed this frame into the project's local file.
    pub(super) fn keep_marks(&mut self) {
        self.scene_view.aspect = self.project.manifest.width.max(1) as f32 / self.project.manifest.height.max(1) as f32;
        if let Some(doc) = &self.scene {
            let (view, bookmarks) = self.scene_view.marks();
            let view: &ViewState = view;
            if self.local.state.view != *view {
                self.local.state.view = view.clone();
            }
            if self.local.state.favorites != self.inspector.favorites {
                self.local.state.favorites.clone_from(&self.inspector.favorites);
            }
            if !self.inspector.folded.iter().eq(&self.local.state.folded) {
                self.local.state.folded = self.inspector.folded.iter().cloned().collect();
            }
            let marks = self.local.scene(&doc.game_path());
            if marks.bookmarks != bookmarks {
                marks.bookmarks = bookmarks.to_vec();
            }
            if marks.locked.len() != doc.locked.len() || !marks.locked.iter().all(|id| doc.locked.iter().any(|l| l.as_ref() == *id)) {
                marks.locked = doc.locked.iter().map(ToString::to_string).collect();
                marks.locked.sort();
            }
        }
        // A drag of a slider or of the preview window writes once, when it ends.
        if self.marks_due {
            self.local.save();
        }
    }
}
