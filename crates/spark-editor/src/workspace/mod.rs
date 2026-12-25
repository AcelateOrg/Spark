//! An open project: menu, run toolbar, dockable panels (explorer, code tabs, console, problems, debug, profiler, scene),
//! status bar, shortcuts and file dialogs.
//!
//! Panels never act directly: they push [`Action`]s, the workspace applies them after drawing. That keeps
//! borrowing simple and gives one place for every command (menu, shortcut, button, context menu).

mod actions;
mod assets;
mod assistant;
mod chrome;
mod collab;
mod commands;
mod console;
mod debugger;
mod debugging;
mod dialogs;
mod documents;
mod drawer;
mod explorer;
mod extension_host;
pub(crate) use explorer::file_kind;
mod export_plan;
mod game;
mod git;
mod history;
mod intake;
mod launch;
mod layout;
mod layout_profiles;
mod menus;
mod packages;
mod palette;
mod problems;
mod profiler;
mod project_options;
mod search;
mod sequencer;
pub(crate) use sequencer::Moment;
mod data_table;
mod file_view;
mod interface;
mod shader_graph;
mod state_graph;
mod terrain_brush;
mod tilemap;
mod transfer;
mod viewer;
mod viewport;
mod watcher;

pub use launch::LaunchReview;
pub(crate) use viewer::insert_presets;

pub(crate) use viewport::run_guarded;

use std::path::{Path, PathBuf};
use std::time::Instant;

use egui_dock::{DockState, NodeIndex};
use spark_project::Project;

use crate::drafts::{Drafts, SceneDraft, SceneDraftKind};
use crate::i18n::{Lang, t, tf};
use crate::preview;
use crate::process::{JobKind, Level, editor_line};
use crate::scene::document::{NewNode, SceneDocument};
use crate::scene::hierarchy::HierarchyPanel;
use crate::scene::inspector::InspectorPanel;
use crate::scene::view::SceneView;
use crate::settings::Settings;
use crate::toasts::Toasts;

use assets::AssetPreviews;
use console::Console;
use documents::Documents;
use explorer::Explorer;
use game::GameSession;
use palette::Palette;
use problems::Problems;
use profiler::ProfilerPanel;
use viewport::Viewport;
use watcher::Watcher;

/// Even Auto is typed: a delayed texture action must never target a model, or vice versa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportPin {
    Texture(Option<spark_project::import_profile::TextureRule>),
    Model(Option<spark_project::import_profile::ModelRule>),
}

/// Every command of the workspace.
#[derive(Clone, Debug)]
pub enum Action {
    /// A change of the packages.
    Package(packages::work::Task),
    /// Asks for a folder with a package.
    PackageFolder,
    /// Shows the files of a package in the project tree.
    OpenPackage(String),
    /// Something for Git to do.
    Git(git::run::Task),
    /// Opens a file by its path in the repository.
    GitOpen(String),
    /// Something about the session with other people.
    Collab(crate::collab::Deed),
    OpenFile(PathBuf),
    /// A command of the shared registry.
    Cmd(crate::keys::Cmd),
    /// Go to a saved view, or (`true`) save the current one under this digit.
    Bookmark(u8, bool),
    /// Move (or, `true`, copy) project files into a folder: asks first.
    Transfer(Vec<PathBuf>, PathBuf, bool),
    /// Several files to the trash, after one question.
    DeleteFiles(Vec<PathBuf>),
    /// Bring files and folders from outside the project into a folder of it.
    ImportDropped(PathBuf, Vec<PathBuf>),
    /// A new script with the usual callbacks.
    NewScript(PathBuf),
    /// Select the nodes of the open scene that use this file.
    SelectUsers(PathBuf),
    TabClosed(Tab),
    /// Close the other files of the tab's group, or (`true`) the ones after it.
    CloseOthers(Tab, bool),
    TogglePin(Tab),
    /// Open the dialog that saves the node as a prefab in this folder.
    PrefabInto(engine::NodeId, PathBuf),
    /// Replace the scripts of the nodes (confirmed).
    ReplaceScript(Vec<engine::NodeId>, String),
    /// Navigate inside the project, without opening another editor or an external program.
    Locate(PathBuf),
    /// Open in the code editor even if the file has a preview (`.gltf`).
    OpenText(PathBuf),
    /// One preview control changed. None removes the override; it never creates an empty profile.
    TextureImport {
        image: PathBuf,
        expected: Option<spark_project::import_profile::TextureRule>,
        rule: Option<spark_project::import_profile::TextureRule>,
    },
    /// On and Off are explicit; Auto removes only this model's entry.
    ModelImport {
        model: PathBuf,
        expected: Option<spark_project::import_profile::ModelRule>,
        rule: Option<spark_project::import_profile::ModelRule>,
    },
    /// Only the explicit button beside a reviewed model clip places an animated root.
    PlaceClip(Box<assets::ClipPlacement>),
    /// Open an isolated copy of the exact height grid shown in the PNG tab.
    SculptHeightmap(PathBuf),
    /// Refresh only the visible preview's cache. Never save a tab implicitly.
    RefreshAsset {
        path: PathBuf,
        expected: ImportPin,
    },
    /// Open and go to a line; relative paths are relative to the project.
    OpenAt(PathBuf, u32),
    /// A caret follows a static import. No caret returns to the preceding call.
    VisitModule {
        from: PathBuf,
        caret: Option<eframe::egui::text::CCursorRange>,
    },
    Save(PathBuf),
    /// Save, then close the tab; a failed save keeps it open.
    SaveAndClose(PathBuf),
    SaveActive,
    SaveAll,
    /// Save everything, then leave the project; a failed save keeps it open.
    SaveAllAndCloseProject,
    DiscardAndCloseProject,
    CloseActive,
    /// Ask about this exact document, even when a preview has the same path.
    CloseDoc(PathBuf),
    /// Close without asking (after "discard" in the unsaved dialog).
    ForceClose(PathBuf),
    NewFile(PathBuf),
    NewInterface(PathBuf),
    NewData(PathBuf),
    NewGraph(PathBuf),
    NewMap(PathBuf),
    NewFolder(PathBuf),
    /// An empty list opens the picker. A drop skips the picker, never the confirmation.
    ImportAssets {
        dir: PathBuf,
        files: Vec<PathBuf>,
    },
    PreviewExport,
    Rename(PathBuf),
    Delete(PathBuf),
    /// The trash confirmation was accepted. Check for unsaved work before moving anything.
    MoveToTrash(PathBuf),
    Reveal(PathBuf),
    OpenExternal(PathBuf),
    Run,
    Stop,
    Restart,
    TogglePause,
    FirstFrame,
    Step,
    Reload,
    /// Play in the viewport, or stop without writing any files.
    TogglePlay,
    /// Restart Play or explicitly run a one-frame snapshot from disk.
    ReloadViewport,
    ConfirmLaunch(LaunchReview),
    /// Clear the frame counters the Profiler panel shows.
    ResetProfile,
    Check,
    /// Save this Luau buffer only, then check the on-disk project.
    CheckDocument(PathBuf),
    Build(game::Platform),
    ShowTab(Tab),
    /// Focus the warning/error records linked to one Check or Build.
    ShowRun(u64),
    /// Show a toast (`true` = an error).
    Toast(bool, String),
    /// Save the open scene document.
    SaveScene,
    SceneUndo,
    SceneRedo,
    /// Ask for a name and create a scene in this folder.
    NewScene(PathBuf),
    /// Add a node to the open scene (at the place the scene view looks at).
    SceneCreate(NewNode),
    AddComponent,
    /// Ask for the prefab path, then create it from this node.
    MakePrefab(engine::NodeId),
    /// Create the prefab file at this game path from the node (the path was chosen).
    CreatePrefab(engine::NodeId, String),
    /// Close the scene document without asking (after the unsaved dialog).
    ForceOpenScene(PathBuf),
    /// Save the open scene, then open another one; a failed save keeps it.
    SaveAndOpenScene(PathBuf),
    /// The open scene changed on disk: take the disk version (the edits are lost).
    SceneReload,
    /// The open scene changed on disk: the next save replaces the disk version.
    SceneKeepMine,
    /// Continue with the unsaved edits of the last session, or drop them.
    RestoreSceneDraft(SceneDraft),
    DiscardSceneDraft(SceneDraft),
    /// Run a command of an extension.
    ExtensionCommand(crate::extensions::CommandKey),
    /// Let the extensions of this project run, or stop them.
    TrustExtensions(bool),
    ReloadExtensions,
    NewExtension,
    ManageLayouts,
    SaveLayoutAs,
    ApplyLayout(String),
    ConfirmLayout,
    ResetLayout,
    ToggleDrawer,
    DrawerHeight(u16),
    ToggleAssistantHost,
    FocusProject,
    Settings,
    ProjectSettings,
    ApplyProjectSettings,
    CloseProject,
    Quit,
    /// Open the command palette (Ctrl+K) or the "Insert object" picker (Ctrl+Shift+A).
    OpenPalette(palette::Mode),
    /// Select a node of the open scene and look at it.
    SceneSelect(engine::NodeId),
    SceneSelectByName(String),
    /// Place an instance of this prefab (game path) where the scene view looks.
    ScenePrefab(String),
    /// Show the code area: the last code tab, else the start page.
    ShowScript,
}

