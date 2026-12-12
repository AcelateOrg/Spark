//! Modal dialogs and file/path validation helpers for the workspace.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, RichText};

use crate::app::AppAction;
use crate::i18n::{t, tf};
use crate::scene::document::{SceneDocument, is_scene_file};
use crate::settings::Settings;
use crate::theme;

use super::{Action, Dialog, Tab, Workspace, dismissable};

impl Workspace {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context, settings: &mut Settings, actions: &mut Vec<Action>) -> Option<AppAction> {
        let is_file = matches!(self.dialog, Some(Dialog::NewFile { .. }));
        let scene_name = self.scene.as_ref().map(SceneDocument::file_name).unwrap_or_default();
        let dialog = self.dialog.as_mut()?;
        let mut close = false;
        let mut result = None;
        let focus = std::mem::take(&mut self.focus_dialog);
        let modal = egui::Modal::new(egui::Id::new("workspace-dialog")).show(ctx, |ui| {
            let width = match dialog {
                Dialog::Settings(_) | Dialog::ProjectSettings(_) => (ctx.content_rect().width() - 56.0).clamp(210.0, 620.0),
                Dialog::Courier { .. } => (ctx.content_rect().width() - 48.0).clamp(180.0, 400.0),
                Dialog::ExportPlan(_) => (ctx.content_rect().width() - 48.0).clamp(180.0, 540.0),
                _ => 440.0,
            };
            ui.set_width(width);
            match dialog {
                Dialog::ExportPlan(preview) => {
                    ui.heading(t("export.title"));
                    ui.add(egui::Label::new(RichText::new(&self.project.title).strong()).truncate())
                        .on_hover_text(self.project.root.display().to_string());
                    close = preview.ui(ui, &self.clock, &self.project.root, actions);
                }
                Dialog::Courier { preview } => {
                    ui.heading(t("courier.title"));
                    ui.add(egui::Label::new(RichText::new(&self.project.title).strong()).truncate())
                        .on_hover_text(self.project.root.display().to_string());
                    ui.add_space(6.0);
                    match preview {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(t("courier.checking"));
                            });
                            close = ui.button(t("common.cancel")).clicked();
                        }
                        Some(Err(error)) => {
                            ui.label(t("courier.unavailable"));
                            egui::ScrollArea::vertical().max_height(ctx.content_rect().height() * 0.35).show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(error.as_str()).color(theme::ERROR)).wrap().selectable(true));
                            });
                            close = ui.button(t("dialog.done")).clicked();
                        }
                        Some(Ok(files)) => {
                            ui.label(t("courier.contents"));
                            ui.add_space(4.0);
                            for path in files {
                                ui.add(egui::Label::new(RichText::new(path.as_str()).monospace()).wrap().selectable(true));
                            }
                            ui.add_space(4.0);
                            ui.label(t("courier.no_overwrite"));
                            ui.add_space(8.0);
                            let (ok, cancel) = buttons(ui, t("courier.add"));
                            if ok && !cancel {
                                // Keep the preview until dispatch. Escape or dismissal wins over approval.
                                actions.push(Action::ConfirmCourier(self.project.root.clone()));
                            }
                            close = cancel;
                        }
                    }
                }
                Dialog::ImportAssets(batch) => {
                    let running = batch.running();
                    close = batch.ui(ui, &self.docs, self.game.write_blocker(), actions);
                    if running && close {
                        self.explorer.invalidate();
                        self.explorer.focus_files();
                    }
                }
                Dialog::NewFile { dir, name, error } | Dialog::NewFolder { dir, name, error } => {
                    ui.heading(if is_file { t("dialog.new_file") } else { t("dialog.new_folder") });
                    let rel = dir.strip_prefix(&self.project.root).unwrap_or(dir);
                    ui.label(
                        RichText::new(tf("dialog.in_folder", &[("path", &format!("/{}", rel.display()))])).small().color(theme::TEXT_DIM),
                    );
                    ui.add_space(6.0);
                    let r = name_field(ui, name, focus, is_file);
                    if let Some(e) = error {
                        ui.colored_label(theme::ERROR, e.as_str());
                    }
                    ui.add_space(8.0);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let (ok, cancel) = buttons(ui, t("dialog.create"));
                    if ok || enter {
                        let target = dir.join(name.trim());
                        match create_entry(&self.project.root, &target, name.trim(), is_file) {
                            Ok(()) => {
                                self.explorer.invalidate();
                                self.explorer.locate(&target);
                                actions.push(Action::ShowTab(Tab::Explorer));
                                if is_file && super::explorer::is_text_file(&target) {
                                    actions.push(Action::OpenFile(target));
                                } else {
                                    self.explorer.focus_files();
                                }
                                close = true;
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                    close |= cancel;
                }
                Dialog::Rename { path, name, error } => {
                    ui.heading(t("dialog.rename"));
                    let rel = path.strip_prefix(&self.project.root).unwrap_or(path);
                    ui.add(egui::Label::new(RichText::new(rel.display().to_string()).small().color(theme::TEXT_DIM)).truncate());
                    ui.add_space(6.0);
                    let r = name_field(ui, name, focus, focus && path.is_file());
                    if let Some(e) = error {
                        ui.colored_label(theme::ERROR, e.as_str());
                    }
                    ui.add_space(8.0);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let (ok, cancel) = buttons(ui, t("dialog.rename_ok"));
                    if ok || enter {
                        let target = path.with_file_name(name.trim());
                        if !valid_file_name(name.trim()) {
                            *error = Some(t("dialog.bad_name").into());
                        } else if target == *path {
                            close = true;
                        } else if name_taken(path, &target)
                            // A removed file can still be open. Do not rename another document over its buffer.
                            || self.docs.iter().any(|doc| doc.path.starts_with(&target))
                            || self.scene.as_ref().is_some_and(|doc| doc.path().starts_with(&target))
                        {
                            *error = Some(tf("dialog.exists", &[("name", &name.trim())]));
                        } else {
                            let root = &self.project.root;
                            let rename = (|| {
                                let old = path.strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/"));
                                if let Some(old) = old.filter(|old| path.is_file() && spark_project::assets::kind_of(old).is_some()) {
                                    let new = target.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                                    let preview = spark_project::assets::rename(root, &old, &new, true)?;
                                    for (file, _, _, _) in &preview.edits {
                                        let full = root.join(file);
                                        let changed = self.docs.get(&full).is_some_and(|doc| doc.requires_review())
                                            || self
                                                .scene
                                                .as_ref()
                                                .is_some_and(|doc| doc.path() == full && (doc.is_dirty() || doc.conflict));
                                        if changed {
                                            return Err(tf("intake.dirty", &[("name", file)]));
                                        }
                                    }
                                    spark_project::assets::rename(root, &old, &new, false)?;
                                } else {
                                    rename_plain(path, &target)?;
                                }
                                Ok(())
                            })();
                            match rename {
                                Ok(()) => {
                                    self.docs.rename(path, &target);
                                    self.assets.rename(path, &target);
                                    if let Some(doc) = &mut self.scene {
                                        let new = moved(doc.path(), path, &target);
                                        doc.set_path(&new);
                                    }
                                    for (_, tab) in self.dock.iter_all_tabs_mut() {
                                        if let Tab::Doc(p) | Tab::Asset(p) = tab {
                                            *p = moved(p, path, &target);
                                        }
                                    }
                                    if let Some(a) = &mut self.active_doc {
                                        *a = moved(a, path, &target);
                                    }
                                    if let Some(Tab::Doc(p) | Tab::Asset(p)) = &mut self.before_play {
                                        *p = moved(p, path, &target);
                                    }
                                    self.explorer.invalidate();
                                    self.explorer.locate(&target);
                                    self.explorer.focus_files();
                                    close = true;
                                }
                                Err(e) => *error = Some(e),
                            }
                        }
                    }
                    close |= cancel;
                }
                Dialog::Delete { path } => {
                    ui.heading(t("dialog.delete"));
                    let rel = path.strip_prefix(&self.project.root).unwrap_or(path);
                    ui.label(tf("dialog.delete_body", &[("name", &rel.display())]));
                    ui.add_space(8.0);
                    let (ok, cancel) = buttons(ui, t("dialog.delete_ok"));
                    if ok && !cancel {
                        actions.push(Action::MoveToTrash(path.clone()));
                        close = true;
                    }
                    close |= cancel;
                }
                Dialog::CloseUnsaved { path } => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.heading(t("dialog.unsaved_title"));
                    ui.label(tf("dialog.unsaved_body", &[("name", &name)]));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(t("dialog.save"))).clicked() {
                            actions.push(Action::SaveAndClose(path.clone()));
                            close = true;
                        }
                        if ui.button(t("dialog.discard")).clicked() {
                            actions.push(Action::ForceClose(path.clone()));
                            close = true;
                        }
                        if ui.button(t("common.cancel")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::CloseProject => {
                    ui.heading(t("app.unsaved_title"));
                    ui.label(t("dialog.close_project_body"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(t("dialog.save_all"))).clicked() {
                            actions.push(Action::SaveAllAndCloseProject);
                            close = true;
                        }
                        if ui.button(t("dialog.discard")).clicked() {
                            actions.push(Action::DiscardAndCloseProject);
                            close = true;
                        }
                        if ui.button(t("common.cancel")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::NewScene { dir, name, error } => {
                    ui.heading(t("scene.new"));
                    let rel = dir.strip_prefix(&self.project.root).unwrap_or(dir);
                    ui.label(
                        RichText::new(tf("dialog.in_folder", &[("path", &format!("/{}", rel.display()))])).small().color(theme::TEXT_DIM),
                    );
                    ui.add_space(6.0);
                    let r = name_field(ui, name, focus, true);
                    if let Some(e) = error {
                        ui.colored_label(theme::ERROR, e.as_str());
                    }
                    ui.add_space(8.0);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let (ok, cancel) = buttons(ui, t("dialog.create"));
                    if ok || enter {
                        let mut file = name.trim().to_string();
                        if !file.ends_with(".scene") && !file.ends_with(".prefab") {
                            file.push_str(".scene");
                        }
                        let target = dir.join(&file);
                        if matches!(file.as_str(), ".scene" | ".prefab") || !valid_file_name(&file) {
                            *error = Some(t("dialog.bad_name").into());
                        } else if target.exists() {
                            *error = Some(tf("dialog.exists", &[("name", &file)]));
                        } else {
                            let mut doc = SceneDocument::new_scene(&self.project.root, &target);
                            match doc.save() {
                                Ok(()) => {
                                    self.explorer.invalidate();
                                    self.explorer.locate(&target);
                                    actions.push(Action::OpenFile(target));
                                    close = true;
                                }
                                Err(e) => *error = Some(e),
                            }
                        }
                    }
                    close |= cancel;
                }
                Dialog::MakePrefab { node, path, error } => {
                    ui.heading(t("dialog.make_prefab"));
                    ui.label(RichText::new(t("dialog.make_prefab_body")).small().color(theme::TEXT_DIM));
                    ui.add_space(6.0);
                    let r = ui.add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY));
                    if focus {
                        r.request_focus();
                    }
                    if let Some(e) = error {
                        ui.colored_label(theme::ERROR, e.as_str());
                    }
                    ui.add_space(8.0);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let (ok, cancel) = buttons(ui, t("dialog.create"));
                    if ok || enter {
                        match prefab_game_path(&self.project.root, path.as_str()) {
                            Ok(game_path) => {
                                actions.push(Action::CreatePrefab(node.clone(), game_path));
                                close = true;
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                    close |= cancel;
                }
                Dialog::SwitchScene { path } => {
                    ui.heading(t("dialog.unsaved_title"));
                    ui.label(tf("dialog.unsaved_body", &[("name", &scene_name)]));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(t("dialog.save"))).clicked() {
                            actions.push(Action::SaveAndOpenScene(path.clone()));
                            close = true;
                        }
                        if ui.button(t("dialog.discard")).clicked() {
                            actions.push(Action::ForceOpenScene(path.clone()));
                            close = true;
                        }
                        if ui.button(t("common.cancel")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::SceneDraft { draft } => {
                    ui.heading(tf("draft.scene_title", &[("name", &scene_name)]));
                    ui.label(t("draft.found"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(t("draft.restore"))).clicked() {
                            actions.push(Action::RestoreSceneDraft(draft.clone()));
                            close = true;
                        }
                        if ui.button(t("draft.discard")).clicked() {
                            actions.push(Action::DiscardSceneDraft(draft.clone()));
                            close = true;
                        }
                    });
                }
                Dialog::SceneConflict => {
                    ui.heading(tf("scene.conflict_title", &[("name", &scene_name)]));
                    ui.label(t("editor.conflict"));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(t("editor.reload_disk")).clicked() {
                            actions.push(Action::SceneReload);
                            close = true;
                        }
                        if ui.button(t("editor.keep_mine")).clicked() {
                            actions.push(Action::SceneKeepMine);
                            close = true;
                        }
                        if ui.button(t("common.cancel")).clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Settings(form) => {
                    let decision = form.ui(ui, settings);
                    if decision == crate::welcome::Decision::Applied {
                        result = Some(AppAction::SettingsChanged);
                    }
                    close = decision != crate::welcome::Decision::Editing;
                }
                Dialog::ProjectSettings(form) => {
                    close = form.ui(ui, &self.project, self.game.write_blocker(), actions);
                }
            }
        });
        if (modal.should_close() && self.dialog.as_ref().is_none_or(dismissable)) || close {
            self.dialog = None;
        }
        result
    }

    pub(super) fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.focus_dialog = true;
    }

    // ------------------------------------------------------------------ actions
}

/// F2 selects the stem only. egui cursor offsets are characters, not UTF-8 bytes.
fn name_field(ui: &mut egui::Ui, name: &mut String, focus: bool, keep_extension: bool) -> egui::Response {
    let mut field = egui::TextEdit::singleline(name).desired_width(f32::INFINITY).show(ui);
    if focus {
        let selection = if keep_extension {
            Path::new(name.as_str()).file_stem().and_then(|s| s.to_str()).unwrap_or(name.as_str())
        } else {
            name.as_str()
        };
        let start = egui::text::CCursor::new(0);
        let end = egui::text::CCursor::new(selection.chars().count());
        field.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(start, end)));
        field.state.store(ui.ctx(), field.response.id);
        field.response.request_focus();
    }
    field.response.response
}

