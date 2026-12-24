//! Modal dialogs and file/path validation helpers for the workspace.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, RichText};

use crate::app::AppAction;
use crate::i18n::{t, tf};
use crate::scene::document::{SceneDocument, is_scene_file};
use crate::settings::Settings;
use crate::theme::dialog::{self, Actions, Choice, Sheet};
use crate::theme::{self, icon};

use super::{Action, Dialog, Tab, Workspace, dismissable};

/// A read-only disk snapshot for the confirmation sheet. Actual file renames still
/// use the asset transaction and its own conflict checks immediately before writing.
type ReferenceRows = Result<Vec<(String, u32, String)>, String>;
pub(super) struct Impact {
    worker: Option<std::thread::JoinHandle<ReferenceRows>>,
    rows: ReferenceRows,
    folder: bool,
}
impl Impact {
    pub(super) fn start(root: &Path, path: &Path) -> Self {
        let folder = path.is_dir();
        let relative = path.strip_prefix(root).unwrap_or(path).to_owned();
        let root = root.to_owned();
        let worker = std::thread::Builder::new()
            .name("spark-reference-preview".into())
            .spawn(move || spark_project::assets::validate::incoming_references(&root, &relative))
            .ok();
        Self { worker, rows: Err(t("studio.unreadable").into()), folder }
    }
    fn show(&mut self, ui: &mut egui::Ui, deleting: bool, actions: &mut Vec<Action>) -> bool {
        if self.worker.as_ref().is_some_and(|job| !job.is_finished()) {
            ui.weak(t("studio.scan"));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            return false;
        }
        if let Some(job) = self.worker.take() {
            self.rows = job.join().unwrap_or_else(|_| Err(t("studio.unreadable").into()));
        }
        let height = (ui.available_height() * 0.33).clamp(36., 155.);
        egui::ScrollArea::vertical().id_salt("asset-references").max_height(height).min_scrolled_height(20.).show(ui, |ui| {
            if !deleting && self.folder {
                ui.colored_label(theme::WARN, t("studio.folder_warning"));
            }
            match &self.rows {
                Err(message) => {
                    ui.colored_label(theme::WARN, message);
                }
                Ok(rows) => {
                    ui.strong(format!("{} · {}", t("studio.asset_refs"), rows.len()));
                    if deleting && !rows.is_empty() {
                        ui.colored_label(theme::WARN, t("studio.ref_warning"));
                    }
                    for (file, line, target) in rows {
                        if ui.link(format!("{file}:{line}")).clicked() {
                            actions.push(Action::OpenAt(file.into(), *line));
                        }
                        ui.add(egui::Label::new(format!("{}  {target}", icon::ARROW_RIGHT)).wrap().selectable(true));
                    }
                }
            }
            ui.weak(t("studio.incomplete"));
        });
        true
    }
}