/// A dockable panel.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    /// Shown in the code area when no file is open; cannot be closed.
    Start,
    Explorer,
    Doc(PathBuf),
    /// Preview of an image, sound or model.
    Asset(PathBuf),
    Console,
    Problems,
    Debug,
    /// Changes, commits, branches and conflicts of the project.
    Git,
    /// Other people in this project.
    Collab,
    /// Code and assets from the package index.
    Packages,
    /// The script debugger: call stack, values, watches and breakpoints.
    Debugger,
    /// Per-phase CPU time of the in-editor game (the same frame report `spark profile` exports).
    Profiler,
    /// The `sequence` of an object: keys, clips, sounds, events and cameras over time.
    Timeline,
    Scene,
    /// The game drawn inside the editor: fly camera + Play mode.
    Viewport,
    /// The nodes of the open scene document.
    Hierarchy,
    /// The undo steps of the open scene.
    History,
    /// Properties of the selected node (or of the scene's environment).
    Inspector,
    /// The scene document in 3D: select and transform nodes.
    SceneView,
    /// The selected node's material on a sphere or a quad, lit by the scene's own sky and sun.
    MaterialPreview,
    /// The selected node's model clips (or its saved animator), scrubbed on a timeline.
    AnimationPreview,
    /// The states and transitions of the selected node's animator.
    StateGraph,
    /// The selected node's emitter, simulated off the game loop.
    ParticlePreview,
    /// A panel of an extension: `tools/scatter.editor.luau#Scatter`.
    Extension(String),
    /// The AI assistant: a chat that uses the engine's MCP tools and edits the open scene with undo.
    Assistant,
}

