//! Dock tab viewer, global keyboard shortcuts, insert presets, and empty-project start page.

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use egui_dock::TabViewer;
use egui_dock::tab_viewer::OnCloseResponse;

use crate::drafts::Drafts;
use crate::i18n::{t, tf};
use crate::keys::Cmd;
use crate::preview;
use crate::scene::SceneEvent;
use crate::scene::document::{NewNode, SceneDocument};
use crate::scene::hierarchy::HierarchyPanel;
use crate::scene::inspector::InspectorPanel;
use crate::scene::view::SceneView;
use crate::settings::Settings;
use crate::theme::{self, icon};

use super::assets::{self, AssetPreviews};
use super::console::Console;
use super::documents::{self, Documents, EditorEvent};
use super::explorer::{self, Explorer};
use super::game::GameSession;
use super::palette::{self, Group};
use super::problems::Problems;
use super::profiler::{GameRun, ProfilerPanel};
use super::viewport::Viewport;
use super::{Action, Tab};

impl Viewer<'_> {
    fn is_pinned(&self, tab: &Tab) -> bool {
        let (Tab::Doc(path) | Tab::Asset(path)) = tab else { return false };
        let key = path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        self.pinned_tabs.contains(&key)
    }

    /// Keep adding ancestors only while another open document has the same suffix.
    fn tab_name(&self, path: &Path) -> String {
        let local = path.strip_prefix(self.root).unwrap_or(path);
        let mut suffix = PathBuf::new();
        for part in local.components().rev() {
            suffix = Path::new(part.as_os_str()).join(suffix);
            if !self.open_paths.iter().any(|other| other != path && other.ends_with(&suffix)) {
                break;
            }
        }
        suffix.components().collect::<PathBuf>().display().to_string()
    }
}

/// Draws the tabs; borrows the parts of the workspace the panels need.
pub(super) struct Viewer<'a> {
    pub(super) root: &'a Path,
    pub(super) drawer: Option<(Tab, bool)>,
    pub(super) current: Option<Tab>,
    pub(super) open_paths: Vec<PathBuf>,
    pub(super) dock_groups: Vec<(egui_dock::NodePath, Tab)>,
    pub(super) pinned: bool,
    pub(super) separate: bool,
    pub(super) clicked_work: Option<Tab>,
    pub(super) tilemap: Option<&'a Path>,
    pub(super) asset: Option<&'a Path>,
    pub(super) play_panels: bool,
    pub(super) live_behind: bool,
    pub(super) docs: &'a mut Documents,
    pub(super) drafts: &'a Drafts,
    pub(super) explorer: &'a mut Explorer,
    pub(super) console: &'a mut Console,
    pub(super) problems: &'a mut Problems,
    pub(super) profiler: &'a mut ProfilerPanel,
    pub(super) game: &'a mut GameSession,
    pub(super) git: &'a mut super::git::GitPanel,
    pub(super) collab: &'a mut crate::collab::Collab,
    pub(super) packages: &'a mut super::packages::PackagesPanel,
    pub(super) debugger: &'a mut super::debugger::ScriptDebugger,
    pub(super) viewport: &'a mut Viewport,
    pub(super) assets: &'a mut AssetPreviews,
    pub(super) scene: &'a mut Option<SceneDocument>,
    pub(super) hierarchy: &'a mut HierarchyPanel,
    pub(super) inspector: &'a mut InspectorPanel,
    pub(super) scene_view: &'a mut SceneView,
    pub(super) material_preview: &'a mut preview::material::MaterialPreview,
    pub(super) animation_preview: &'a mut preview::anim::AnimationPreview,
    pub(super) particle_preview: &'a mut preview::particles::ParticlePreview,
    pub(super) assistant: &'a mut crate::ai::panel::AssistantPanel,
    pub(super) ai_ready: Result<(), String>,
    pub(super) assistant_action: Option<crate::ai::panel::PanelAction>,
    pub(super) extensions: &'a mut crate::extensions::Extensions,
    pub(super) failed_nodes: &'a std::collections::HashSet<engine::NodeId>,
    pub(super) scene_events: Vec<SceneEvent>,
    pub(super) history: &'a mut super::history::HistoryPanel,
    pub(super) state_graph: &'a mut super::state_graph::StateGraphPanel,
    pub(super) sequencer: &'a mut super::sequencer::TimelinePanel,
    pub(super) pinned_tabs: &'a [String],
    /// The panel under the pointer.
    pub(super) hovered: Option<Tab>,
    /// A panel was clicked this frame: `Some(true)` = a scene panel, `Some(false)` = any other.
    pub(super) clicked_scene: Option<bool>,
    pub(super) settings: &'a Settings,
    pub(super) actions: &'a mut Vec<Action>,
}

/// Whether an action is the undo (the two history actions share one handler).
pub(super) enum ActionKind {
    Undo,
    Other,
}

/// Who may take a shortcut key this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShortcutScope {
    /// Works from any panel, also while a text field is edited (save, play, stop).
    Global,
    /// Belongs to the scene document and leaves the key to a text field that has focus (its undo).
    Scene,
}

