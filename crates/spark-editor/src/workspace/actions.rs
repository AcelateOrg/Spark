//! Workspace command dispatch, document/tab lifecycle, and project run/check triggers.

use std::path::{Path, PathBuf};

use spark_devtools::debug::DebugCommand;
use spark_project::import_profile;

use crate::app::AppAction;
use crate::drafts::SceneDraftKind;
use crate::i18n::{t, tf};
use crate::process::{self, JobKind, Level, editor_line};
use crate::scene::document::{SceneDocument, is_scene_file};
use crate::settings::Settings;
use crate::toasts::Toasts;

use super::assets;
use super::documents::Document;
use super::explorer;
use super::palette;
use super::viewer::ActionKind;
use super::{Action, Dialog, ImportPin, Tab, Workspace, default_layout, tab_visible};

impl Workspace {
    pub(super) fn handle(&mut self, action: Action, settings: &mut Settings, toasts: &mut Toasts) -> Option<AppAction> {
        let action = match action {
            Action::Restart if self.viewport.play_active() => Action::ReloadViewport,
            other => other,
        };
        let (action, save_before_run) = self.review_launch(action, settings.save_before_run)?;
        if self.scene.is_some()
            && !self.scene_commands()
            && matches!(
                &action,
                Action::AddComponent
                    | Action::SceneCreate(_)
                    | Action::SceneUndo
                    | Action::SceneRedo
                    | Action::OpenPalette(palette::Mode::Insert)
            )
        {
            toasts.info(t("hierarchy.edit_scene"));
            return None;
        }
        let looks_only = matches!(
            &action,
            Action::SceneUndo | Action::SceneRedo | Action::Cmd(_) | Action::Toast(..) | Action::Bookmark(..) | Action::ShowTab(_)
        );
        if !looks_only && !self.finish_paint(toasts) {
            return None;
        }
        let action_kind = if matches!(action, Action::SceneUndo) { ActionKind::Undo } else { ActionKind::Other };
        match action {
            Action::Cmd(cmd) => return self.run_command(cmd, settings, toasts),
            // `Workspace::ui` runs these: the session wakes the window.
            Action::Collab(_) => {}
            Action::Bookmark(slot, save) => self.use_bookmark(slot, save, toasts),
            Action::Transfer(files, dir, copy) => {
                if self.dialog.is_none() {
                    match super::transfer::Transfer::new(&self.project.root, files, dir, copy) {
                        Ok(Some(job)) => self.open_dialog(Dialog::Transfer(Box::new(job))),
                        Ok(None) => {}
                        Err(e) => toasts.info(e),
                    }
                }
            }
            Action::ImportDropped(dir, files) => {
                if let [one] = files.as_slice()
                    && (one.file_name().is_some_and(|n| n == spark_project::manifest::FILE)
                        || one.join(spark_project::manifest::FILE).is_file())
                {
                    return self.open_outside(one.clone(), toasts);
                }
                return self.handle(Action::ImportAssets { dir, files }, settings, toasts);
            }
            Action::DeleteFiles(files) => self.open_dialog(Dialog::DeleteMany { files }),
            Action::NewScript(dir) => self.open_dialog(Dialog::NewScript { dir, name: "script.luau".into(), error: None }),
            Action::SelectUsers(path) => self.select_users(&path, toasts),
            Action::TabClosed(tab) => self.tab_closed(tab),
            Action::CloseOthers(tab, after) => self.close_others(&tab, after),
            Action::TogglePin(tab) => self.toggle_pin(&tab),
            Action::PrefabInto(id, dir) => {
                if let Some(doc) = &self.scene {
                    let folder = dir.strip_prefix(&self.project.root).unwrap_or(&dir).to_string_lossy().replace('\\', "/");
                    let path = doc.suggest_prefab_path(&id, &folder);
                    self.open_dialog(Dialog::MakePrefab { node: id, path, error: None });
                }
            }
            Action::ReplaceScript(nodes, path) => {
                if let Some(doc) = &mut self.scene
                    && let Err(e) = crate::scene::view::attach_script(doc, &nodes, &path, true)
                {
                    toasts.error(e);
                }
            }
            Action::OpenFile(path) => self.open_file(&path, None, toasts),
            Action::Locate(path) => {
                self.explorer.locate(&path);
                self.show_tab(Tab::Explorer);
            }
            Action::OpenText(path) => {
                self.open_doc(&path, None, toasts);
                if let Some(doc) = self.docs.get_mut(&path) {
                    doc.set_text_view(true);
                }
            }
            Action::TextureImport { image, expected, rule } => {
                self.edit_import(&image, ImportPin::Texture(expected), ImportPin::Texture(rule), toasts)
            }
            Action::ModelImport { model, expected, rule } => {
                self.edit_import(&model, ImportPin::Model(expected), ImportPin::Model(rule), toasts)
            }
            Action::PlaceClip(target) => match target.apply(self) {
                Ok(id) => {
                    self.handle(Action::SceneSelect(id), settings, toasts);
                    self.show_tab(Tab::AnimationPreview);
                }
                Err(reason) => toasts.error(reason),
            },
            Action::SculptHeightmap(path) => {
                if self.dialog.is_none() && tab_visible(&self.dock, &Tab::Asset(path.clone())) {
                    match self.assets.heightmap(&self.project.root, &path) {
                        Ok(brush) => self.open_dialog(Dialog::TerrainBrush(Box::new(brush))),
                        Err(error) => toasts.error(error),
                    }
                }
            }
            Action::RefreshAsset { path, expected } => {
                let result = self.prepare_asset_refresh(&path, expected, toasts).and_then(|source| {
                    let spark = process::find_spark(settings.spark_path.as_deref()).ok_or(t("game.no_spark"))?;
                    self.game.refresh_asset(&spark, source, &self.clock)
                });
                match result {
                    Ok(line) => self.console.push(line),
                    Err(error) => {
                        self.console.push(editor_line(JobKind::Import, Level::Error, &error, &self.clock));
                        toasts.error(error);
                    }
                }
                self.show_tab(Tab::Console);
            }
            Action::VisitModule { from, caret } => {
                if let Some((file, line)) = self.docs.visit_module(&self.project.root, &from, caret) {
                    self.explorer.reveal(&file);
                    self.open_doc(&file, Some(line), toasts);
                } else {
                    toasts.info(if caret.is_some() { t("code_context.no_module") } else { t("code_context.back_changed") });
                }
            }
            Action::OpenAt(path, line) => {
                if let Some(full) = self.resolve(&path) {
                    self.explorer.reveal(&full);
                    self.open_file(&full, Some(line.max(1)), toasts);
                } else {
                    toasts.warning(tf("code_tools.unavailable", &[("path", &path.display())]));
                }
            }
            Action::Save(path) => {
                self.save(&path, settings, toasts);
            }
            Action::SaveAndClose(path) => {
                if self.save(&path, settings, toasts) {
                    self.close_doc(&path);
                }
            }
            Action::SaveAllAndCloseProject => {
                if self.save_all(toasts) {
                    return Some(AppAction::CloseProject);
                }
                if self.dialog.is_none() && !self.material_preview.pending() {
                    self.open_dialog(Dialog::CloseProject);
                }
            }
            Action::DiscardAndCloseProject => {
                self.discard_drafts();
                return Some(AppAction::CloseProject);
            }
            Action::SaveActive => {
                if self.material_preview.pending() && tab_visible(&self.dock, &Tab::MaterialPreview) && self.scene_shortcuts() {
                    toasts.warning(t("surface_study.review"));
                    return None;
                }
                // While editing an asset's import controls the asterisk and Ctrl+S
                // belong to its profile, not to an unrelated hidden script or scene.
                if let Some(asset) = self.visible_asset().map(Path::to_path_buf) {
                    assets::import_path(&self.project.root, &asset)?;
                    let profile = self.project.root.join(import_profile::FILE);
                    if let Some(doc) = self.docs.get(&profile).filter(|doc| doc.is_dirty()) {
                        if doc.profile_blocker().is_some() || import_profile::ImportProfile::parse(&doc.text).is_err() {
                            self.open_doc(&profile, None, toasts);
                            toasts.warning(t("asset.profile_review"));
                        } else if !self.save(&profile, settings, toasts) {
                            self.open_doc(&profile, None, toasts);
                        }
                    }
                    return None;
                }
                // Choose by focus, never by dirtiness. Saving a clean target
                // must not write a different document in the background.
                if self.scene_shortcuts() {
                    if self.scene.as_ref().is_some_and(SceneDocument::is_dirty) && self.save_scene(toasts) {
                        toasts.success(t("scene.saved"));
                    }
                    return None;
                }
                if let Some(path) = self.context_doc()
                    && self.docs.get(&path).is_some_and(|doc| doc.is_dirty() || (doc.disk_version().is_none() && !doc.has_recovery()))
                {
                    self.save(&path, settings, toasts);
                }
            }
            Action::Package(task) => self.package_task(task, toasts),
            Action::PackageFolder => self.package_folder(toasts),
            Action::OpenPackage(name) => {
                let folder = self.project.root.join("packages").join(name);
                // A file in it opens the folder itself.
                self.explorer.reveal(&folder.join("package.toml"));
                self.show_tab(Tab::Explorer);
            }
            Action::Git(task) => self.git_task(task, toasts),
            Action::GitOpen(path) => {
                if let Some(file) = self.git.file(&self.project.root, &path) {
                    return self.handle(Action::OpenFile(file), settings, toasts);
                }
            }
            Action::SaveAll => {
                let script = self.docs.iter().any(|d| d.is_dirty() && matches!(d.lang, crate::syntax::Lang::Luau));
                if self.save_all(toasts) && script && settings.check_on_save && !self.game.is_running() {
                    self.check(settings, toasts, None);
                }
            }
            Action::CloseActive => match self.dock.find_active_focused().map(|(_, tab)| tab.clone()) {
                Some(Tab::Asset(path)) => self.close_asset(&path),
                Some(Tab::Doc(path)) => self.request_close_doc(path),
                Some(Tab::MaterialPreview) if self.material_preview.pending() => {
                    toasts.warning(t("surface_study.review"));
                }
                Some(tab @ (Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview)) => {
                    if let Some(at) = self.dock.find_tab(&tab) {
                        self.dock.remove_tab(at);
                    }
                    self.scene_focus = matches!(
                        self.focused_work(),
                        Some(Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview)
                    );
                }
                _ => {
                    if let Some(path) = self.active_doc.clone() {
                        self.request_close_doc(path);
                    }
                }
            },
            Action::CloseDoc(path) => self.request_close_doc(path),
            Action::ForceClose(path) => {
                if let Some(doc) = self.docs.get(&path) {
                    doc.remove_draft(&self.drafts);
                }
                self.close_doc(&path);
            }
            Action::ImportAssets { dir, files } => {
                if self.dialog.is_none() {
                    let files = if files.is_empty() { rfd::FileDialog::new().set_title(t("intake.title")).pick_files()? } else { files };
                    if !files.is_empty() {
                        let batch = super::intake::Batch::new(&self.project.root, dir, files);
                        self.open_dialog(Dialog::ImportAssets(Box::new(batch)));
                    }
                }
            }
            Action::NewFile(dir) => self.open_dialog(Dialog::NewFile { dir, name: "new.luau".into(), error: None }),
            Action::NewData(dir) => self.open_dialog(Dialog::NewFile { dir, name: "items.data.toml".into(), error: None }),
            Action::NewGraph(dir) => self.open_dialog(Dialog::NewFile { dir, name: "material.graph.toml".into(), error: None }),
            Action::NewMap(dir) => self.open_dialog(Dialog::NewMap(Box::new(super::tilemap::create::Form::new(dir)))),
            Action::NewInterface(dir) => self.open_dialog(Dialog::NewFile { dir, name: "menu.ui.toml".into(), error: None }),
            Action::NewFolder(dir) => self.open_dialog(Dialog::NewFolder { dir, name: String::new(), error: None }),
            Action::PreviewExport => {
                if self.dialog.is_none() {
                    let drafts = self.docs.iter().any(Document::import_source_pending)
                        || self.scene.as_ref().is_some_and(|doc| doc.is_dirty() || doc.conflict);
                    let job = process::find_spark(settings.spark_path.as_deref())
                        .ok_or_else(|| t("game.no_spark").to_owned())
                        .and_then(|spark| self.game.export_plan(&spark));
                    self.open_dialog(Dialog::ExportPlan(Box::new(super::export_plan::Preview::new(job, drafts))));
                }
            }
            Action::Rename(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.open_dialog(Dialog::Rename {
                    impact: super::dialogs::Impact::start(&self.project.root, &path),
                    path,
                    name,
                    error: None,
                });
            }
            Action::Delete(path) => {
                if path != self.project.root {
                    self.open_dialog(Dialog::Delete { impact: super::dialogs::Impact::start(&self.project.root, &path), path });
                }
            }
            Action::MoveToTrash(path) => self.move_to_trash(&path, toasts),
            Action::Reveal(path) => crate::os::reveal(&path),
            Action::OpenExternal(path) => crate::os::open_path(&path),
            Action::ConfirmLaunch(_) => return None, // consumed by review_launch
            Action::Run | Action::Restart => self.run_game(settings, toasts, save_before_run),
            Action::TogglePlay | Action::FirstFrame => {
                let first_frame = matches!(action, Action::FirstFrame);
                if first_frame && self.transport_state() != super::game::GameState::Stopped {
                    return None;
                }
                if !self.viewport.play_active() {
                    if !self.prepare_play(save_before_run, toasts) {
                        return None;
                    }
                    // One Play at a time: the in-editor game replaces a devtools run.
                    if self.game.is_running() {
                        self.game.stop();
                    }
                    // A new run measures from zero; the last run's report is not this one's.
                    self.profiler.on_play();
                    self.before_play = self.editing_tab();
                    self.scene_focus = false;
                    if first_frame {
                        self.viewport.first_frame();
                    } else {
                        self.viewport.play();
                    }
                    self.show_tab(Tab::Viewport);
                } else {
                    self.viewport.stop();
                    self.return_from_play();
                }
            }
            Action::ReloadViewport => {
                if !self.prepare_play(save_before_run, toasts) {
                    return None;
                }
                // Reloading a played game starts a new run: the profiler shows it from its first frame.
                if self.viewport.play_active() {
                    self.profiler.on_play();
                }
                self.viewport.reload();
                self.show_tab(Tab::Viewport);
            }
            Action::ResetProfile => {
                self.viewport.reset_profile();
                self.profiler.on_reset();
            }
            // Play, pause and step follow the game the user is watching: the panel while it plays, the process otherwise.
            Action::Stop => {
                if !self.viewport.play_active() {
                    self.game.stop();
                } else {
                    self.viewport.stop();
                    self.return_from_play();
                }
            }
            // A script that is held by the debugger has to go on before anything else can happen.
            Action::TogglePause if self.debugger.paused() => self.debugger.go(DebugCommand::Continue),
            Action::TogglePause => {
                if !self.viewport.play_active() {
                    self.game.toggle_pause();
                } else {
                    self.viewport.toggle_pause();
                }
            }
            Action::Step => {
                self.debugger.go(DebugCommand::Continue);
                if !self.viewport.play_active() {
                    self.game.step();
                } else {
                    self.viewport.step();
                }
            }
            Action::Reload => {
                self.debugger.go(DebugCommand::Continue);
                if !self.prepare_play(save_before_run, toasts) {
                    return None;
                }
                self.game.reload();
            }
            Action::Check => self.check(settings, toasts, Some(save_before_run)),
            Action::CheckDocument(path) => {
                if self.game.is_checking() {
                    toasts.info(t("problems.checking"));
                    return None;
                }
                let doc = self.docs.get_mut(&path)?;
                if doc.lang != crate::syntax::Lang::Luau || doc.conflict || doc.has_recovery() {
                    toasts.warning(t("code_tools.resolve_first"));
                    return None;
                }
                if doc.is_dirty()
                    && let Err(error) = doc.save_with_recovery(&self.drafts)
                {
                    toasts.error(error);
                    return None;
                }
                self.check(settings, toasts, None);
            }
            Action::Build(platform) => {
                // A palette command or another action in this frame can bypass
                // the disabled toolbar. Refuse before Build's implicit Save All.
                if let Some(reason) = self.game.write_blocker() {
                    toasts.warning(reason);
                    return None;
                }
                if let Some(spark) = self.spark(settings, toasts) {
                    if !self.save_all(toasts) {
                        return None;
                    }
                    self.console.focus_run(None);
                    match self.game.build(&spark, platform, &self.clock) {
                        Ok(mut line) => {
                            self.problems.begin(&mut line);
                            self.console.push(line);
                        }
                        Err(e) => {
                            let mut line = editor_line(JobKind::Build, Level::Error, &e, &self.clock);
                            self.problems.begin(&mut line);
                            self.problems.observe(std::slice::from_mut(&mut line));
                            self.problems.finish_build(false);
                            self.console.push(line);
                            toasts.error(e);
                        }
                    }
                    self.show_tab(Tab::Console);
                }
            }
            Action::ToggleAssistantHost => self.toggle_assistant_host(),
            Action::DrawerHeight(height) => self.resize_drawer(height),
            Action::ToggleDrawer => {
                if let Some((_, folded)) = self.drawer_state() {
                    self.fold_drawer(!folded);
                }
            }
            Action::FocusProject => {
                self.show_tab(Tab::Explorer);
                self.explorer.focus_search();
            }
            Action::ShowTab(tab) => self.show_tab(tab),
            Action::ShowRun(id) => {
                self.console.focus_run(Some(id));
                self.show_tab(Tab::Console);
            }
            Action::ShowScript => {
                self.scene_focus = false;
                let tab = self.active_doc.clone().map(Tab::Doc).filter(|t| self.dock.find_tab(t).is_some()).unwrap_or(Tab::Start);
                self.show_tab(tab);
            }
            Action::OpenPalette(mode) => {
                if mode == palette::Mode::Insert && self.scene.is_none() {
                    toasts.info(t("scene.none_open"));
                } else {
                    self.palette.open(mode);
                }
            }
            Action::SceneSelectByName(name) => {
                if self.viewport.play_active() || self.game.is_running() {
                    toasts.info(t("hierarchy.edit_scene"));
                } else if let Some(doc) = &self.scene {
                    let mut todo = doc.roots();
                    let mut found = None;
                    while let Some(id) = todo.pop() {
                        todo.extend(doc.children(&id));
                        if doc.name(&id) == name && found.replace(id).is_some() {
                            toasts.info(t("shell.ambiguous"));
                            return None;
                        }
                    }
                    if let Some(id) = found {
                        self.show_tab(Tab::Inspector);
                        return self.handle(Action::SceneSelect(id), settings, toasts);
                    }
                    toasts.info(t("shell.missing"));
                } else {
                    toasts.info(t("scene.none_open"));
                }
            }
            Action::SceneSelect(id) => {
                if let Some(doc) = &mut self.scene {
                    doc.select(id.clone());
                    self.scene_focus = true;
                    self.scene_view.focus(doc, &id);
                    self.hierarchy.reveal(doc, &id);
                    self.show_tab(Tab::SceneView);
                }
            }
            Action::ScenePrefab(path) => {
                let at = self.scene_view.spawn_point();
                match &mut self.scene {
                    Some(doc) => match crate::scene::view::place_prefab(doc, &path, at) {
                        Ok(id) => {
                            self.hierarchy.reveal(doc, &id);
                            self.scene_view.focus(doc, &id);
                            self.scene_focus = true;
                            self.show_tab(Tab::SceneView);
                            self.show_tab(Tab::Inspector);
                        }
                        Err(e) => toasts.error(e),
                    },
                    None => toasts.info(t("scene.none_open")),
                }
            }
            Action::Toast(true, m) => toasts.error(m),
            Action::Toast(false, m) => toasts.info(m),
            Action::SaveScene => {
                if self.save_scene(toasts) && self.scene.is_some() {
                    toasts.success(t("scene.saved"));
                }
            }
            Action::SceneUndo | Action::SceneRedo => {
                if let Some(doc) = &mut self.scene {
                    if self.scene_view.paint_history(doc, !matches!(action_kind, ActionKind::Undo)) {
                        return None;
                    }
                    let result = if matches!(action_kind, ActionKind::Undo) { doc.undo() } else { doc.redo() };
                    if let Err(e) = result {
                        toasts.error(e);
                    }
                }
            }
            Action::NewScene(dir) => self.open_dialog(Dialog::NewScene { dir, name: "level.scene".into(), error: None }),
            Action::SceneCreate(what) => {
                let at = self.scene_view.spawn_point() + engine::Vec3::Y * what.lift();
                if let Some(doc) = &mut self.scene {
                    if let Err(e) = doc.create(&what, None, at) {
                        toasts.error(e);
                    }
                } else {
                    toasts.info(t("scene.none_open"));
                }
            }
            Action::AddComponent => {
                if self.can_add_component() {
                    self.show_tab(Tab::Inspector);
                    if let Some(doc) = &mut self.scene {
                        self.inspector.open_components(doc);
                    }
                } else {
                    toasts.info(t("hierarchy.check_selection"));
                }
            }
            Action::MakePrefab(id) => {
                let Some(doc) = &self.scene else {
                    toasts.info(t("scene.none_open"));
                    return None;
                };
                let path = doc.suggest_prefab_path(&id, "prefabs");
                self.open_dialog(Dialog::MakePrefab { node: id, path, error: None });
            }
            Action::CreatePrefab(id, path) => {
                let Some(doc) = &mut self.scene else {
                    toasts.info(t("scene.none_open"));
                    return None;
                };
                // A drop may name a folder that is not there yet.
                if let Some(dir) = self.project.root.join(&path).parent()
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    toasts.error(e.to_string());
                    return None;
                }
                match doc.make_prefab(&id, &path) {
                    Ok(()) => {
                        self.explorer.invalidate();
                        toasts.success(tf("hierarchy.prefab_made", &[("path", &path)]));
                    }
                    Err(e) => toasts.error(e),
                }
            }
            Action::ForceOpenScene(path) => match SceneDocument::open(&self.project.root, &path) {
                Ok(next) => {
                    // Throw away the old draft only once there is a document to switch to.
                    if let Some(doc) = &self.scene {
                        self.drafts.remove_scene(doc.path(), SceneDraftKind::Visual);
                    }
                    self.show_scene(next, toasts);
                }
                Err(e) => toasts.error(e),
            },
            Action::SaveAndOpenScene(path) => {
                if self.save_scene(toasts) {
                    self.open_scene(&path, toasts);
                }
            }
            Action::SceneReload => {
                if let Some(doc) = &mut self.scene {
                    match doc.reload() {
                        Ok(()) => self.drafts.remove_scene(doc.path(), SceneDraftKind::Visual),
                        Err(e) => {
                            toasts.error(e);
                            if doc.conflict {
                                self.open_dialog(Dialog::SceneConflict);
                            }
                        }
                    }
                }
            }
            Action::RestoreSceneDraft(draft) => {
                if let Some(doc) = self.scene.as_mut().filter(|doc| doc.path() == draft.source) {
                    if doc.is_dirty() || doc.conflict {
                        toasts.warning(t("draft.restore_blocked"));
                        return None;
                    }
                    match doc.restore_draft(&draft.text, draft.base) {
                        Ok(()) => self.drafts.mark_restored(doc.path(), SceneDraftKind::Visual, &draft),
                        Err(e) => toasts.error(e),
                    }
                }
            }
            Action::DiscardSceneDraft(draft) => {
                if self.scene.as_ref().is_some_and(|doc| doc.path() == draft.source) {
                    self.drafts.discard_scene_draft(&draft);
                }
            }
            Action::SceneKeepMine => {
                if let Some(doc) = &mut self.scene
                    && let Err(e) = doc.keep_mine()
                {
                    toasts.error(e);
                    self.open_dialog(Dialog::SceneConflict);
                }
            }
            Action::ManageLayouts | Action::SaveLayoutAs => {
                if self.dialog.is_some() {
                    return None;
                }
                let new = matches!(action, Action::SaveLayoutAs) || settings.layout_profiles.is_empty();
                self.open_dialog(Dialog::Layouts(super::layout_profiles::Form::open(new)));
            }
            Action::ApplyLayout(name) => {
                if !self.apply_layout(settings, &name) {
                    toasts.warning(t("layouts.invalid"));
                }
            }
            Action::ConfirmLayout => return self.confirm_layout(settings, toasts),
            Action::ExtensionCommand(key) => {
                self.extensions.run(&key, self.scene.as_mut());
            }
            Action::TrustExtensions(yes) => self.trust_extensions(yes),
            Action::ReloadExtensions => self.reload_extensions(toasts),
            Action::NewExtension => self.new_extension(),
            Action::ResetLayout => {
                self.layout_fit = None;
                let focused = if tab_visible(&self.dock, &Tab::Viewport) { Some(Tab::Viewport) } else { self.editing_tab() };
                let open: Vec<Tab> = self
                    .dock
                    .iter_all_tabs()
                    .filter(|(_, t)| matches!(t, Tab::Doc(_) | Tab::Asset(_) | Tab::MaterialPreview | Tab::AnimationPreview))
                    .map(|(_, t)| t.clone())
                    .collect();
                self.dock = default_layout();
                self.dock_lang = None;
                self.restore_layout(Default::default());
                for tab in open {
                    self.add_code_tab(tab);
                }
                if let Some(tab) = focused {
                    self.show_tab(tab);
                }
            }
            Action::Settings => self.open_dialog(Dialog::Settings(Box::new(crate::welcome::Preferences::new(settings)))),
            Action::ProjectSettings => {
                let form = super::project_options::ProjectOptions::new(&self.project.root, &self.docs, &self.drafts);
                self.open_dialog(Dialog::ProjectSettings(Box::new(form)));
            }
            Action::ApplyProjectSettings => {
                if let Some(Dialog::ProjectSettings(form)) = self.dialog.as_mut()
                    && form.apply(&mut self.project, &mut self.docs, &self.drafts, self.game.write_blocker())
                {
                    self.dialog = None;
                    self.explorer.set_title(&self.project.title);
                    settings.touch_recent(&self.project.root, &self.project.title);
                    toasts.success(t("project_options.saved"));
                    return Some(AppAction::SettingsChanged);
                }
            }
            Action::CloseProject => {
                if self.has_unsaved() {
                    self.open_dialog(Dialog::CloseProject);
                } else {
                    return Some(AppAction::CloseProject);
                }
            }
            Action::Quit => return Some(AppAction::Quit),
        }
        None
    }

    /// Diagnostic paths come from process output. Never launch an associated
    /// program or navigate through a symlink outside this game on a click.
    fn resolve(&self, file: &Path) -> Option<PathBuf> {
        let root = &self.project.root;
        let direct = root.join(file);
        let source = if direct.exists() || file.is_absolute() { direct } else { root.join("src").join(file) };
        let canonical = source.canonicalize().ok()?;
        let relative = canonical.strip_prefix(root.canonicalize().ok()?).ok()?;
        let path = root.join(relative);
        (path.is_file() && explorer::is_text_file(&path)).then_some(path)
    }

    pub(super) fn open_file(&mut self, path: &Path, line: Option<u32>, toasts: &mut Toasts) {
        // A scene or prefab opens as the scene document (as text: "Open as text" in the explorer menu).
        if line.is_none() && is_scene_file(path) {
            if self.scene.as_ref().is_some_and(|d| d.path() == path) {
                self.show_tab(Tab::SceneView);
            } else if self.scene.as_ref().is_some_and(SceneDocument::is_dirty) && !self.session_keeps_scene() {
                self.open_dialog(Dialog::SwitchScene { path: path.to_path_buf() });
            } else {
                self.open_scene(path, toasts);
            }
            return;
        }
        if line.is_none() && assets::kind(path).is_some() {
            self.assets.open(path);
            self.add_code_tab(Tab::Asset(path.to_path_buf()));
            self.scene_focus = false;
            return;
        }
        self.open_doc(path, line, toasts);
    }

    fn open_doc(&mut self, path: &Path, line: Option<u32>, toasts: &mut Toasts) {
        if !explorer::is_text_file(path) {
            crate::os::open_path(path);
            return;
        }
        match self.docs.open(path) {
            Ok(doc) => {
                doc.set_text_view(line.is_some());
                if line.is_some() {
                    doc.goto = line;
                }
                doc.offer_draft(&self.drafts);
            }
            Err(e) => {
                toasts.error(format!("{}: {e}", path.display()));
                return;
            }
        }
        self.add_code_tab(Tab::Doc(path.to_path_buf()));
        self.active_doc = Some(path.to_path_buf());
        self.scene_focus = false;
    }

    /// Check the exact preview and the saved rule again, not just the button
    /// state. Reading a fresh document also checks recovery when no profile tab
    /// is open. Do not create a profile, write a draft or Save All here.
    pub(super) fn prepare_asset_refresh(
        &mut self,
        asset: &Path,
        expected: ImportPin,
        toasts: &mut Toasts,
    ) -> Result<assets::ImportSource, String> {
        if let Some(reason) = self.game.write_blocker() {
            return Err(reason.into());
        }
        if self.visible_asset() != Some(asset) {
            return Err(t("asset.profile_missing").into());
        }
        let source = assets::ImportSource::checked(&self.project.root, asset, expected)?;
        if matches!(expected, ImportPin::Model(_))
            && (assets::source_pending(&self.docs, asset)
                || (self.docs.get(asset).is_none()
                    && asset.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
                    && self.drafts.read_scene(asset, SceneDraftKind::Text, None).is_some()))
        {
            return Err(t("asset.model_pending").into());
        }
        let path = self.project.root.join(import_profile::FILE);
        let mut disk = Document::load(&path)?;
        for doc in self.docs.iter().filter(|d| d.path == path || cfg!(windows) && d.path.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
        {
            if let Some(reason) = doc.profile_blocker() {
                return Err(reason.into());
            }
            if doc.is_dirty() {
                return Err(t("asset.cache_save").into());
            }
            if doc.text != disk.text {
                return Err(t("asset.profile_stale").into());
            }
        }
        disk.offer_draft(&self.drafts);
        if let Some(reason) = disk.profile_blocker() {
            self.open_doc(&path, None, toasts);
            return Err(reason.into());
        }
        if !expected.matches(&import_profile::ImportProfile::parse(&disk.text)?, source.key()) {
            self.assets.files_changed(&std::collections::HashSet::from([path]));
            return Err(t("asset.profile_stale").into());
        }
        Ok(source)
    }

    fn edit_import(&mut self, asset: &Path, expected: ImportPin, rule: ImportPin, toasts: &mut Toasts) {
        if expected == rule {
            return;
        }
        // The model controls live in the shared Inspector. Do not apply a
        // queued click to another preview after a tab change in this frame.
        if matches!(expected, ImportPin::Model(_)) && self.visible_asset() != Some(asset) {
            return toasts.error(t("asset.profile_missing"));
        }
        let root = &self.project.root;
        let source = match assets::ImportSource::checked(root, asset, expected) {
            Ok(source) => source,
            Err(error) => return toasts.error(error),
        };
        let path = root.join(import_profile::FILE);
        let doc = match self.docs.open(&path) {
            Ok(doc) => doc,
            Err(error) => return toasts.error(error),
        };
        doc.offer_draft(&self.drafts);
        if let Err(error) = doc.edit_import_rule(source.key(), expected, rule) {
            self.open_doc(&path, None, toasts);
            return toasts.error(error);
        }

        // Make the unsaved TOML a normal recoverable tab without taking the user
        // away from the active model or image between choices.
        let tab = Tab::Doc(path.clone());
        if self.dock.find_tab(&tab).is_none() {
            self.add_code_tab(tab);
            if let Some(at) = self.dock.find_tab(&Tab::Asset(asset.to_path_buf())) {
                let _ = self.dock.set_active_tab(at);
                self.dock.set_focused_node_and_surface(at.node_path());
            }
        }
        self.active_doc = Some(path);
        self.scene_focus = false;
    }

    /// Focuses a document / preview tab, or adds it next to the other code tabs.
    fn add_code_tab(&mut self, tab: Tab) {
        if let Some(at) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(at);
            self.dock.set_focused_node_and_surface(at.node_path());
            return;
        }
        let code_leaf = self
            .dock
            .find_tab_from(|t| matches!(t, Tab::Doc(_) | Tab::Asset(_)))
            .or_else(|| self.dock.find_tab(&Tab::SceneView))
            .or_else(|| self.dock.find_tab(&Tab::Viewport))
            .or_else(|| self.dock.find_tab(&Tab::Start))
            .map(|at| at.node_path());
        match code_leaf {
            Some(node) => {
                if let Ok(leaf) = self.dock.leaf_mut(node) {
                    leaf.append_tab(tab);
                }
                self.dock.set_focused_node_and_surface(node);
            }
            None => self.dock.push_to_focused_leaf(tab),
        }
    }

    pub(super) fn request_close_doc(&mut self, path: PathBuf) {
        if self.docs.get(&path).is_some_and(|doc| doc.requires_review()) {
            self.open_dialog(Dialog::CloseUnsaved { path });
        } else {
            self.close_doc(&path);
        }
    }

    pub(super) fn close_asset(&mut self, path: &Path) {
        self.tab_closed(Tab::Asset(path.to_path_buf()));
        if let Some(at) = self.dock.find_tab(&Tab::Asset(path.to_path_buf())) {
            self.dock.remove_tab(at);
        }
        self.assets.close(path);
    }

    fn close_doc(&mut self, path: &Path) {
        self.tab_closed(Tab::Doc(path.to_path_buf()));
        if let Some(at) = self.dock.find_tab(&Tab::Doc(path.to_path_buf())) {
            self.dock.remove_tab(at);
        }
        self.docs.close(path);
        if self.active_doc.as_deref() == Some(path) {
            self.active_doc = None;
        }
    }

    /// The trash contains only the disk version. Do not lose edits to a file or any descendant of a folder.
    pub(super) fn delete_blocker(&self, path: &Path) -> Option<&Path> {
        let target = path.canonicalize().ok();
        let affected =
            |p: &Path| p.starts_with(path) || target.as_ref().is_some_and(|root| p.canonicalize().is_ok_and(|p| p.starts_with(root)));
        self.docs
            .iter()
            .find(|doc| doc.requires_review() && affected(&doc.path))
            .map(|doc| doc.path.as_path())
            .or_else(|| self.scene.as_ref().filter(|doc| (doc.is_dirty() || doc.conflict) && affected(doc.path())).map(SceneDocument::path))
    }

    fn move_to_trash(&mut self, path: &Path, toasts: &mut Toasts) {
        let root = &self.project.root;
        if path == root || !path.starts_with(root) {
            return;
        }
        if let Some(blocked) = self.delete_blocker(path) {
            let name = blocked.strip_prefix(root).unwrap_or(blocked);
            toasts.error(tf("dialog.delete_blocked", &[("name", &name.display())]));
            return;
        }
        if let Err(e) = trash::delete(path) {
            toasts.error(tf("dialog.delete_failed", &[("error", &e)]));
            return;
        }
        toasts.info(tf("dialog.deleted", &[("name", &path.strip_prefix(root).unwrap_or(path).display())]));
        let docs: Vec<_> = self.docs.iter().filter(|d| d.path.starts_with(path)).map(|d| d.path.clone()).collect();
        for doc in docs {
            self.close_doc(&doc);
        }
        let previews: Vec<_> = self
            .dock
            .iter_all_tabs()
            .filter_map(|(_, tab)| match tab {
                Tab::Asset(p) if p.starts_with(path) => Some(p.clone()),
                _ => None,
            })
            .collect();
        for preview in previews {
            self.close_asset(&preview);
        }
        if self.scene.as_ref().is_some_and(|doc| doc.path().starts_with(path)) {
            self.scene = None;
            self.scene_focus = false;
            self.failed_nodes.clear();
        }
        self.explorer.invalidate();
    }

    /// The Profiler panel is the visible tab: the in-editor game times its phases only then. Called every frame; it is
    /// the whole on/off switch, so a game nobody profiles reads no clock.
    pub(super) fn sync_profiler(&mut self) {
        self.profiler.set_visible(tab_visible(&self.dock, &Tab::Profiler));
        self.viewport.set_profiling(self.profiler.wants_profiling());
    }

    pub(super) fn show_tab(&mut self, tab: Tab) {
        if tab != Tab::Viewport {
            self.viewport.maximized = false;
        }
        if self.maximized.as_ref().is_some_and(|shown| *shown != tab) {
            self.maximized = None;
        }
        // Explorer and assistant reveals bypass Action::ShowTab.
        match &tab {
            Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview => {
                self.scene_focus = true
            }
            Tab::Viewport | Tab::Doc(_) | Tab::Asset(_) | Tab::Start => self.scene_focus = false,
            _ => {}
        }
        if matches!(
            &tab,
            Tab::SceneView
                | Tab::MaterialPreview
                | Tab::AnimationPreview
                | Tab::StateGraph
                | Tab::ParticlePreview
                | Tab::Viewport
                | Tab::Doc(_)
                | Tab::Asset(_)
                | Tab::Start
        ) {
            self.recent_work = Some(tab.clone());
            if let Tab::Doc(path) = &tab {
                self.active_doc = Some(path.clone());
            }
        }
        self.reveal_drawer_tab(&tab);
        match self.dock.find_tab(&tab) {
            Some(at) => {
                let _ = self.dock.set_active_tab(at);
                if matches!(
                    tab,
                    Tab::SceneView
                        | Tab::MaterialPreview
                        | Tab::AnimationPreview
                        | Tab::StateGraph
                        | Tab::ParticlePreview
                        | Tab::Viewport
                        | Tab::Doc(_)
                        | Tab::Asset(_)
                        | Tab::Start
                ) {
                    self.dock.set_focused_node_and_surface(at.node_path());
                }
            }
            None => match &tab {
                Tab::Explorer
                | Tab::History
                | Tab::Console
                | Tab::Problems
                | Tab::Debug
                | Tab::Debugger
                | Tab::Git
                | Tab::Collab
                | Tab::Packages
                | Tab::Profiler
                | Tab::Timeline
                | Tab::Scene => {
                    let near = [
                        Tab::Explorer,
                        Tab::Console,
                        Tab::Problems,
                        Tab::Git,
                        Tab::Collab,
                        Tab::Debug,
                        Tab::Debugger,
                        Tab::Profiler,
                        Tab::Timeline,
                        Tab::Scene,
                    ]
                    .iter()
                    .find_map(|t| self.dock.find_tab(t));
                    self.push_near(near, tab);
                }
                Tab::Inspector => {
                    let tree = self.dock.main_surface_mut();
                    if tree.is_empty() {
                        tree.push_to_first_leaf(tab);
                    } else {
                        tree.split_right(egui_dock::NodeIndex::root(), 0.76, vec![tab]);
                    }
                }
                Tab::Assistant | Tab::StateGraph | Tab::ParticlePreview => {
                    let mounting_chat = tab == Tab::Assistant;
                    // Preserve the source while discussing code, and preserve
                    // the inspector while working on an object.
                    let beside_code = mounting_chat
                        && matches!(self.work_tab(),Some(Tab::Doc(path)) if !super::tilemap::is_map(path) && !super::file_view::has_view(path));
                    let near = self.dock.find_tab(if beside_code { &Tab::Inspector } else { &Tab::SceneView });
                    self.push_near(near, tab);
                    if mounting_chat {
                        self.assistant_mounted(beside_code);
                    }
                }
                Tab::Hierarchy | Tab::Extension(_) => {
                    let near = self.dock.find_tab(&Tab::Inspector);
                    self.push_near(near, tab);
                }
                Tab::Doc(_)
                | Tab::Asset(_)
                | Tab::Start
                | Tab::SceneView
                | Tab::MaterialPreview
                | Tab::AnimationPreview
                | Tab::Viewport => {
                    let near = [Tab::SceneView, Tab::Viewport, Tab::MaterialPreview, Tab::AnimationPreview, Tab::Start]
                        .iter()
                        .find_map(|t| self.dock.find_tab(t));
                    self.push_near(near, tab);
                }
            },
        }
    }

    fn push_near(&mut self, near: Option<egui_dock::TabPath>, tab: Tab) {
        match near.and_then(|at| self.dock.leaf_mut(at.node_path()).ok()) {
            Some(leaf) => {
                leaf.append_tab(tab.clone());
                if let Some(at) = self.dock.find_tab(&tab) {
                    let _ = self.dock.set_active_tab(at);
                }
            }
            None => self.dock.main_surface_mut().push_to_first_leaf(tab),
        }
    }

    /// Saves one code file. `false` when it could not be written (the reason is shown).
    pub(super) fn save(&mut self, path: &Path, settings: &Settings, toasts: &mut Toasts) -> bool {
        let Some(doc) = self.docs.get_mut(path) else { return true };
        match doc.save_with_recovery(&self.drafts) {
            Ok(()) => {
                let script = matches!(doc.lang, crate::syntax::Lang::Luau);
                if path == self.project.root.join(spark_project::manifest::FILE) {
                    let parsed = spark_project::Manifest::parse(&doc.text);
                    self.manifest_saved(parsed, toasts);
                }
                self.extensions.saved(path, self.scene.as_mut());
                if script && settings.check_on_save && !self.game.is_running() {
                    self.check(settings, toasts, None);
                }
                true
            }
            Err(e) => {
                toasts.error(e);
                false
            }
        }
    }

    fn spark(&self, settings: &Settings, toasts: &mut Toasts) -> Option<PathBuf> {
        let found = process::find_spark(settings.spark_path.as_deref());
        if found.is_none() {
            toasts.error(t("game.no_spark"));
        }
        found
    }

    fn run_game(&mut self, settings: &Settings, toasts: &mut Toasts, save: bool) {
        let Some(spark) = self.spark(settings, toasts) else { return };
        if !self.prepare_play(save, toasts) {
            return;
        }
        self.failed_nodes.clear();
        if self.console.clear_on_run && !self.game.is_running() {
            self.console.clear();
        }
        self.problems.set_runtime(None);
        match self.game.run(&spark, &self.clock) {
            Ok(lines) => {
                // A failed external launch leaves the running embedded session intact.
                if self.viewport.play_active() {
                    self.viewport.stop();
                    self.return_from_play();
                }
                self.console.extend(lines);
            }
            Err(e) => {
                self.console.push(editor_line(JobKind::Run, Level::Error, e.clone(), &self.clock));
                toasts.error(e);
            }
        }
    }

    /// Only an explicit check has a reviewed save policy. A background check
    /// after a single-file save must never write other tabs.
    fn check(&mut self, settings: &Settings, toasts: &mut Toasts, manual_save: Option<bool>) {
        if self.game.is_checking() {
            return;
        }
        let Some(spark) = self.spark(settings, toasts) else { return };
        if let Some(save) = manual_save {
            if !self.prepare_play(save, toasts) {
                return;
            }
            self.show_tab(Tab::Problems);
        }
        match self.game.check(&spark, &self.clock) {
            Ok(mut line) => {
                self.problems.begin(&mut line);
                self.console.push(line);
            }
            Err(e) => toasts.error(e),
        }
    }
}