fn sheet(dialog: &Dialog, project: &str, root: &Path, scene: &str) -> Sheet {
    let relative = |path: &Path| path.strip_prefix(root).unwrap_or(path).display().to_string();
    let folder = |dir: &Path| tf("dialog.in_folder", &[("path", &format!("/{}", relative(dir)))]);
    let changes = |title: &str| Sheet::new(icon::WARN, title, 480.0).warning();
    match dialog {
        Dialog::Collab(question) => question.sheet().context(project),
        Dialog::Launch(review) => Sheet::new(icon::RUN, review.title(), 480.).context(project),
        Dialog::TerrainBrush(brush) => Sheet::new(icon::TERRAIN, t("heightmap.title"), 696.0)
            .context(brush.source().map_or_else(|| t("terrain_slot.flat").to_owned(), relative)),
        Dialog::Extensions(_) => Sheet::new(icon::COMPONENT, t("extensions.ask"), 520.).context(project),
        Dialog::ExportPlan(_) => Sheet::new(icon::BUILD, t("export.title"), 600.0).context(project),
        Dialog::Transfer(job) => Sheet::new(icon::FOLDER_OPEN, job.title(), 560.0).context(project),
        Dialog::NewScript { dir, .. } => Sheet::new(icon::SCRIPT, t("dialog.new_script"), 448.0).context(folder(dir)),
        Dialog::ReplaceScript { .. } => Sheet::new(icon::SCRIPT, t("dialog.replace_script"), 480.0).warning().context(scene),
        Dialog::DeleteMany { .. } => Sheet::new(icon::TRASH, t("dialog.delete"), 480.0).warning().context(project),
        Dialog::ImportAssets(_) => Sheet::new(icon::FOLDER_OPEN, t("intake.title"), 584.0).context(project),
        Dialog::NewMap(form) => Sheet::new(icon::GRID, t("tile_shapes.title"), 560.0).context(folder(form.dir())),
        Dialog::NewFile { dir, .. } => Sheet::new(icon::FILE_PLUS, t("dialog.new_file"), 448.0).context(folder(dir)),
        Dialog::NewFolder { dir, .. } => Sheet::new(icon::FOLDER_PLUS, t("dialog.new_folder"), 448.0).context(folder(dir)),
        Dialog::NewScene { dir, .. } => Sheet::new(icon::SCENE, t("scene.new"), 448.0).context(folder(dir)),
        Dialog::Rename { path, .. } => Sheet::new(icon::FILE, t("dialog.rename"), 448.0).context(relative(path)),
        Dialog::Delete { .. } => Sheet::new(icon::TRASH, t("dialog.delete"), 480.0).warning().context(project),
        Dialog::CloseUnsaved { path } => changes(t("dialog.unsaved_title")).context(relative(path)),
        Dialog::SwitchScene { .. } => changes(t("dialog.unsaved_title")).context(project),
        Dialog::CloseProject => changes(t("app.unsaved_title")).context(project),
        Dialog::MakePrefab { .. } => Sheet::new(icon::PREFAB, t("dialog.make_prefab"), 480.0).context(scene),
        Dialog::SceneDraft { .. } => changes(&tf("draft.scene_title", &[("name", &scene)])).context(project),
        Dialog::SceneConflict => changes(&tf("scene.conflict_title", &[("name", &scene)])).context(project),
        Dialog::Layouts(form) => form.sheet(),
        Dialog::Settings(_) => Sheet::new(icon::SETTINGS, t("preferences.title"), 620.0),
        Dialog::ProjectSettings(_) => Sheet::new(icon::SETTINGS, t("project_options.title"), 620.0).context(project),
    }
    .mandatory(!dismissable(dialog))
}

fn name_form(ui: &mut egui::Ui, name: &mut String, error: Option<&str>, focus: bool, keep_extension: bool, action: &str) -> Choice {
    let enter = dialog::body(ui, 190.0, |ui| {
        let label = ui.label(t("welcome.name"));
        let field = name_field(ui, name, focus, keep_extension).labelled_by(label.id);
        if let Some(message) = error {
            ui.add(egui::Label::new(RichText::new(message).color(theme::ERROR)).wrap());
        }
        field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    });
    let enabled = !name.trim().is_empty();
    match Actions::new(action).enabled(enabled).show(ui) {
        Choice::None if enabled && enter => Choice::Primary,
        choice => choice,
    }
}