/// Whether a shortcut may take its key. A dialog or the playing game owns the keyboard; only scene keys give way to a
/// text field being edited.
pub(super) fn shortcut_fires(scope: ShortcutScope, dialog_open: bool, game_has_keyboard: bool, typing: bool) -> bool {
    !dialog_open && !game_has_keyboard && (scope == ShortcutScope::Global || !typing)
}

/// Something the "Insert" picker (Ctrl+Shift+A) and Scene/Hierarchy menus can add to the scene.
pub(crate) struct InsertPreset {
    pub icon: &'static str,
    pub color: egui::Color32,
    /// Locale keys of the name and of the one-line description.
    pub label: &'static str,
    pub hint: &'static str,
    pub group: Group,
    pub node: NewNode,
}

/// Every object the editor can create, in menu order.
pub(crate) fn insert_presets() -> Vec<InsertPreset> {
    let shape = egui::Color32::from_rgb(0xd8, 0x7a, 0xd0);
    let preset = |icon, color, label, hint, group, node| InsertPreset { icon, color, label, hint, group, node };
    vec![
        preset(icon::CUBE, shape, "hierarchy.cube", "insert.cube_hint", Group::Shape, NewNode::cube()),
        preset(icon::SPHERE, shape, "hierarchy.sphere", "insert.sphere_hint", Group::Shape, NewNode::sphere()),
        preset(icon::CYLINDER, shape, "hierarchy.cylinder", "insert.cylinder_hint", Group::Shape, NewNode::cylinder()),
        preset(icon::PLANE, shape, "hierarchy.plane", "insert.plane_hint", Group::Shape, NewNode::plane()),
        preset(icon::QUAD, shape, "hierarchy.quad", "insert.quad_hint", Group::Shape, NewNode::quad()),
        preset(icon::MODEL, shape, "hierarchy.solid", "insert.solid_hint", Group::Shape, NewNode::Solid),
        preset(icon::POINT_LIGHT, theme::WARN, "hierarchy.point_light", "insert.point_light_hint", Group::Light, NewNode::PointLight),
        preset(icon::SPOT_LIGHT, theme::WARN, "hierarchy.spot_light", "insert.spot_light_hint", Group::Light, NewNode::SpotLight),
        preset(icon::CAMERA, theme::INFO, "hierarchy.camera", "insert.camera_hint", Group::Other, NewNode::Camera),
        preset(icon::EMPTY, theme::TEXT_DIM, "hierarchy.empty", "insert.empty_hint", Group::Other, NewNode::Empty),
    ]
}

/// What the scene panels show when no scene is open.
fn no_scene(ui: &mut egui::Ui, root: &Path, actions: &mut Vec<Action>) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        theme::panel_header(ui, icon::SCENE, t("tab.scene_view"), "", theme::INFO);
        ui.add_space(4.);
        ui.add(egui::Label::new(RichText::new(t("scene.none_open")).color(theme::TEXT_DIM)).wrap());
        ui.add_space(4.);
        if ui.add(theme::primary_button(format!("{}  {}", icon::PLUS, t("scene.new")))).clicked() {
            actions.push(Action::NewScene(root.join("scenes")));
        }
        if theme::command_button(ui, icon::FOLDER, t("tab.explorer"), false, t("workbench.files")).clicked() {
            actions.push(Action::FocusProject);
        }
    });
}