enum Dialog {
    /// Whose version of a file or an edit stays.
    Collab(crate::collab::Question),
    Launch(LaunchReview),
    ImportAssets(Box<intake::Batch>),
    Transfer(Box<transfer::Transfer>),
    NewScript {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    ReplaceScript {
        nodes: Vec<engine::NodeId>,
        path: String,
    },
    DeleteMany {
        files: Vec<PathBuf>,
    },
    TerrainBrush(Box<terrain_brush::Brush>),
    /// The project has extensions that never ran on this machine.
    Extensions(Vec<String>),
    NewMap(Box<tilemap::create::Form>),
    ExportPlan(Box<export_plan::Preview>),
    NewFile {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    NewFolder {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    Rename {
        impact: dialogs::Impact,
        path: PathBuf,
        name: String,
        error: Option<String>,
    },
    Delete {
        impact: dialogs::Impact,
        path: PathBuf,
    },
    /// Closing a document with unsaved changes.
    CloseUnsaved {
        path: PathBuf,
    },
    /// Leaving the project with unsaved documents.
    CloseProject,
    Layouts(layout_profiles::Form),
    Settings(Box<crate::welcome::Preferences>),
    ProjectSettings(Box<project_options::ProjectOptions>),
    NewScene {
        dir: PathBuf,
        name: String,
        error: Option<String>,
    },
    /// Opening another scene while the open one has unsaved changes.
    SwitchScene {
        path: PathBuf,
    },
    /// Choosing the file a node is saved as.
    MakePrefab {
        node: engine::NodeId,
        path: String,
        error: Option<String>,
    },
    /// The open scene changed on disk while it had unsaved edits.
    SceneConflict,
    /// The last session ended with unsaved edits of the scene.
    SceneDraft {
        draft: SceneDraft,
    },
}

/// Whether Escape or a click outside may close the dialog. The draft question must be answered: closed without a choice,
/// the next edit would overwrite the only copy of the draft.
fn dismissable(d: &Dialog) -> bool {
    !matches!(d, Dialog::Collab(_))
        && !matches!(d, Dialog::TerrainBrush(brush) if brush.pending())
        && !matches!(d, Dialog::SceneDraft { .. })
        && !matches!(d, Dialog::ImportAssets(batch) if batch.running())
        && !matches!(d, Dialog::Transfer(job) if job.running())
}

pub struct Workspace {
    /// Cancel a chat before dropping the game session (which can wait for the player to stop).
    assistant: crate::ai::panel::AssistantPanel,
    project: Project,
    dock: DockState<Tab>,
    dock_lang: Option<Lang>,
    geometry: drawer::Geometry,
    layout_fit: Option<layout_profiles::Fit>,
    play_key: crate::settings::PlayKey,
    /// A play session borrows the middle view; Stop returns to this exact editor tab if still open.
    before_play: Option<Tab>,
    recent_work: Option<Tab>,
    docs: Documents,
    explorer: Explorer,
    console: Console,
    problems: Problems,
    profiler: ProfilerPanel,
    git: git::GitPanel,
    collab: crate::collab::Collab,
    /// The scene a followed person went to.
    follow_to: Option<PathBuf>,
    /// Screenshot steps that wait for the session.
    collab_steps: std::collections::VecDeque<String>,
    collab_since: Option<std::time::Instant>,
    packages: packages::PackagesPanel,
    debugger: debugger::ScriptDebugger,
    /// Continuing goes back to the Game tab that was visible before the pause.
    debug_return: bool,
    game: GameSession,
    viewport: Viewport,
    assets: AssetPreviews,
    watcher: Option<Watcher>,
    dialog: Option<Dialog>,
    focus_dialog: bool,
    active_doc: Option<PathBuf>,
    clock: Instant,
    watcher_started: bool,
    /// The open scene document (one at a time), with its three panels.
    scene: Option<SceneDocument>,
    hierarchy: HierarchyPanel,
    inspector: InspectorPanel,
    scene_view: SceneView,
    /// The material, animation and particle previews: each one reads the open document and draws without a game.
    material_preview: preview::material::MaterialPreview,
    animation_preview: preview::anim::AnimationPreview,
    particle_preview: preview::particles::ParticlePreview,
    /// Nodes whose object script failed in the running game (marked in the hierarchy).
    failed_nodes: std::collections::HashSet<engine::NodeId>,
    /// A scene panel had the focus last: Ctrl+S / Ctrl+Z / Delete belong to the scene, not to a code tab.
    scene_focus: bool,
    /// The running game does not show the scene document any more (unsaved edits it never got, a rejected one): nothing
    /// more is sent until it loads the scene again.
    live_behind: bool,
    drafts: Drafts,
    /// The scene revision the last draft was made of.
    drafted: u64,
    /// The command palette and the insert picker.
    palette: Palette,
    search: search::TextSearch,
    history: history::HistoryPanel,
    sequencer: sequencer::TimelinePanel,
    state_graph: state_graph::StateGraphPanel,
    /// What the editor remembers about this project outside of it.
    local: crate::project_state::Store,
    extensions: crate::extensions::Extensions,
    /// The question about them was shown in this session.
    extensions_asked: bool,
    marks_due: bool,
    clipboard: Option<crate::scene::document::Clipboard>,
    /// Names of the copied nodes, for the system clipboard.
    clipboard_text: Option<String>,
    /// A panel shown over the whole window.
    maximized: Option<Tab>,
    hovered_tab: Option<Tab>,
    closed_tabs: Vec<Tab>,
    visited: Vec<Tab>,
    visited_at: usize,
    /// Credentials of the assistant, looked up when the panel is first shown.
    ai_auth: Option<Result<crate::ai::claude::Auth, String>>,
    /// The provider and endpoint the assistant's conversation runs on.
    ai_agent_for: Option<(usize, crate::ai::openai::Endpoint)>,
    /// A question for the assistant from the screenshot mode, sent on the next frame.
    pub(crate) shot_ask: Option<String>,
    shot_asked: bool,
}

/// Initial topology only. The first draw adapts the sizes to the viewport in logical points.
fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::SceneView, Tab::Viewport]);
    let tree = dock.main_surface_mut();
    // The inspector keeps the full window height. Narrow layouts move
    // Hierarchy beside Project without moving any document or tool tabs.
    let [authoring, _inspector] = tree.split_right(NodeIndex::root(), 0.76, vec![Tab::Inspector]);
    let [center, _hierarchy] = tree.split_left(authoring, 0.22, vec![Tab::Hierarchy]);
    tree.split_below(center, 0.76, vec![Tab::Explorer, Tab::Console, Tab::Problems, Tab::History]);
    dock
}

/// Whether a tab is the visible one of its leaf. A tab behind another (or in a collapsed leaf) is not drawn, and a
/// panel that is not drawn must not cost anything.
fn tab_visible(dock: &DockState<Tab>, tab: &Tab) -> bool {
    let Some(path) = dock.find_tab(tab) else { return false };
    let Some(surface) = dock.get_surface(path.surface) else { return false };
    surface[path.node].get_leaf().is_some_and(|leaf| leaf.active == path.tab && !leaf.collapsed)
}

/// The scene a project opens with: `scenes/main.scene`, else the first `.scene` found near the top of the game.
fn first_scene(root: &Path) -> Option<PathBuf> {
    let main = root.join("scenes").join("main.scene");
    if main.is_file() {
        return Some(main);
    }
    let mut found: Vec<PathBuf> = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if depth < 2 && !name.starts_with('.') && !matches!(name.as_str(), "dist" | "target" | "screenshots" | "docs") {
                    dirs.push((p, depth + 1));
                }
            } else if p.extension().is_some_and(|x| x == "scene") {
                found.push(p);
            }
        }
    }
    found.sort();
    found.into_iter().next()
}