// One event translates into at most one action. No Enter-to-discard shortcut.
fn decide(
    ui: &mut egui::Ui,
    message: &str,
    buttons: Actions<'_>,
    actions: &mut Vec<Action>,
    primary: impl FnOnce() -> Action,
    other: impl FnOnce() -> Action,
) -> bool {
    dialog::body(ui, 220.0, |ui| {
        ui.add(egui::Label::new(message).wrap());
    });
    match buttons.show(ui) {
        Choice::Primary => actions.push(primary()),
        Choice::Secondary => actions.push(other()),
        Choice::Cancel => {}
        Choice::None => return false,
    }
    true
}
impl Workspace {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context, settings: &mut Settings, actions: &mut Vec<Action>) -> Option<AppAction> {
        let is_file = matches!(self.dialog, Some(Dialog::NewFile { .. }));
        let scene_name = self.scene.as_ref().map(SceneDocument::file_name).unwrap_or_default();
        let closing = matches!(self.dialog, Some(Dialog::CloseProject))
            .then(|| format!("{}\n\n{}", t("dialog.close_project_body"), self.pending_summary().join("\n")));
        let layout = if matches!(self.dialog, Some(Dialog::Layouts(_))) { self.layout_snapshot() } else { None };
        let dialog = self.dialog.as_mut()?;
        let mut close = false;
        let mut result = None;
        let mut relocated: Vec<(PathBuf, PathBuf)> = Vec::new();
        let focus = std::mem::take(&mut self.focus_dialog);
        let id = egui::Id::new(("workspace-dialog", std::mem::discriminant(&*dialog)));
        let modal = sheet(dialog, &self.project.title, &self.project.root, &scene_name).show(ctx, id, |ui| {
            match dialog {
                Dialog::Collab(question) => {
                    if let Some(answer) = question.ui(ui) {
                        actions.push(Action::Collab(crate::collab::Deed::Answer(answer)));
                        close = true;
                    }
                }
                Dialog::Launch(review) => close = review.ui(ui, &self.project.root, actions),
                Dialog::TerrainBrush(brush) => {
                    let saved = brush.saved();
                    let scene = self.scene.as_mut().map(|doc| (&self.inspector, doc));
                    close = brush.ui(ui, &self.project.root, &self.docs, self.game.write_blocker(), actions, scene);
                    if !saved && brush.saved() {
                        self.explorer.invalidate();
                    }
                }
                Dialog::Extensions(files) => {
                    let text = format!("{}\n\n{}", t("extensions.ask_body"), files.join("\n"));
                    let buttons = Actions::new(t("extensions.enable")).discard(t("extensions.not_now"));
                    let no = || Action::TrustExtensions(false);
                    close = decide(ui, &text, buttons, actions, || Action::TrustExtensions(true), no);
                }
                Dialog::NewMap(form) => {
                    if let Some(made) = form.ui(ui, &self.project.root) {
                        if let Some(path) = made {
                            self.explorer.invalidate();
                            self.explorer.locate(&path);
                            actions.push(Action::OpenFile(path));
                        }
                        close = true;
                    }
                }
                Dialog::ExportPlan(preview) => {
                    close = preview.ui(ui, &self.clock, &self.project.root, actions);
                }
                Dialog::ImportAssets(batch) => {
                    let running = batch.running();
                    close = batch.ui(ui, &self.docs, self.game.write_blocker(), actions);
                    if running && !batch.running() {
                        self.explorer.invalidate();
                        self.explorer.focus_files();
                    }
                }
                Dialog::Transfer(job) => {
                    let scene = self.scene.as_ref().map(|doc| (doc.path(), doc.is_dirty() || doc.conflict));
                    close = job.ui(ui, &self.docs, scene, self.game.write_blocker(), actions);
                    relocated = job.take_moved();
                    if close {
                        self.explorer.invalidate();
                    }
                }
                Dialog::NewScript { dir, name, error } => {
                    let choice = name_form(ui, name, error.as_deref(), focus, true, t("dialog.create"));
                    if choice == Choice::Primary {
                        match super::transfer::create_script(dir, name) {
                            Ok(path) => {
                                self.explorer.invalidate();
                                self.explorer.locate(&path);
                                actions.push(Action::OpenFile(path));
                                close = true;
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                    close |= choice == Choice::Cancel;
                }
                Dialog::ReplaceScript { nodes, path } => {
                    let current = self
                        .scene
                        .as_ref()
                        .and_then(|doc| nodes.iter().find_map(|id| doc.world.scene[doc.object(id)?].script().map(|s| s.path.clone())));
                    let current = current.unwrap_or_default();
                    dialog::body(ui, 200.0, |ui| {
                        let text = tf("dialog.replace_script_body", &[("old", &current), ("new", path), ("n", &nodes.len())]);
                        ui.add(egui::Label::new(text).wrap());
                    });
                    let choice = Actions::new(t("dialog.replace")).show(ui);
                    if choice == Choice::Primary {
                        actions.push(Action::ReplaceScript(nodes.clone(), path.clone()));
                    }
                    close = choice != Choice::None;
                }
                Dialog::DeleteMany { files } => {
                    dialog::body(ui, 300.0, |ui| {
                        ui.add(egui::Label::new(tf("dialog.delete_many", &[("n", &files.len())])).wrap());
                        for path in files.iter() {
                            let name = path.strip_prefix(&self.project.root).unwrap_or(path).display().to_string();
                            ui.add(egui::Label::new(name).truncate());
                        }
                        ui.colored_label(theme::WARN, t("dialog.delete_many_refs"));
                    });
                    let choice = Actions::new(t("dialog.delete_ok")).destructive().show(ui);
                    if choice == Choice::Primary {
                        actions.extend(files.iter().cloned().map(Action::MoveToTrash));
                    }
                    close = choice != Choice::None;
                }
                Dialog::NewFile { dir, name, error } | Dialog::NewFolder { dir, name, error } => {
                    let choice = name_form(ui, name, error.as_deref(), focus, is_file, t("dialog.create"));
                    if choice == Choice::Primary {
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
                    close |= choice == Choice::Cancel;
                }
                Dialog::Rename { path, name, error, impact } => {
                    let before = actions.len();
                    let ready = impact.show(ui, false, actions);
                    close |= actions.len() != before;
                    if valid_file_name(name.trim()) {
                        let target = path.with_file_name(name.trim());
                        let rel = target.strip_prefix(&self.project.root).unwrap_or(&target);
                        ui.add(egui::Label::new(format!("{}  {}", icon::ARROW_RIGHT, rel.display())).wrap().selectable(true));
                    }
                    let choice = name_form(ui, name, error.as_deref(), focus, focus && path.is_file(), t("dialog.rename_ok"));
                    if ready && !close && choice == Choice::Primary {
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
                                // The disk scan cannot account for drafts inside a moved folder
                                // or unsaved edits to a file referencing one of its contents.
                                if let Some(doc) = self.docs.iter().find(|doc| doc.requires_review() && doc.path.starts_with(&*path)) {
                                    return Err(tf("intake.dirty", &[("name", &doc.path.display())]));
                                }
                                if let Some(scene) = self.scene.as_ref()
                                    && scene.path().starts_with(&*path)
                                    && (scene.is_dirty() || scene.conflict || self.inspector.editing() || self.hierarchy.editing())
                                {
                                    return Err(tf("intake.dirty", &[("name", &scene.path().display())]));
                                }
                                if impact.folder
                                    && let Ok(rows) = &impact.rows
                                {
                                    for (file, _, _) in rows {
                                        let full = root.join(file);
                                        if self.docs.get(&full).is_some_and(|doc| doc.requires_review())
                                            || self.scene.as_ref().is_some_and(|doc| doc.path() == full && (doc.is_dirty() || doc.conflict))
                                        {
                                            return Err(tf("intake.dirty", &[("name", file)]));
                                        }
                                    }
                                }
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
                                    relocated.push((path.clone(), target.clone()));
                                    self.explorer.invalidate();
                                    self.explorer.locate(&target);
                                    self.explorer.focus_files();
                                    close = true;
                                }
                                Err(e) => *error = Some(e),
                            }
                        }
                    }
                    close |= choice == Choice::Cancel;
                }
                Dialog::Delete { path, impact } => {
                    let before = actions.len();
                    let ready = impact.show(ui, true, actions);
                    let navigating = actions.len() != before;
                    let rel = path.strip_prefix(&self.project.root).unwrap_or(path);
                    dialog::body(ui, 240.0, |ui| {
                        ui.add(egui::Label::new(tf("dialog.delete_body", &[("name", &rel.display())])).wrap().selectable(true));
                    });
                    let choice = Actions::new(t("dialog.delete_ok")).enabled(ready && !navigating).destructive().show(ui);
                    if choice == Choice::Primary {
                        actions.push(Action::MoveToTrash(path.clone()));
                    }
                    close = navigating || choice != Choice::None;
                }
                Dialog::CloseUnsaved { path } => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    close = decide(
                        ui,
                        &tf("dialog.unsaved_body", &[("name", &name)]),
                        Actions::new(t("dialog.save")).discard(t("dialog.discard")),
                        actions,
                        || Action::SaveAndClose(path.clone()),
                        || Action::ForceClose(path.clone()),
                    );
                }
                Dialog::CloseProject => {
                    close = decide(
                        ui,
                        closing.as_deref().unwrap_or_default(),
                        Actions::new(t("dialog.save_all")).discard(t("dialog.discard")),
                        actions,
                        || Action::SaveAllAndCloseProject,
                        || Action::DiscardAndCloseProject,
                    );
                }
                Dialog::NewScene { dir, name, error } => {
                    let choice = name_form(ui, name, error.as_deref(), focus, true, t("dialog.create"));
                    if choice == Choice::Primary {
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
                    close |= choice == Choice::Cancel;
                }
                Dialog::MakePrefab { node, path, error } => {
                    let enter = dialog::body(ui, 216.0, |ui| {
                        let label = ui.add(egui::Label::new(t("dialog.make_prefab_body")).wrap());
                        let r = ui.add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY)).labelled_by(label.id);
                        if focus {
                            r.request_focus();
                        }
                        if let Some(e) = error {
                            ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::ERROR)).wrap());
                        }
                        r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                    });
                    let enabled = !path.trim().is_empty();
                    let choice = Actions::new(t("dialog.create")).enabled(enabled).show(ui);
                    if enabled && (choice == Choice::Primary || (enter && choice == Choice::None)) {
                        match prefab_game_path(&self.project.root, path.as_str()) {
                            Ok(game_path) => {
                                actions.push(Action::CreatePrefab(node.clone(), game_path));
                                close = true;
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                    close |= choice == Choice::Cancel;
                }
                Dialog::SwitchScene { path } => {
                    close = decide(
                        ui,
                        &tf("dialog.unsaved_body", &[("name", &scene_name)]),
                        Actions::new(t("dialog.save")).discard(t("dialog.discard")),
                        actions,
                        || Action::SaveAndOpenScene(path.clone()),
                        || Action::ForceOpenScene(path.clone()),
                    );
                }
                Dialog::SceneDraft { draft } => {
                    close = decide(
                        ui,
                        t("draft.found"),
                        Actions::new(t("draft.restore")).discard(t("draft.discard")).required(),
                        actions,
                        || Action::RestoreSceneDraft(draft.clone()),
                        || Action::DiscardSceneDraft(draft.clone()),
                    );
                }
                Dialog::SceneConflict => {
                    close = decide(
                        ui,
                        t("editor.conflict"),
                        Actions::new(t("editor.keep_mine")).discard(t("editor.reload_disk")),
                        actions,
                        || Action::SceneKeepMine,
                        || Action::SceneReload,
                    );
                }
                Dialog::Layouts(form) => close = form.ui(ui, settings, actions, layout.as_ref()),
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
        for (from, to) in relocated {
            self.relocated(&from, &to);
        }
        if (modal.is_none() && self.dialog.as_ref().is_none_or(dismissable)) || close {
            self.dialog = None;
        }
        result
    }

    /// Open tabs, the scene and what is remembered about files follow a file or folder that moved.
    pub(super) fn relocated(&mut self, from: &Path, to: &Path) {
        self.docs.rename(from, to);
        self.debugger.renamed(&self.project.root, from, to);
        self.assets.rename(from, to);
        if let Some(doc) = &mut self.scene {
            let new = moved(doc.path(), from, to);
            doc.set_path(&new);
        }
        for (_, tab) in self.dock.iter_all_tabs_mut() {
            if let Tab::Doc(p) | Tab::Asset(p) = tab {
                *p = moved(p, from, to);
            }
        }
        if let Some(a) = &mut self.active_doc {
            *a = moved(a, from, to);
        }
        for tab in self.before_play.iter_mut().chain(&mut self.recent_work).chain(&mut self.visited).chain(&mut self.closed_tabs) {
            if let Tab::Doc(p) | Tab::Asset(p) = tab {
                *p = moved(p, from, to);
            }
        }
        let root = &self.project.root;
        let key = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        let scenes = std::mem::take(&mut self.local.state.scenes);
        self.local.state.scenes = scenes.into_iter().map(|(name, marks)| (key(&moved(&root.join(name), from, to)), marks)).collect();
        for pin in &mut self.local.state.pinned_tabs {
            *pin = key(&moved(&root.join(&*pin), from, to));
        }
        self.explorer.invalidate();
    }

    pub(super) fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.focus_dialog = true;
    }

    // ------------------------------------------------------------------ actions
}

/// F2 selects the stem only. egui cursor offsets are characters, not UTF-8 bytes.
pub(super) fn name_field(ui: &mut egui::Ui, name: &mut String, focus: bool, keep_extension: bool) -> egui::Response {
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
            let start = super::file_view::empty(target);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)
                .and_then(|mut file| std::io::Write::write_all(&mut file, start.as_bytes()))
                .map_err(|e| e.to_string())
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