impl Viewer<'_> {
    fn code(&self) -> Option<&Path> {
        if self.play_panels || self.tilemap.is_some() || self.asset.is_some() {
            return None;
        }
        match &self.current {
            Some(Tab::Doc(path)) if self.docs.get(path).is_some_and(|doc| !doc.is_visual()) => Some(path),
            _ => None,
        }
    }

    fn open_documents(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2((ui.available_width() - 32.).max(1.), 26.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    theme::panel_header(ui, icon::FILE_TEXT, t("studio.files_here"), &self.docs.iter().count().to_string(), theme::INFO);
                },
            );
            if theme::icon_button(ui, icon::FOLDER_OPEN, false, t("tab.explorer")).clicked() {
                self.actions.push(Action::ShowTab(Tab::Explorer));
            }
        });
        let mut files = self.docs.iter().map(|d| (&d.path, d.is_dirty(), d.conflict)).collect::<Vec<_>>();
        files.sort_by_key(|(path, _, _)| *path);
        egui::ScrollArea::vertical()
            .id_salt("open-documents")
            .max_height(ui.available_height() * 0.32)
            .auto_shrink([false, true])
            .show_rows(ui, 24.0, files.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for &(path, dirty, conflict) in &files[range] {
                    let active = matches!(&self.current,Some(Tab::Doc(current)) if current==path);
                    let label = path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
                    let glyph = if conflict {
                        icon::WARN
                    } else if dirty {
                        icon::DOT
                    } else {
                        icon::FILE_TEXT
                    };
                    let tint = if conflict {
                        theme::ERROR
                    } else if dirty {
                        theme::WARN
                    } else {
                        theme::TEXT
                    };
                    let button = egui::Button::selectable(active, RichText::new(format!("{glyph}  {label}")).size(12.5).color(tint))
                        .right_text("")
                        .truncate();
                    let row = ui.add_sized([ui.available_width(), 24.0], button).on_hover_text(label);
                    if row.clicked() {
                        self.actions.push(Action::ShowTab(Tab::Doc(path.clone())));
                    }
                    row.context_menu(|ui| {
                        if ui.button(t("workbench.files")).clicked() {
                            self.actions.push(Action::Locate(path.clone()));
                            ui.close();
                        }
                        if ui.button(t("menu.close_tab")).clicked() {
                            self.actions.push(Action::CloseDoc(path.clone()));
                            ui.close();
                        }
                    });
                }
            });
        ui.separator();
        theme::section_bar(ui, icon::SCRIPT, t("studio.source_files"));
        let Some(snapshot) = crate::project_index::Snapshot::read(ui.ctx(), self.root) else {
            ui.spinner();
            return;
        };
        let files = snapshot.paths.iter().filter(|name| {
            name.ends_with(".luau") || name.ends_with(".lua") || name.ends_with(".wgsl") || name.ends_with(engine::shader_graph::EXTENSION)
        });
        let mut groups = std::collections::BTreeMap::new();
        for path in files {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            groups.entry(folder).or_insert_with(Vec::new).push((path, name));
        }
        egui::ScrollArea::vertical().id_salt("project-sources").show(ui, |ui| {
            for (folder, entries) in groups {
                let mut list = |ui: &mut egui::Ui| {
                    for (path, name) in &entries {
                        let file = self.root.join(path);
                        let active = matches!(&self.current,Some(Tab::Doc(current)) if *current==file);
                        let link = egui::Button::selectable(active, format!("{}  {name}", icon::SCRIPT)).right_text("").truncate();
                        if ui.add_sized([ui.available_width(), 25.], link).on_hover_text(*path).clicked() {
                            self.actions.push(Action::OpenFile(file));
                        }
                    }
                };
                if folder.is_empty() {
                    list(ui);
                } else {
                    egui::CollapsingHeader::new(format!("{}  {folder}", icon::FOLDER)).default_open(folder == "src").show(ui, list);
                }
            }
        });
    }
}
impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(("ws-tab", &*tab))
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let plain = |glyph: &str, label: &str| -> egui::WidgetText { format!("{glyph}  {label}").into() };
        match tab {
            Tab::Start => plain(icon::HOME, t("tab.start")),
            Tab::Explorer => plain(icon::FOLDER, t("tab.explorer")),
            Tab::Doc(path) => {
                let name = self.tab_name(path);
                let (glyph, _) = explorer::path_icon(path);
                match self.docs.get(path) {
                    Some(d) if d.conflict => RichText::new(format!("{}  {name}", icon::WARN)).color(theme::ERROR).into(),
                    Some(d) if d.is_dirty() => RichText::new(format!("{glyph}  {name} {}", icon::DOT)).color(theme::WARN).into(),
                    _ => plain(glyph, &name),
                }
            }
            Tab::Asset(path) => plain(assets::icon_for(path), &self.tab_name(path)),
            Tab::Console => {
                let (warnings, errors) = self.console.counts();
                if warnings + errors > 0 {
                    let records = tf("console.records", &[("count", &(warnings + errors))]);
                    plain(icon::CONSOLE, &format!("{} · {records}", t("tab.console")))
                } else {
                    plain(icon::CONSOLE, t("tab.console"))
                }
            }
            Tab::Problems => {
                let n = self.problems.count();
                if n > 0 {
                    RichText::new(format!("{}  {} ({n})", icon::WARN, t("tab.problems"))).color(theme::ERROR).into()
                } else {
                    plain(icon::WARN, t("tab.problems"))
                }
            }
            Tab::Extension(key) => {
                let (glyph, title) = self.extensions.panel_title(key);
                plain(glyph, &title)
            }
            Tab::Debug => plain(icon::BUG, t("tab.debug")),
            Tab::Debugger if self.debugger.paused() => {
                RichText::new(format!("{}  {}", icon::PAUSE, t("debugger.title"))).color(theme::WARN).into()
            }
            Tab::Packages => plain(icon::PREFAB, t("packages.title")),
            Tab::Collab => plain(icon::PEOPLE, t("collab.title")),
            Tab::Git => {
                let n = self.git.status().map_or(0, |s| s.files.len());
                if n > 0 { plain(icon::GIT, &format!("{} ({n})", t("git.title"))) } else { plain(icon::GIT, t("git.title")) }
            }
            Tab::Debugger => plain(icon::BREAKPOINT, t("debugger.title")),
            Tab::Profiler => plain(icon::PROFILER, t("tab.profiler")),
            Tab::Timeline => plain(icon::FIRST_FRAME, t("tab.timeline")),
            Tab::Scene => plain(icon::LIVE, t("tab.scene")),
            Tab::Viewport => plain(icon::VIEWPORT, t("tab.viewport")),
            Tab::Hierarchy if self.play_panels => plain(icon::RUN, t("studio.runtime")),
            Tab::Hierarchy if self.tilemap.is_some_and(super::interface::is_interface) => plain(icon::HIERARCHY, t("interface.elements")),
            Tab::Hierarchy if self.tilemap.is_some_and(super::data_table::is_data) => plain(icon::TABLE, t("data.rows")),
            Tab::Hierarchy if self.tilemap.is_some_and(super::shader_graph::is_graph) => plain(icon::SHADER, t("graph.nodes")),
            Tab::Hierarchy if self.tilemap.is_some() => plain(icon::BODY_2D, t("studio.map_layers")),
            Tab::Inspector if self.play_panels => plain(icon::INFO, t("studio.runtime")),
            Tab::Hierarchy if self.asset.is_some() => plain(icon::FOLDER, t("asset.location")),
            Tab::Hierarchy if self.code().is_some() => plain(icon::FILE_TEXT, t("studio.source_files")),
            Tab::Hierarchy => plain(icon::HIERARCHY, t("studio.nodes")),
            Tab::History => plain(icon::UNDO, t("tab.history")),
            Tab::Inspector
                if self.pinned
                    && self.current != Some(Tab::Viewport)
                    && !self.play_panels
                    && self.asset.is_none()
                    && self.tilemap.is_none() =>
            {
                plain(icon::LOCK, t("tab.inspector"))
            }
            Tab::Inspector if self.code().is_some() => plain(icon::CODE, t("shell.structure")),
            Tab::Inspector if self.current == Some(Tab::MaterialPreview) => plain(icon::MATERIAL, t("shell.surface")),
            Tab::Inspector if self.current == Some(Tab::AnimationPreview) => plain(icon::ANIMATOR, t("shell.clip")),
            Tab::Inspector => plain(icon::INSPECTOR, t("tab.inspector")),
            Tab::MaterialPreview if self.material_preview.pending() => {
                RichText::new(format!("{}  {} •", icon::MATERIAL, t("tab.material_preview"))).color(theme::WARN).into()
            }
            Tab::MaterialPreview => plain(icon::MATERIAL, t("tab.material_preview")),
            Tab::AnimationPreview => plain(icon::ANIMATOR, t("tab.animation_preview")),
            Tab::StateGraph => plain(icon::HIERARCHY, t("tab.state_graph")),
            Tab::ParticlePreview => plain(icon::PARTICLES, t("tab.particle_preview")),
            Tab::Assistant => plain(icon::ASSISTANT, t("tab.assistant")),
            Tab::SceneView => match self.scene.as_ref() {
                Some(d) if d.is_dirty() => {
                    RichText::new(format!("{}  {} {}", icon::SCENE, d.file_name(), icon::DOT)).color(theme::WARN).into()
                }
                Some(d) => plain(icon::SCENE, &d.file_name()),
                None => plain(icon::SCENE, t("tab.scene_view")),
            },
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        if ui.rect_contains_pointer(ui.max_rect()) {
            self.hovered = Some(tab.clone());
        }
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect()) {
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
                self.clicked_work = Some(tab.clone());
            }
            self.clicked_scene = Some(
                matches!(tab, Tab::SceneView)
                    || (self.tilemap.is_none()
                        && self.asset.is_none()
                        && !self.play_panels
                        && self.scene.is_some()
                        && (matches!(tab, Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview)
                            || (matches!(tab, Tab::Hierarchy | Tab::Inspector)
                                && (self.code().is_none() || self.pinned && matches!(tab, Tab::Inspector))))),
            );
        }
        if matches!(tab, Tab::Inspector)
            && self.pinned
            && (self.tilemap.is_some() || self.asset.is_some() || self.current == Some(Tab::Viewport))
            && let Some(doc) = self.scene.as_ref()
            && let Some(name) = self.inspector.pinned_name(doc)
        {
            let text = format!("{} · {name}", t("studio.pin_paused"));
            ui.add(egui::Label::new(RichText::new(&text).small().color(theme::WARN)).truncate()).on_hover_text(text);
        }
        match tab {
            Tab::Start => start_page(ui, self.actions),
            Tab::Explorer => self.explorer.ui(ui, self.settings.show_hidden_files, self.actions),
            Tab::Doc(path) => {
                ui.push_id(("document-tools", path.as_path()), |ui| {
                    let inspector = self.separate && self.code() == Some(path.as_path());
                    documents::toolbar(ui, path, self.root, self.docs, self.problems, self.actions, inspector);
                });
                match self.docs.get_mut(path) {
                    Some(doc) => {
                        if let EditorEvent::Save =
                            documents::editor_ui(ui, doc, self.root, self.drafts, self.debugger, self.settings.editor_font_size)
                        {
                            self.actions.push(Action::Save(path.clone()));
                        }
                    }
                    None => {
                        ui.label(RichText::new(t("editor.closed")).color(theme::TEXT_DIM));
                    }
                }
            }
            Tab::Asset(path) => {
                let target = assets::clip_target(
                    self.scene.as_ref(),
                    self.viewport.play_active(),
                    self.game,
                    self.animation_preview,
                    self.material_preview,
                );
                self.assets.separate_inspector = self.separate && self.asset == Some(path);
                self.assets.ui(ui, self.root, path, self.docs, target, self.actions);
            }
            Tab::Console => self.console.ui(ui, self.actions),
            Tab::History => match self.scene.as_mut() {
                Some(doc) => self.history.ui(ui, doc, &mut self.scene_events),
                None => no_scene(ui, self.root, self.actions),
            },
            Tab::Timeline => match self.scene.as_mut() {
                Some(doc) => self.sequencer.ui(ui, doc, &mut self.scene_events),
                None => no_scene(ui, self.root, self.actions),
            },
            Tab::Problems => self.problems.ui(
                ui,
                self.root,
                self.docs.any_dirty() || self.scene.as_ref().is_some_and(SceneDocument::is_dirty),
                self.actions,
            ),
            Tab::Debug => {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if self.viewport.play_active() {
                        self.viewport.watches_ui(ui);
                    } else {
                        self.game.debug_ui(ui, self.actions);
                    }
                });
            }
            Tab::Debugger => self.debugger.ui(ui, self.actions),
            Tab::Git => self.git.ui(ui, self.actions),
            Tab::Collab => {
                if let Some(deed) = self.collab.ui(ui, self.settings, self.scene.as_ref()) {
                    self.actions.push(Action::Collab(deed));
                }
            }
            Tab::Packages => self.packages.ui(ui, self.actions),
            Tab::Profiler => {
                let run = if self.viewport.is_edit() {
                    GameRun::Stopped
                } else if self.viewport.is_paused() {
                    GameRun::Paused
                } else {
                    GameRun::Playing
                };
                self.profiler.ui(ui, self.viewport.profile(), &self.viewport.render_history, run, self.actions);
                self.viewport.profile_gpu = self.profiler.profile_gpu;
            }
            // Both the bottom dock and the side panels point at the same generational PlayTree selection.
            // A stopping external process may still have snapshots: never mix them with this game's handles.
            Tab::Scene if self.viewport.play_active() => {
                if ui.available_width() >= 520.0 {
                    ui.columns_const::<2, _>(|[tree, details]| {
                        self.viewport.play_hierarchy_ui(tree);
                        self.viewport.play_inspector_ui(details);
                    });
                } else {
                    self.viewport.play_hierarchy_ui(ui);
                }
            }
            Tab::Scene => {
                if let Some(id) = self.game.scene_ui(ui, self.scene.as_ref(), self.live_behind)
                    && let Some(doc) = self.scene.as_mut()
                {
                    // Only an explicit reveal changes authoring selection. Never copy a runtime transform into the document.
                    doc.select(id.clone());
                    self.clicked_scene = Some(true);
                    self.scene_events.push(SceneEvent::Focus(id));
                    self.actions.extend([
                        Action::ShowTab(Tab::Hierarchy),
                        Action::ShowTab(Tab::Inspector),
                        Action::ShowTab(Tab::SceneView),
                    ]);
                }
            }
            Tab::Viewport => self.viewport.ui(ui, self.scene.as_mut(), &mut *self.actions),
            Tab::Hierarchy | Tab::Inspector if self.asset.is_some() => {
                if let Some(path) = self.asset {
                    if matches!(tab, Tab::Inspector) {
                        self.assets.inspect(ui, self.root, path, self.docs, self.game.write_blocker(), self.actions);
                    } else {
                        assets::location(ui, self.root, path, self.actions);
                    }
                }
            }
            Tab::Hierarchy | Tab::Inspector if self.tilemap.is_some() => {
                if let Some(doc) = self.tilemap.and_then(|path| self.docs.get_mut(path)) {
                    doc.tile_panels(ui, matches!(tab, Tab::Inspector));
                }
            }
            Tab::Hierarchy | Tab::Inspector
                if self.current == Some(Tab::Viewport) && !self.viewport.play_active() && !self.game.is_connected() =>
            {
                self.viewport.frozen_panel(ui, matches!(tab, Tab::Hierarchy), self.scene.as_ref(), self.actions);
            }
            Tab::Hierarchy if self.play_panels => self.viewport.play_hierarchy_ui(ui),
            Tab::Inspector if self.play_panels => self.viewport.play_inspector_ui(ui),
            Tab::Hierarchy if self.code().is_some() => self.open_documents(ui),
            Tab::Inspector if self.pinned && self.scene.is_some() => {
                if let Some(doc) = self.scene.as_mut() {
                    self.inspector.ui(ui, doc, &mut self.scene_events, &mut |ui, doc| self.extensions.inspector(ui, doc));
                }
            }
            Tab::Inspector if self.code().is_some() => {
                if let Some(Tab::Doc(path)) = &self.current {
                    ui.push_id(("document-sidebar", path), |ui| {
                        documents::inspector_ui(ui, path, self.root, self.docs, self.problems, self.actions)
                    });
                }
            }
            Tab::Inspector if self.current == Some(Tab::MaterialPreview) && !self.viewport.play_active() && !self.game.is_running() => {
                self.material_preview.inspector_ui(ui, self.scene.as_mut(), &mut self.scene_events);
            }
            Tab::Inspector if self.current == Some(Tab::AnimationPreview) && !self.viewport.play_active() && !self.game.is_running() => {
                self.animation_preview.inspector_ui(ui, self.scene.as_mut(), &mut self.scene_events);
            }
            Tab::Inspector if matches!(self.current, Some(Tab::AnimationPreview | Tab::MaterialPreview)) => {
                ui.weak(t("surface_study.edit_mode"));
            }
            Tab::Hierarchy => match self.scene.as_mut() {
                Some(doc) => self.hierarchy.ui(ui, doc, self.failed_nodes, &mut self.scene_events),
                None if !self.viewport.play_active() && self.game.is_connected() => self.game.live_hierarchy_ui(ui),
                None => no_scene(ui, self.root, self.actions),
            },
            Tab::Inspector => match self.scene.as_mut() {
                Some(doc) => self.inspector.ui(ui, doc, &mut self.scene_events, &mut |ui, doc| self.extensions.inspector(ui, doc)),
                None if !self.viewport.play_active() && self.game.is_connected() => self.game.live_inspector_ui(ui),
                None => {
                    ui.weak(t("inspector.no_selection"));
                }
            },
            Tab::SceneView => match self.scene.as_mut() {
                Some(doc) => {
                    self.extensions.marks(&mut self.scene_view.tools, doc);
                    self.scene_view.ui(ui, doc, self.hierarchy, &mut self.scene_events);
                }
                None => no_scene(ui, self.root, self.actions),
            },
            Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview
                if self.viewport.play_active() || self.game.is_running() || self.tilemap.is_some() || self.asset.is_some() =>
            {
                ui.weak(t("surface_study.edit_mode"));
            }
            Tab::MaterialPreview => self.material_preview.ui(
                ui,
                self.scene.as_mut(),
                &mut self.scene_events,
                self.separate && self.current == Some(Tab::MaterialPreview),
            ),
            Tab::AnimationPreview => self.animation_preview.ui(
                ui,
                self.scene.as_mut(),
                &mut self.scene_events,
                self.separate && self.current == Some(Tab::AnimationPreview),
            ),
            Tab::StateGraph => match self.scene.as_mut() {
                Some(doc) => self.state_graph.ui(ui, doc, &mut self.scene_events),
                None => no_scene(ui, self.root, self.actions),
            },
            Tab::ParticlePreview => self.particle_preview.ui(ui, self.scene.as_mut(), &mut self.scene_events),
            Tab::Extension(key) => self.extensions.panel(ui, key, self.scene),
            Tab::Assistant => {
                let ready = self.ai_ready.as_ref().map(|_| ()).map_err(String::as_str);
                use crate::ai::panel::Route;
                let root = self.root;
                let actions = &mut self.actions;
                self.assistant_action = self.assistant.ui(ui, ready, |route| {
                    actions.push(match route {
                        Route::ToggleHost => Action::ToggleAssistantHost,
                        Route::Check => Action::Check,
                        Route::Play => Action::TogglePlay,
                        Route::Game => Action::ShowTab(Tab::Viewport),
                        Route::Scene => Action::ShowTab(Tab::SceneView),
                        Route::Problems => Action::ShowTab(Tab::Problems),
                        Route::File { path, line } => super::assistant::open_reference(root, &path, line),
                    });
                });
            }
        }
    }

    fn add_popup(&mut self, ui: &mut egui::Ui, path: egui_dock::NodePath) {
        let Some((_, active)) = self.dock_groups.iter().find(|(p, _)| *p == path) else {
            return;
        };
        let mut open = |ui: &mut egui::Ui, glyph: &str, name: &str, action: Action| {
            if theme::menu_action(ui, glyph, name, "", true).clicked() {
                self.actions.push(action);
                ui.close();
            }
        };
        match active {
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
                for (glyph, label, tab) in [
                    (icon::UNDO, t("tab.history"), Tab::History),
                    (icon::BUG, t("tab.debug"), Tab::Debug),
                    (icon::BREAKPOINT, t("debugger.title"), Tab::Debugger),
                    (icon::GIT, t("git.title"), Tab::Git),
                    (icon::PEOPLE, t("collab.title"), Tab::Collab),
                    (icon::PREFAB, t("packages.title"), Tab::Packages),
                    (icon::PROFILER, t("tab.profiler"), Tab::Profiler),
                    (icon::FIRST_FRAME, t("tab.timeline"), Tab::Timeline),
                    (icon::LIVE, t("tab.scene"), Tab::Scene),
                ] {
                    open(ui, glyph, label, Action::ShowTab(tab));
                }
                ui.separator();
                open(ui, icon::FOLDER, t("workbench.files"), Action::FocusProject);
            }
            Tab::Inspector | Tab::Hierarchy | Tab::Assistant | Tab::ParticlePreview | Tab::Extension(_) => {
                for (key, glyph, title) in self.extensions.panels() {
                    open(ui, glyph, &title, Action::ShowTab(Tab::Extension(key)));
                }
                for (glyph, label, tab) in [
                    (icon::INSPECTOR, t("tab.inspector"), Tab::Inspector),
                    (icon::HIERARCHY, t("tab.hierarchy"), Tab::Hierarchy),
                    (icon::PARTICLES, t("tab.particle_preview"), Tab::ParticlePreview),
                    (icon::ASSISTANT, t("tab.assistant"), Tab::Assistant),
                ] {
                    open(ui, glyph, label, Action::ShowTab(tab));
                }
            }
            _ => {
                open(ui, icon::SCENE, t("scene.new"), Action::NewScene(self.root.join("scenes")));
                open(ui, icon::FILE_TEXT, t("menu.new_file"), Action::NewFile(self.explorer.target_dir()));
                open(ui, icon::SEARCH, t("workbench.files"), Action::FocusProject);
                ui.separator();
                open(ui, icon::MATERIAL, t("tab.material_preview"), Action::ShowTab(Tab::MaterialPreview));
                open(ui, icon::ANIMATOR, t("tab.animation_preview"), Action::ShowTab(Tab::AnimationPreview));
            }
        }
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Tab, group: egui_dock::NodePath) {
        ui.menu_button(format!("{}   {}", icon::LAYOUT, t("workbench.panels")), |ui| self.add_popup(ui, group));
        let path = match tab {
            Tab::Doc(path) | Tab::Asset(path) => Some(path.as_path()),
            Tab::SceneView => self.scene.as_ref().map(|doc| doc.path()),
            _ => None,
        };
        if let Some(path) = path {
            if theme::menu_action(ui, icon::FRAME, t("asset_browser.locate"), "", true).clicked() {
                self.actions.push(Action::Locate(path.to_owned()));
                ui.close();
            }
            if theme::menu_action(ui, icon::COPY, t("explorer.copy_path"), "", true).clicked() {
                ui.ctx().copy_text(path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/"));
                ui.close();
            }
            ui.separator();
        }
        if theme::menu_action(ui, icon::FRAME, Cmd::Maximize.label(), &Cmd::Maximize.keys(), true).clicked() {
            self.hovered = Some(tab.clone());
            self.actions.push(Action::Cmd(Cmd::Maximize));
            ui.close();
        }
        if matches!(tab, Tab::Doc(_) | Tab::Asset(_)) {
            let pinned = self.is_pinned(tab);
            let label = if pinned { t("tabs.unpin") } else { t("tabs.pin") };
            for (glyph, label, keys, action) in [
                (icon::MARKER, label, String::new(), Action::TogglePin(tab.clone())),
                (icon::CLOSE, t("tabs.close_others"), String::new(), Action::CloseOthers(tab.clone(), false)),
                (icon::ARROW_RIGHT, t("tabs.close_right"), String::new(), Action::CloseOthers(tab.clone(), true)),
                (icon::UNDO, Cmd::ReopenTab.label(), Cmd::ReopenTab.keys(), Action::Cmd(Cmd::ReopenTab)),
            ] {
                if theme::menu_action(ui, glyph, label, &keys, true).clicked() {
                    self.actions.push(action);
                    ui.close();
                }
            }
        }
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        // Resting on a tab during a drag shows its panel, so the drop can go there.
        if egui::DragAndDrop::has_any_payload(&response.ctx)
            && response.contains_pointer()
            && crate::dnd::dwell(&response.ctx, response.id.with("open"), 0.55)
        {
            self.actions.push(Action::ShowTab(tab.clone()));
        }
        if response.double_clicked() && !super::drawer::is_panel(tab) {
            self.hovered = Some(tab.clone());
            self.actions.push(Action::Cmd(Cmd::Maximize));
        }
        // A tab scrolled out of its bar must not draw over the panel next to it.
        let visible = response.rect.intersect(response.interact_rect);
        if self.is_pinned(tab) {
            let paint = response.ctx.layer_painter(response.layer_id).with_clip_rect(visible);
            theme::symbol(&paint, response.rect.left_top() + egui::vec2(7., 7.), icon::MARKER, 9., theme::ACCENT);
        }
        if self.current.as_ref() == Some(&*tab) || self.drawer.as_ref().is_some_and(|(active, folded)| !*folded && *active == *tab) {
            let paint = response.ctx.layer_painter(response.layer_id).with_clip_rect(visible);
            paint.hline(response.rect.x_range().shrink(1.), response.rect.top() + 1., (2., theme::ACCENT));
        }
        if let Some((active, folded)) = &self.drawer
            && super::drawer::is_panel(tab)
        {
            if response.clicked() {
                if *active == *tab {
                    self.actions.push(Action::ToggleDrawer);
                } else if *folded {
                    self.actions.push(Action::ShowTab(tab.clone()));
                }
            }
            if *active == *tab {
                response.clone().on_hover_text(if *folded { t("workbench.unfold") } else { t("workbench.fold") });
            }
        }
        if response.clicked() {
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
                self.clicked_work = Some(tab.clone());
            }
            match tab {
                Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview => {
                    self.clicked_scene = Some(true)
                }
                Tab::Viewport | Tab::Doc(_) | Tab::Asset(_) | Tab::Start => self.clicked_scene = Some(false),
                _ => {}
            }
        }
        // egui_dock already calls on_close for a middle click. A second action can close the next tab.
        if let Tab::Doc(path) | Tab::Asset(path) = tab {
            let rel = path.strip_prefix(self.root).unwrap_or(path);
            response.clone().on_hover_text(rel.display().to_string());
        }
    }

    fn on_close(&mut self, tab: &mut Tab) -> OnCloseResponse {
        match tab {
            Tab::MaterialPreview if self.material_preview.pending() => {
                self.material_preview.request_review();
                OnCloseResponse::Focus
            }
            Tab::MaterialPreview | Tab::AnimationPreview | Tab::StateGraph | Tab::ParticlePreview => {
                // The dock chooses the successor *after* this callback. Release
                // the scene override so a revealed script owns Ctrl+S/Ctrl+Z.
                self.clicked_scene = Some(false);
                OnCloseResponse::Close
            }
            Tab::Doc(path) => {
                if self.docs.get(path).is_some_and(|d| d.requires_review()) {
                    // Ask first; the dialog closes the tab (`ForceClose`).
                    self.actions.push(Action::CloseDoc(path.clone()));
                    OnCloseResponse::Focus
                } else {
                    self.docs.close(path);
                    self.actions.push(Action::TabClosed(tab.clone()));
                    OnCloseResponse::Close
                }
            }
            Tab::Asset(path) => {
                self.assets.close(path);
                self.actions.push(Action::TabClosed(tab.clone()));
                OnCloseResponse::Close
            }
            _ => OnCloseResponse::Close,
        }
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        !matches!(
            tab,
            Tab::Start | Tab::SceneView | Tab::Viewport | Tab::Hierarchy | Tab::Inspector | Tab::Explorer | Tab::Console | Tab::Problems
        )
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        // Every panel scrolls itself (the code editor needs its own scroll area for go-to-line).
        [false, false]
    }

    fn allowed_in_windows(&self, tab: &mut Tab) -> bool {
        !matches!(tab, Tab::Start)
    }
}