impl Workspace {
    pub fn open(project: Project, settings: &Settings, toasts: &mut Toasts) -> Self {
        let local = crate::project_state::Store::load(&project.root);
        let state = &local.state;
        let extensions = crate::extensions::Extensions::open(&project.root, state.extensions, &state.extension_settings);
        let mut ws = Self {
            explorer: Explorer::new(&project.root, &project.title),
            game: GameSession::new(&project.root),
            viewport: Viewport::new(&project.entry),
            assets: AssetPreviews::default(),
            dock: default_layout(),
            geometry: drawer::Geometry::default(),
            layout_fit: None,
            play_key: settings.play_key,
            before_play: None,
            recent_work: None,
            dock_lang: None,
            docs: Documents::default(),
            console: Console::default(),
            problems: Problems::default(),
            profiler: ProfilerPanel::new(),
            watcher: None,
            dialog: None,
            focus_dialog: false,
            active_doc: None,
            clock: Instant::now(),
            watcher_started: false,
            scene: None,
            hierarchy: HierarchyPanel::default(),
            inspector: InspectorPanel::default(),
            scene_view: SceneView::new(),
            material_preview: preview::material::MaterialPreview::default(),
            animation_preview: preview::anim::AnimationPreview::default(),
            particle_preview: preview::particles::ParticlePreview::default(),
            failed_nodes: std::collections::HashSet::new(),
            scene_focus: false,
            live_behind: false,
            // Screenshot runs keep their drafts apart: a review must not offer to restore the last run's edits.
            drafts: if std::env::var_os("SPARK_EDITOR_SCREENSHOT").is_some() {
                Drafts::at(Some(std::env::temp_dir().join(format!("spark-editor-shot-drafts-{}", std::process::id()))))
            } else {
                Drafts::new()
            },
            drafted: 0,
            palette: Palette::default(),
            search: Default::default(),
            history: Default::default(),
            sequencer: Default::default(),
            state_graph: Default::default(),
            extensions,
            extensions_asked: false,
            git: git::GitPanel::default(),
            collab: Default::default(),
            follow_to: None,
            collab_steps: Default::default(),
            collab_since: None,
            packages: packages::PackagesPanel::default(),
            debugger: debugger::ScriptDebugger::new(&local.state.debugger),
            debug_return: false,
            local,
            marks_due: false,
            clipboard: None,
            clipboard_text: None,
            maximized: None,
            hovered_tab: None,
            closed_tabs: Vec::new(),
            visited: Vec::new(),
            visited_at: 0,
            assistant: Default::default(),
            ai_auth: None,
            ai_agent_for: None,
            shot_ask: None,
            shot_asked: false,
            project,
        };
        if let Some(endpoint) = &settings.ai_endpoint {
            ws.assistant.endpoint = endpoint.clone();
            if endpoint.key().is_some() && ws.assistant.provider == 0 && std::env::var("ANTHROPIC_API_KEY").is_err() {
                ws.assistant.provider = 1;
            }
        }
        // Files of the last session, else the entry script.
        let root = ws.project.root.clone();
        let recent = settings.recent(&root).cloned().unwrap_or_default();
        ws.restore_layout(recent.layout);
        ws.explorer.restore_browser(&recent.browser);
        for rel in &recent.open_files {
            let path = root.join(rel);
            if path.is_file() {
                ws.open_file(&path, None, toasts);
            }
        }
        match recent.active_file.map(|a| root.join(a)).filter(|p| p.is_file()) {
            Some(active) => ws.open_file(&active, None, toasts),
            None if ws.active_doc.is_none() => {
                let entry = ws.project.entry.clone();
                ws.open_file(&entry, None, toasts);
            }
            None => {}
        }
        // A crash before the first profile Save leaves no file for the explorer to open.
        let profile = root.join(spark_project::import_profile::FILE);
        if !profile.exists() && ws.drafts.read_scene(&profile, SceneDraftKind::Text, None).is_some() {
            ws.open_file(&profile, None, toasts);
        }
        if let Some(scene) = first_scene(&root) {
            ws.open_scene(&scene, toasts);
        }
        ws.console.push(editor_line(JobKind::Run, Level::Info, tf("workspace.opened", &[("path", &root.display())]), &ws.clock));
        ws
    }

    /// Only the wizard knows this is a freshly generated level. Never infer a
    /// template from a file name when users open their own projects or drafts.
    pub(crate) fn start_template(&mut self, template: spark_project::template::Template, settings: &mut Settings, toasts: &mut Toasts) {
        use spark_project::template::Template;

        if self.dialog.is_some() {
            return;
        }
        match template {
            Template::D3 => {
                if let Some(doc) = &self.scene
                    && doc.path() == self.project.root.join("scenes/main.scene")
                    && let Some(id) = doc.roots().into_iter().find(|id| id.as_str() == "crate")
                {
                    self.show_tab(Tab::Inspector);
                    self.handle(Action::SceneSelect(id), settings, toasts);
                }
            }
            _ => self.open_startup_file(&self.project.root.join("main.luau"), toasts),
        }
    }

    /// An explicit file wins over the restored session. Resolve it back into the
    /// project's spelling (on Windows canonical paths use a verbatim prefix).
    /// Unsupported files get selected, never handed to an external application.
    pub(crate) fn open_startup_file(&mut self, path: &Path, toasts: &mut Toasts) {
        let (Ok(root), Ok(file)) = (self.project.root.canonicalize(), path.canonicalize()) else { return };
        let Ok(relative) = file.strip_prefix(root) else { return };
        let target = self.project.root.join(relative);
        self.explorer.locate(&target);
        self.show_tab(Tab::Explorer);
        if explorer::is_text_file(&target) || assets::kind(&target).is_some() {
            self.open_file(&target, None, toasts);
        }
    }