/// OK / Cancel row.
pub(super) fn buttons(ui: &mut egui::Ui, ok: &str) -> (bool, bool) {
    let mut out = (false, false);
    ui.horizontal(|ui| {
        out.0 = ui.add(theme::primary_button(ok)).clicked();
        out.1 = ui.button(t("common.cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape));
    });
    out
}

pub(super) fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        // Windows may strip trailing dots and spaces, turning `level.scene.` into `level.scene`.
        && !(cfg!(windows) && name.ends_with(['.', ' ']))
        && !engine::file_tx::is_guard_name(name)
        && !name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
}

/// A typed prefab path -> the game path written into the scene. Only a relative `.prefab` path inside the project is
/// accepted; the file must not exist yet.
pub(super) fn prefab_game_path(root: &Path, typed: &str) -> Result<String, String> {
    let path = typed.trim().replace('\\', "/");
    let mut parts = path.split('/');
    let file = parts.next_back().unwrap_or_default();
    let ok_folder = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !engine::file_tx::is_guard_name(part)
            && !part.chars().any(|c| matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    };
    if !path.ends_with(".prefab")
        || file == ".prefab"
        || file.ends_with(['.', ' '])
        || !file.chars().all(|c| !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
    {
        return Err(t("dialog.prefab_name").into());
    }
    if !parts.all(ok_folder) || engine::file_tx::is_guard_name(file) {
        return Err(t("dialog.bad_name").into());
    }
    if root.join(&path).exists() {
        return Err(tf("dialog.exists", &[("name", &path)]));
    }
    Ok(path)
}

pub(super) fn create_entry(root: &Path, target: &Path, name: &str, file: bool) -> Result<(), String> {
    if !valid_file_name(name) {
        return Err(t("dialog.bad_name").into());
    }
    if target.exists() {
        return Err(tf("dialog.exists", &[("name", &name)]));
    }
    if file {
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        if is_scene_file(target) {
            // New File and New Scene must produce the same reopenable scene or rooted prefab.
            SceneDocument::new_scene(root, target).save()
        } else {
            std::fs::OpenOptions::new().write(true).create_new(true).open(target).map(|_| ()).map_err(|e| e.to_string())
        }
    } else {
        std::fs::create_dir_all(target).map_err(|e| e.to_string())
    }
}

/// A plain file can be renamed into a scene. Recheck the destination under the same lock as scene saves.
pub(super) fn rename_plain(from: &Path, target: &Path) -> Result<(), String> {
    let dir = target.parent().ok_or("rename target has no parent")?;
    let _guard = engine::file_tx::DirectoryGuard::acquire(dir).map_err(|e| e.to_string())?;
    if name_taken(from, target) {
        return Err(format!("'{}' already exists or is inaccessible", target.display()));
    }
    std::fs::rename(from, target).map_err(|error| error.to_string())
}

/// Whether renaming `from` to `target` would replace another entry. A case-only rename may name the same entry twice.
pub(super) fn name_taken(from: &Path, target: &Path) -> bool {
    match std::fs::symlink_metadata(target) {
        Ok(meta) if !meta.is_symlink() => match (std::fs::canonicalize(from), std::fs::canonicalize(target)) {
            (Ok(a), Ok(b)) => a != b,
            _ => true,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        _ => true, // includes dangling links and destinations we cannot inspect
    }
}

/// `p` after `from` was renamed to `to` (unchanged when `p` is not inside `from`).
pub(super) fn moved(p: &Path, from: &Path, to: &Path) -> PathBuf {
    match p.strip_prefix(from) {
        Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
        Ok(rest) => to.join(rest),
        Err(_) => p.to_path_buf(),
    }
}