/// The code area when no file is open: what to do next.
fn start_page(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(((ui.available_height() - 328.) * 0.36).max(10.));
        ui.vertical_centered(|ui| {
            crate::brand::mark(ui, 38., theme::ACCENT);
            ui.add_space(6.);
            ui.label(RichText::new(t("start.title")).size(21.).strong().color(theme::TEXT));
            ui.label(RichText::new(t("start.body")).color(theme::TEXT_DIM));
            ui.add_space(14.);
            let width = ui.available_width().min(384.);
            ui.allocate_ui_with_layout(egui::vec2(width, 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 5.;
                for (glyph, label, key, action) in [
                    (icon::RUN, t("game.run"), Cmd::Play, Action::TogglePlay),
                    (icon::CHECK, t("game.check"), Cmd::Check, Action::Check),
                    (icon::PLUS, t("insert.title"), Cmd::Insert, Action::OpenPalette(palette::Mode::Insert)),
                    (icon::COMMAND, t("palette.title"), Cmd::Palette, Action::OpenPalette(palette::Mode::Commands)),
                ] {
                    let key = key.keys();
                    let response = ui.add_sized([width, 40.], egui::Button::new("").fill(theme::PANEL));
                    let rect = response.rect;
                    let active = response.hovered() || response.has_focus();
                    if active {
                        ui.painter().rect_filled(rect, 4., theme::ACCENT.gamma_multiply(0.08));
                    }
                    theme::symbol(
                        ui.painter(),
                        egui::pos2(rect.left() + 20., rect.center().y),
                        glyph,
                        16.,
                        if glyph == icon::RUN {
                            theme::OK
                        } else if active {
                            theme::ACCENT
                        } else {
                            theme::TEXT_DIM
                        },
                    );
                    let right = if width > 280. {
                        ui.painter()
                            .text(
                                rect.right_center() - egui::vec2(14., 0.),
                                egui::Align2::RIGHT_CENTER,
                                &key,
                                egui::FontId::monospace(12.),
                                theme::TEXT_DIM,
                            )
                            .left()
                    } else {
                        rect.right()
                    };
                    let mut clip = rect;
                    clip.max.x = right - 8.;
                    ui.painter().with_clip_rect(clip.intersect(ui.clip_rect())).text(
                        rect.left_center() + egui::vec2(40., 0.),
                        egui::Align2::LEFT_CENTER,
                        label,
                        egui::FontId::proportional(14.),
                        theme::TEXT,
                    );
                    if response.on_hover_text(format!("{label}  ·  {key}")).clicked() {
                        actions.push(action);
                    }
                }
            });
        });
    });
}