    /// Sets the window up for a screenshot (`SPARK_EDITOR_SHOT_STATE`).
    pub(crate) fn prepare_shot(&mut self, step: &str, settings: &mut Settings, toasts: &mut Toasts) {
        // Steps after one about the session wait for it in their turn.
        if step.starts_with("collab") || !self.collab_steps.is_empty() {
            self.collab_steps.push_back(step.to_owned());
            return;
        }
        match step {
            "start" => self.show_tab(Tab::Start),
            "new_file" => {
                self.handle(Action::NewFile(self.project.root.clone()), settings, toasts);
            }
            step if step.starts_with("new_map:") => {
                let mut form = tilemap::create::Form::new(self.project.root.clone());
                form.preset(&step["new_map:".len()..]);
                self.open_dialog(Dialog::NewMap(Box::new(form)));
            }
            "new_folder" => {
                self.handle(Action::NewFolder(self.project.root.clone()), settings, toasts);
            }
            "palette" => self.palette.open(palette::Mode::Commands),
            "insert" => self.palette.open(palette::Mode::Insert),
            "game" => self.show_tab(Tab::Viewport),
            "game_phone" => {
                self.show_tab(Tab::Viewport);
                self.viewport.preview_phone();
            }
            "game_focus" => {
                self.show_tab(Tab::Viewport);
                self.viewport.maximized = true;
            }
            step if step == "components" || step.starts_with("components:") => {
                self.handle(Action::AddComponent, settings, toasts);
                if let Some(query) = step.strip_prefix("components:") {
                    self.inspector.filter_components(query);
                }
            }
            "tree" => self.show_tab(Tab::Hierarchy),
            "preferences" => {
                self.handle(Action::Settings, settings, toasts);
            }
            "project_settings" | "project_settings:package" => {
                self.handle(Action::ProjectSettings, settings, toasts);
                if step.ends_with(":package")
                    && let Some(Dialog::ProjectSettings(options)) = &mut self.dialog
                {
                    options.show_package();
                }
            }
            "layouts" => {
                self.handle(Action::ManageLayouts, settings, toasts);
            }
            "drawer_tall" => self.resize_drawer(300),
            "drawer_folded" => self.fold_drawer(true),
            "drawer_project" | "drawer_tree" | "drawer_short" => {
                self.restore_layout(crate::settings::WorkspaceLayout {
                    tree_view: step == "drawer_tree",
                    drawer_height: if step == "drawer_short" { 100 } else { 0 },
                    ..Default::default()
                });
                self.show_tab(Tab::Explorer);
            }
            "export_plan" => {
                self.handle(Action::PreviewExport, settings, toasts);
            }
            "profiler" | "profiler_gpu" | "profiler_render" => {
                self.profiler.show_render = step == "profiler_render";
                self.profiler.profile_gpu = step == "profiler_gpu";
                self.show_tab(Tab::Profiler);
            }
            "state_graph" => {
                if let Some(doc) = &mut self.scene {
                    let id = doc.world.scene.iter().find(|(_, o)| o.animator.is_some()).and_then(|(id, _)| doc.id_of(id));
                    doc.set_selection(id.into_iter().collect());
                }
                self.show_tab(Tab::StateGraph);
            }
            step if step == "timeline" || step.starts_with("timeline:") => {
                if let Some(doc) = &mut self.scene {
                    let id = doc.world.scene.iter().find(|(_, o)| o.sequence.is_some()).and_then(|(id, _)| doc.id_of(id));
                    doc.set_selection(id.into_iter().collect());
                }
                self.sequencer.show(step.strip_prefix("timeline:").and_then(|s| s.parse().ok()).unwrap_or(0.));
                self.show_tab(Tab::Timeline);
            }
            step if step.starts_with("tilemap:")
                || step.starts_with("asset:")
                || step.starts_with("interface:")
                || step.starts_with("graph:")
                || step.starts_with("data:") =>
            {
                let Some((kind, relative)) = step.split_once(':') else { return };
                // `interface:file#id` also selects an element, `data:file#row.column` a cell.
                let (relative, element) = relative.split_once('#').unwrap_or((relative, ""));
                let path = self.project.root.join(relative);
                if let Ok(file) = path.canonicalize()
                    && self.project.root.canonicalize().is_ok_and(|root| file.starts_with(root))
                    && match kind {
                        "tilemap" => tilemap::is_map(&file),
                        "interface" => interface::is_interface(&file),
                        "data" => data_table::is_data(&file),
                        "graph" => shader_graph::is_graph(&file),
                        "asset" => assets::kind(&file).is_some(),
                        _ => false,
                    }
                {
                    self.open_file(&path, None, toasts);
                    if let Some(doc) = self.docs.iter_mut().find(|doc| !element.is_empty() && doc.path == path) {
                        doc.select_element(element);
                    }
                }
            }
            "play" | "first_frame" | "external" => {
                // Exercise the toolbar path, including real launch failures and mutual exclusion.
                // Never let a screenshot silently save a recovered draft.
                if self.scene.as_ref().is_some_and(SceneDocument::is_dirty) || self.docs.iter().any(documents::Document::is_dirty) {
                    log::warn!("cannot start a screenshot run with unsaved edits");
                    return;
                }
                if step == "first_frame" {
                    self.handle(Action::FirstFrame, settings, toasts);
                } else if step == "play" {
                    self.handle(Action::TogglePlay, settings, toasts);
                } else {
                    self.handle(Action::Run, settings, toasts);
                    self.show_tab(Tab::Debug);
                }
            }
            step if step.starts_with("watch:") && self.viewport.is_starting_play() => {
                self.viewport.prepare_watch(step["watch:".len()..].trim());
                self.show_tab(Tab::Debug);
            }
            "debug" => self.show_tab(Tab::Debug),
            step if step.starts_with("extensions") || step.starts_with("panel:") || step.starts_with("command:") => {
                self.extension_step(step);
            }
            "debugger" => self.show_tab(Tab::Debugger),
            "git" => self.show_tab(Tab::Git),
            "packages" => self.show_tab(Tab::Packages),
            step if step.starts_with("packages:") => {
                self.show_tab(Tab::Packages);
                self.packages.choose(&step[9..]);
            }
            step if step.starts_with("git:") => {
                self.show_tab(Tab::Git);
                let mut actions = Vec::new();
                self.git.show_for_shot(&step[4..], &mut actions);
                for action in actions {
                    if let Action::Git(task) = action {
                        self.git_task(task, toasts);
                    }
                }
            }
            // `debug:break:<file>:<line>` and others, see `ScriptDebugger::prepare_shot`.
            step if step.starts_with("debug:") => self.debugger.prepare_shot(&step["debug:".len()..]),
            "problems" => self.show_tab(Tab::Problems),
            "console" => self.show_tab(Tab::Console),
            "check" if !self.has_unsaved() => {
                self.handle(Action::Check, settings, toasts);
            }
            "assistant" => self.show_tab(Tab::Assistant),
            "assistant_demo" => {
                self.show_tab(Tab::Assistant);
                self.assistant.demo();
            }
            "undo" => self.undo_assistant_turn(),
            "script" => {
                let tab = self.active_doc.clone().map(Tab::Doc).unwrap_or(Tab::Start);
                self.show_tab(tab);
            }
            "brush" => {
                if let Some(target) = self.scene.as_mut().and_then(|doc| self.inspector.brush_for_shot(doc))
                    && let Err(error) = self.open_terrain_brush(target)
                {
                    log::warn!("terrain preview unavailable: {error}");
                }
            }
            // `solid:<object>:<draw|faces|points|knife>`
            step if step.starts_with("solid:") => {
                let mut parts = step.split(':').skip(1);
                let (name, tool) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let Some(doc) = &mut self.scene else { return };
                let rows = crate::scene::hierarchy::build_rows(doc, |_, _| true);
                if let Some(row) = rows.iter().find(|r| doc.display_name(&r.id) == name) {
                    doc.select(row.id.clone());
                }
                if let Err(e) = self.scene_view.shape_for_shot(doc, tool) {
                    log::warn!("solid: {e}");
                }
            }
            // `build:<object>:<paint|box|erase>[:done]`
            step if step.starts_with("build:") => {
                let mut parts = step.split(':').skip(1);
                let (name, tool, done) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().is_some());
                let Some(doc) = &mut self.scene else { return };
                let rows = crate::scene::hierarchy::build_rows(doc, |_, _| true);
                let Some(row) = rows.iter().find(|r| doc.display_name(&r.id) == name) else { return };
                doc.select(row.id.clone());
                if let Err(e) = self.scene_view.build_for_shot(doc, tool, done) {
                    log::warn!("build: {e}");
                }
            }
            // `paint:<object>:<tool>[:done]`
            step if step.starts_with("paint:") => {
                let mut parts = step.split(':').skip(1);
                let (name, tool, done) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().is_some());
                let Some(doc) = &mut self.scene else { return };
                let rows = crate::scene::hierarchy::build_rows(doc, |_, _| true);
                let Some(row) = rows.iter().find(|r| doc.display_name(&r.id) == name) else { return };
                doc.select(row.id.clone());
                if let Err(e) = self.scene_view.paint_for_shot(doc, tool, done) {
                    log::warn!("paint: {e}");
                }
            }
            step if step.starts_with("import:") => {
                let root = &self.project.root;
                let files: Vec<_> =
                    step[7..].split('|').filter_map(|path| engine::vfs::jail(root, path).ok()).filter(|path| path.is_file()).collect();
                if !files.is_empty() {
                    let dir = root.join("assets");
                    self.handle(Action::ImportAssets { dir, files }, settings, toasts);
                }
            }
            "terrain" => {
                if let Some(doc) = &mut self.scene
                    && let Some(row) = crate::scene::hierarchy::build_rows(doc, |_, _| true)
                        .into_iter()
                        .find(|row| doc.object(&row.id).is_some_and(|o| doc.world.scene[o].terrain_spec.is_some()))
                {
                    doc.select(row.id.clone());
                    self.hierarchy.reveal(doc, &row.id);
                    self.scene_view.focus(doc, &row.id);
                    self.inspector.show_terrain(doc);
                    self.scene_focus = true;
                    self.show_tab(Tab::SceneView);
                    self.show_tab(Tab::Inspector);
                }
            }
            "material_workbench" => self.show_tab(Tab::MaterialPreview),
            "particles:burst" => {
                if let Some(doc) = &mut self.scene
                    && let Some(row) = crate::scene::hierarchy::build_rows(doc, |_, _| true)
                        .into_iter()
                        .find(|row| doc.object(&row.id).is_some_and(|id| doc.world.scene[id].emitter.is_some()))
                {
                    doc.select(row.id.clone());
                    self.hierarchy.reveal(doc, &row.id);
                    self.particle_preview.prepare_shot(doc);
                }
                self.show_tab(Tab::ParticlePreview);
            }
            step if step.starts_with("rig:") => {
                if let Some(doc) = &mut self.scene
                    && let Ok(path) = engine::vfs::jail(doc.root(), &step[4..])
                {
                    self.animation_preview.preview_model(doc, &path);
                    self.show_tab(Tab::AnimationPreview);
                }
            }
            "animation" | "animation:reverse" => {
                if let Some(doc) = &mut self.scene {
                    // Show an actual authored track if one exists. Do not insert a rig,
                    // start the game or create an edit just to prepare a screenshot.
                    if let Some(row) = crate::scene::hierarchy::build_rows(doc, |_, _| true).into_iter().find(|row| {
                        doc.object(&row.id)
                            .is_some_and(|id| doc.world.scene[id].animator.is_some() && doc.world.animator.instance(id).is_some())
                    }) {
                        doc.select(row.id.clone());
                        self.hierarchy.reveal(doc, &row.id);
                        self.animation_preview.prepare_shot(doc, step == "animation:reverse");
                    }
                }
                self.show_tab(Tab::AnimationPreview);
            }
            step if step.starts_with("inspect:") => {
                if let Some(doc) = &mut self.scene {
                    self.inspector.preview_section(doc, &step[8..]);
                }
            }
            step if step.starts_with("cmd:") => {
                if let Some(spec) = crate::keys::COMMANDS.iter().find(|spec| spec.id == &step[4..]) {
                    self.run_command(spec.cmd, settings, toasts);
                }
            }
            step if step.starts_with("pick:") => {
                // Names separated by `+`.
                if let Some(doc) = &mut self.scene {
                    let names: Vec<&str> = step[5..].split('+').collect();
                    let rows = crate::scene::hierarchy::build_rows(doc, |_, _| true);
                    let ids = rows.into_iter().map(|r| r.id).filter(|id| names.contains(&doc.name(id).as_str())).collect();
                    doc.set_selection(ids);
                }
            }
            "select" => {
                if let Some(doc) = &mut self.scene {
                    let rows = crate::scene::hierarchy::build_rows(doc, |_, _| true);
                    let mesh = rows.iter().find(|r| doc.node_kind(&r.id) == crate::scene::document::NodeKind::Mesh);
                    if let Some(row) = mesh.or(rows.first()) {
                        doc.select(row.id.clone());
                    }
                }
            }
            other => log::warn!("unknown screenshot step '{other}'"),
        }
    }

    /// The screenshot mode waits for loading, profiling warmup or an assistant response.
    pub(crate) fn shot_waiting(&self, warm_up: bool) -> bool {
        !self.collab_steps.is_empty()
            || (tab_visible(&self.dock, &Tab::Viewport) && self.viewport.is_starting_play())
            || (warm_up
                && tab_visible(&self.dock, &Tab::Viewport)
                && self.viewport.play_active()
                && !self.viewport.is_paused()
                && (!self.viewport.has_fps_sample() || (tab_visible(&self.dock, &Tab::Profiler) && self.profiler.warming_up())))
            || (self.game.is_running() && self.game.fps().is_none() && !self.debugger.paused())
            || self.game.is_checking()
            || self.debugger.shot_waiting()
            || matches!(&self.dialog, Some(Dialog::ExportPlan(preview)) if preview.loading())
            || self.active_doc.as_deref().is_some_and(|path| {
                tab_visible(&self.dock, &Tab::Doc(path.to_owned())) && self.docs.get(path).is_some_and(documents::Document::tiles_loading)
            })
            || self.shot_ask.is_some()
            || (self.shot_asked && (self.assistant.is_busy() || self.assistant.has_pending()))
    }

    pub fn title(&self) -> &str {
        &self.project.title
    }

    pub(crate) fn has_open_scene(&self) -> bool {
        self.scene.is_some()
    }

    pub(crate) fn rendered_scene(&self) -> bool {
        self.has_open_scene() && self.scene_view.rendered_scene()
    }

    fn pending_brush(&self) -> bool {
        matches!(&self.dialog, Some(Dialog::TerrainBrush(brush)) if brush.pending())
    }

    /// Puts brush strokes of the scene view into the document. `false` when they could not be stored.
    pub(super) fn finish_paint(&mut self, toasts: &mut Toasts) -> bool {
        let Some(doc) = &mut self.scene else { return true };
        match self.scene_view.finish_paint(doc) {
            Ok(()) => true,
            Err(e) => {
                toasts.error(e);
                false
            }
        }
    }

    pub(super) fn editing_scene(&self) -> bool {
        self.inspector.editing() || self.hierarchy.editing()
    }

    /// One list for exit and launch review. Include a field that could not
    /// be committed even if the scene's saved revision is still current.
    fn pending_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<_> = self.docs.iter().filter(|d| d.is_dirty()).map(|d| d.path.clone()).collect();
        if let Some(scene) = self
            .scene
            .as_ref()
            .filter(|s| s.is_dirty() || self.editing_scene() || self.scene_view.paint_pending() || self.material_preview.pending())
        {
            files.push(scene.path().to_owned());
        }
        files.sort();
        files.dedup();
        files
    }

    pub(crate) fn pending_summary(&self) -> Vec<String> {
        let mut items: Vec<_> =
            self.pending_files().iter().map(|p| p.strip_prefix(&self.project.root).unwrap_or(p).display().to_string()).collect();
        if self.pending_brush() {
            items.push(t("heightmap.review").to_owned());
        }
        if self.editing_scene() {
            items.push(t("studio.pending").to_owned());
        }
        items
    }

    pub fn has_unsaved(&self) -> bool {
        self.editing_scene()
            || self.pending_brush()
            || self.material_preview.pending()
            || self.scene_view.paint_pending()
            || self.docs.any_dirty()
            || self.scene.as_ref().is_some_and(SceneDocument::is_dirty)
    }

    /// Saves the scene document. `false` when it could not be written (the reason is shown).
    fn save_scene(&mut self, toasts: &mut Toasts) -> bool {
        let Some(doc) = &mut self.scene else { return true };
        match doc.save() {
            Ok(()) => {
                for w in doc.warnings.clone() {
                    toasts.warning(w);
                }
                self.drafts.remove_scene(doc.path(), SceneDraftKind::Visual);
                let path = doc.path().to_owned();
                self.extensions.saved(&path, Some(doc));
                self.tell_saved();
                true
            }
            Err(e) => {
                let conflict = doc.conflict;
                toasts.error(tf("scene.save_failed", &[("error", &e)]));
                if doc.is_dirty()
                    && let Ok((text, _)) = doc.file_text()
                {
                    match self.drafts.write_scene(doc.path(), SceneDraftKind::Visual, &text, doc.disk_revision(), true) {
                        Ok(()) => self.drafted = doc.revision(),
                        Err(e) => toasts.error(tf("scene.draft_failed", &[("error", &e)])),
                    }
                }
                if conflict {
                    self.open_dialog(Dialog::SceneConflict);
                }
                false
            }
        }
    }

    /// Opens a `.scene` / `.prefab` as the scene document (the caller dealt with unsaved changes of the old one).
    fn open_scene(&mut self, path: &Path, toasts: &mut Toasts) {
        match SceneDocument::open(&self.project.root, path) {
            Ok(doc) => self.show_scene(doc, toasts),
            Err(e) => toasts.error(e),
        }
    }

    fn show_scene(&mut self, doc: SceneDocument, toasts: &mut Toasts) {
        for w in &doc.warnings {
            toasts.warning(w.clone());
        }
        let draft = self.drafts.read_scene(doc.path(), SceneDraftKind::Visual, doc.disk_revision());
        self.drafted = doc.revision();
        self.scene = Some(doc);
        if let Some(draft) = draft {
            self.open_dialog(Dialog::SceneDraft { draft });
        } else if matches!(self.dialog, Some(Dialog::SceneDraft { .. })) {
            // An explicit startup file can supersede the default scene before the first frame.
            // Do not ask about its recovery under the new scene's name, or delete it.
            self.dialog = None;
            self.focus_dialog = false;
        }
        self.hierarchy = HierarchyPanel::default();
        self.inspector = InspectorPanel::default();
        self.failed_nodes.clear();
        self.load_marks();
        self.show_tab(Tab::SceneView);
    }

    pub(super) fn manifest_saved(&mut self, parsed: Result<spark_project::Manifest, String>, toasts: &mut Toasts) {
        match parsed {
            Ok(manifest) => {
                self.project.title = manifest.display_title(&self.project.root);
                self.project.manifest = manifest;
                self.explorer.set_title(&self.project.title);
            }
            Err(error) => toasts.warning(crate::i18n::tf("project.bad_manifest", &[("error", &error)])),
        }
    }

    /// Saves the scene and every code file. `false` when something could not be written: whatever wanted to go on
    /// (close, quit, run, build) must stop then.
    pub fn save_all(&mut self, toasts: &mut Toasts) -> bool {
        if self.editing_scene() {
            toasts.warning(t("studio.pending"));
            return false;
        }
        if self.pending_brush() {
            toasts.warning(crate::i18n::t("heightmap.review"));
            return false;
        }
        if self.material_preview.pending() {
            self.show_tab(Tab::MaterialPreview);
            toasts.warning(crate::i18n::t("surface_study.review"));
            return false;
        }
        let mut written = Vec::new();
        let mut failed = Vec::new();
        let display = |p: &std::path::Path, root: &std::path::Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
        // Avoid partial writes for conflicts already known at the start of Save All.
        // Each writer still rechecks its revision at the actual commit point.
        let mut waiting = Vec::new();
        if let Some(scene) = self.scene.as_mut().filter(|s| s.is_dirty()) {
            let file = display(scene.path(), &self.project.root);
            if scene.conflict || scene.changed_on_disk() {
                scene.conflict = true;
                failed.push(file);
            } else {
                waiting.push(file);
            }
        }
        for doc in self.docs.iter_mut().filter(|d| d.is_dirty()) {
            let file = display(&doc.path, &self.project.root);
            if doc.conflict || engine::file_tx::read_revision(&doc.path).is_ok_and(|now| now != doc.disk_version()) {
                doc.conflict = true;
                failed.push(file);
            } else {
                waiting.push(file);
            }
        }
        if !failed.is_empty() {
            self.write_drafts();
            let report = format!(
                "{} · {}\n{} · {}",
                t("studio.conflict"),
                failed.join(", "),
                t("studio.waiting"),
                if waiting.is_empty() { "—".to_owned() } else { waiting.join(", ") }
            );
            self.console.push(editor_line(JobKind::Run, Level::Error, report.clone(), &self.clock));
            toasts.error(report);
            if self.dialog.is_none() && self.scene.as_ref().is_some_and(|s| s.conflict && s.is_dirty()) {
                self.open_dialog(Dialog::SceneConflict);
            }
            return false;
        }
        if let Some(scene) = self.scene.as_ref().filter(|s| s.is_dirty()) {
            let file = display(scene.path(), &self.project.root);
            if self.save_scene(toasts) {
                written.push(file);
            } else {
                failed.push(file);
            }
        }
        let manifest_path = self.project.root.join(spark_project::manifest::FILE);
        let mut saved_manifest = None;
        for doc in self.docs.iter_mut().filter(|d| d.is_dirty()) {
            if let Err(e) = doc.save_with_recovery(&self.drafts) {
                toasts.error(e);
                failed.push(display(&doc.path, &self.project.root));
                continue;
            }
            written.push(display(&doc.path, &self.project.root));
            if doc.path == manifest_path {
                saved_manifest = Some(spark_project::Manifest::parse(&doc.text));
            }
        }
        if let Some(parsed) = saved_manifest {
            self.manifest_saved(parsed, toasts);
        }
        if !failed.is_empty() {
            self.write_drafts();
            let report = format!("{} · {}\n{} · {}", t("studio.saved"), written.join(", "), t("studio.failed"), failed.join(", "));
            self.console.push(editor_line(JobKind::Run, Level::Error, report.clone(), &self.clock));
            toasts.error(report);
        }
        failed.is_empty()
    }

    /// Writes what is unsaved as drafts (for the case that the editor does not get to ask).
    pub fn write_drafts(&mut self) {
        for doc in self.docs.iter().filter(|d| d.is_dirty()) {
            if let Err(e) = doc.write_draft(&self.drafts, false) {
                log::warn!("draft: {e}");
            }
        }
        if let Some(doc) = self.scene.as_mut().filter(|d| d.is_dirty() && d.revision() != self.drafted)
            && let Ok((text, _)) = doc.file_text()
        {
            match self.drafts.write_scene(doc.path(), SceneDraftKind::Visual, &text, doc.disk_revision(), false) {
                Ok(()) => self.drafted = doc.revision(),
                Err(e) => log::warn!("draft: {e}"),
            }
        }
    }

    /// The user chose not to save: nothing is offered next time.
    pub fn discard_drafts(&self) {
        for doc in self.docs.iter() {
            doc.remove_draft(&self.drafts);
        }
        if let Some(doc) = &self.scene {
            self.drafts.remove_scene(doc.path(), SceneDraftKind::Visual);
        }
    }

    /// Stores the open files (relative to the project) for the next session.
    pub fn remember(&self, settings: &mut Settings) {
        let root = &self.project.root;
        let rel = |p: &Path| p.strip_prefix(root).map(Path::to_path_buf).ok();
        let open: Vec<PathBuf> = self
            .dock
            .iter_all_tabs()
            .filter_map(|(_, tab)| match tab {
                Tab::Doc(p) | Tab::Asset(p) => rel(p),
                _ => None,
            })
            .collect();
        let active = self.active_doc.as_deref().and_then(rel);
        settings.remember_files(root, open, active);
        if let Some(recent) = settings.recent.iter_mut().find(|r| r.path == *root) {
            recent.layout = self.layout_preferences();
            recent.browser = self.explorer.browser_preferences();
        }
    }
}
