//! Game viewport on egui's GPU device. Simply opening Game renders the current
//! document camera, never a script. An explicit snapshot runs start + one frame
//! on a worker; subsequent file changes mark it stale rather than running code.
//! Play always owns a fresh session. Temporary inspection is opt-in and never
//! writes its camera back to the authored scene or the simulation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Pos2, Rect, RichText};
use eframe::egui_wgpu::{self, wgpu};
use engine::script::ScriptGame;
use engine::{Camera, FrameProfile, Game, Key as SKey, MouseButton as SButton, ObjectId, Quat, Renderer, Vec2, Vec3, World, run_frame};
use spark_devtools::{ObjectInfo, Stats};
use spark_project::manifest::Manifest;

use crate::i18n::{t, tf};
use crate::process::{JobKind, Level, LogLine, editor_line, find_location};
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

use super::{Action, Tab, game};

mod watch;

/// The view the engine draws into (same as a window surface: sRGB).
const VIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const EDIT_DT: f32 = 1.0 / 60.0;
/// `Instant` pairs measured once per profiled game, so the report states the profiler's own cost instead of guessing.
const PROFILE_CALIBRATION: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Live document camera or an explicit script snapshot. No automatic ticks.
    Edit,
    Play,
    /// Play state kept; inspection stays opt-in.
    Pause,
}

pub enum ViewportEvent {
    /// The project manifest or a script failed (`Some`) or is fine again (`None`).
    Error(Option<String>),
    /// The game or the engine panicked inside the editor; the game was stopped (text is ready to show).
    Panicked(String),
    /// A user pinned an object or a sampled world coordinate crossed its threshold.
    Watch { paused: bool },
}

/// Longest a script call may run in the viewport before the watchdog raises a script error.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Runs `f`; a panic becomes `Err(message)` instead of unwinding into the editor UI.
/// (The editor never installs the engine's MessageBox panic hook: that is only done by `App::new`.)
pub(crate) fn run_guarded<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    engine::panics::caught(f)
}

struct Target {
    _texture: wgpu::Texture,
    /// sRGB view the engine renders into.
    view: wgpu::TextureView,
    /// egui's handle (an `Rgba8Unorm` view of the same texture: egui works in gamma space).
    id: egui::TextureId,
    size: (u32, u32),
}

struct Session {
    game: ScriptGame,
    world: World,
}

/// A session made on the build thread, handed to the UI thread.
struct Built(Session);

// SAFETY: `ScriptGame` is not `Send` only because of the `Rc`s and the Luau state inside it. The build thread makes the
// whole session, keeps no reference into it (no clone of any of those `Rc`s survives the build closure) and sends it
// as one value; afterwards only the UI thread touches it. The thread-locals of the engine hold per-call counters
// that are reset at the start of every call. `World` itself is `Send`.
#[allow(unsafe_code)] // the one place: see the SAFETY note above
unsafe impl Send for Built {}

enum BuildError {
    Manifest(String),
    Panic(String),
}

/// A build running on the worker thread.
struct Pending {
    rx: std::sync::mpsc::Receiver<Result<Built, BuildError>>,
    /// The new session owns its launch intent. A late worker must never pause the next game.
    mode: Mode,
}

/// Who owns the mouse cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    None,
    /// RMB held: fly-camera look; the cursor is kept at `anchor`.
    /// `last`: where the cursor was put back to; `None` until the first motion (that one is skipped:
    /// it may still be the jump of the first warp).
    Look {
        anchor: Pos2,
        last: Option<Pos2>,
    },
    /// The game asked for `input.lock_mouse` (first-person look); kept at the panel center.
    Game {
        anchor: Pos2,
        last: Option<Pos2>,
    },
}

/// The editor camera.
#[derive(Clone, Copy, Debug)]
struct FlyCam {
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    /// Meters per second.
    speed: f32,
}

impl Default for FlyCam {
    fn default() -> Self {
        Self { pos: Vec3::new(0.0, 3.0, 8.0), yaw: 0.0, pitch: -0.35, speed: 6.0 }
    }
}

impl FlyCam {
    fn from_camera(c: &Camera, speed: f32) -> Self {
        let f = c.forward();
        Self { pos: c.position, yaw: (-f.x).atan2(-f.z), pitch: f.y.clamp(-1.0, 1.0).asin(), speed }
    }

    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }

    fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }

    fn right(&self) -> Vec3 {
        self.rotation() * Vec3::X
    }

    fn up(&self) -> Vec3 {
        self.rotation() * Vec3::Y
    }
}

/// Read-only side panels for script-only projects. Keep generational handles, never serialized
/// copies of the game or editor node ids. Only visible rows read names; a selected pose is live.
#[derive(Default)]
struct PlayTree {
    level: u64,
    watches: watch::Watches,
    scanned: Option<(u64, Instant)>,
    rows: Vec<(ObjectId, usize)>,
    toggled: HashSet<ObjectId>,
    selected: Option<ObjectId>,
    query: String,
    count: usize,
}

impl PlayTree {
    fn expanded(&self, id: ObjectId, depth: usize) -> bool {
        (depth == 0) != self.toggled.contains(&id)
    }

    fn refresh(&mut self, world: &World) {
        let level = world.level().generation;
        if self.level != level {
            *self = Self { level, ..Default::default() };
        }
        let scene = &world.scene;
        if self.selected.is_some_and(|id| !scene.contains(id)) {
            self.selected = None;
        }
        // Moving physics objects change scene.revision() every frame, but the tree is a tool.
        // Like the external Live Scene, scan at most four times per second while it's changing.
        if self.scanned.is_some_and(|(revision, time)| revision == scene.revision() || time.elapsed() < Duration::from_millis(250)) {
            return;
        }
        self.toggled.retain(|id| scene.contains(*id));
        self.rows.clear();
        self.count = scene.objects().count();
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            let mut pending: Vec<_> = scene.roots().into_iter().rev().map(|id| (id, 0)).collect();
            while let Some((id, depth)) = pending.pop() {
                let Some(obj) = scene.get(id).filter(|o| !o.is_transient()) else {
                    continue;
                };
                self.rows.push((id, depth));
                if self.expanded(id, depth) {
                    pending.extend(obj.child_ids().iter().rev().map(|&child| (child, depth + 1)));
                }
            }
        } else {
            self.rows.extend(scene.objects().filter_map(|(id, obj)| {
                let hit = if obj.name.is_empty() {
                    format!("#{}", id.index()).contains(&query)
                } else {
                    obj.name.to_lowercase().contains(&query)
                };
                hit.then_some((id, 0))
            }));
        }
        self.scanned = Some((scene.revision(), Instant::now()));
    }

    fn ui(&mut self, ui: &mut egui::Ui, world: &World) {
        self.refresh(world);
        let panel_id = ui.make_persistent_id(("play-tree", self.level));
        let count = tf("scene.count", &[("count", &self.count)]);
        let changed = game::runtime_filter(ui, panel_id, &mut self.query, count, false);
        let mut scroll =
            egui::ScrollArea::vertical().id_salt(panel_id).auto_shrink(false).min_scrolled_height(ui.spacing().interact_size.y);
        if changed {
            self.scanned = None;
            self.refresh(world);
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let filtered = !self.query.trim().is_empty();
        scroll.show_rows(ui, ui.spacing().interact_size.y, self.rows.len(), |ui, range| {
            for index in range {
                let (id, depth) = self.rows[index];
                let Some(object) = world.scene.get(id) else {
                    // A removed row may still be in the throttled index. Don't shift the click to
                    // the object underneath it or to a new occupant of the same slot.
                    ui.allocate_space(egui::vec2(1.0, ui.spacing().interact_size.y));
                    continue;
                };
                ui.push_id(panel_id.with(id), |ui| {
                    ui.horizontal(|ui| {
                        let branch = !filtered && !object.child_ids().is_empty();
                        let open = branch.then(|| self.expanded(id, depth));
                        if game::tree_gutter(ui, depth, open, filtered) {
                            if !self.toggled.remove(&id) {
                                self.toggled.insert(id);
                            }
                            self.scanned = None;
                        }
                        let kind = if object.body2d.is_some() {
                            icon::BODY_2D
                        } else if object.body.is_some() {
                            icon::BODY
                        } else if object.light.is_some() {
                            icon::POINT_LIGHT
                        } else if object.mesh.is_some() {
                            icon::MODEL
                        } else if branch {
                            icon::FOLDER
                        } else {
                            icon::EMPTY
                        };
                        let name = if object.name.is_empty() { format!("#{}", id.index()) } else { object.name.clone() };
                        let mut text = RichText::new(format!("{kind}  {name}"));
                        if !object.visible {
                            text = text.color(theme::TEXT_DIM).italics();
                        }
                        let selected = self.selected == Some(id);
                        if ui.add(egui::Button::selectable(selected, text).truncate()).on_hover_text(name).clicked() {
                            self.selected = (!selected).then_some(id);
                        }
                    })
                });
            }
        });
    }

    fn selected_object(&self, world: &World) -> Option<ObjectInfo> {
        let id = self.selected.filter(|_| self.level == world.level().generation)?;
        let obj = world.scene.get(id)?;
        Some(ObjectInfo {
            id: id.index(),
            name: obj.name.clone(),
            position: obj.transform.position.to_array().map(Some),
            world_position: world.scene.world_position(id).to_array().map(Some),
            rotation_deg: obj.euler().to_array().map(|a| Some(a.to_degrees())),
            scale: obj.transform.scale.to_array().map(Some),
            ..Default::default()
        })
    }
}

/// Display geometry and game resolution are separate: a phone canvas must still
/// report its native coordinates if the editor only has room for a scaled preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GameFrame {
    #[default]
    Fit,
    Ratio(u16, u16),
    Pixels(u16, u16),
}
impl GameFrame {
    const CHOICES: [Self; 8] = [
        Self::Fit,
        Self::Ratio(16, 9),
        Self::Ratio(4, 3),
        Self::Ratio(1, 1),
        Self::Ratio(9, 16),
        Self::Pixels(1280, 720),
        Self::Pixels(1920, 1080),
        Self::Pixels(720, 1280),
    ];
    fn label(self) -> String {
        match self {
            Self::Fit => t("shell.fit").into(),
            Self::Ratio(x, y) => format!("{x}:{y}"),
            Self::Pixels(x, y) => format!("{x} × {y}"),
        }
    }
    fn fit(self, area: Rect, ppp: f32) -> (Rect, (u32, u32)) {
        let rect = match self {
            Self::Fit => area,
            Self::Ratio(x, y) | Self::Pixels(x, y) => {
                let extent = egui::vec2(f32::from(x), f32::from(y));
                let factor = (area.width() / extent.x).min(area.height() / extent.y).max(0.0);
                Rect::from_center_size(area.center(), extent * factor)
            }
        };
        let pixels = match self {
            Self::Pixels(x, y) => (x.into(), y.into()),
            _ => ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32),
        };
        (rect, pixels)
    }
    fn local(rect: Rect, pixels: (u32, u32), point: Pos2) -> Vec2 {
        let p = point - rect.min;
        Vec2::new(p.x * pixels.0 as f32 / rect.width().max(1.0), p.y * pixels.1 as f32 / rect.height().max(1.0))
    }
}

pub struct Viewport {
    pub(super) maximized: bool,
    output: GameFrame,
    entry: PathBuf,
    gpu: Option<egui_wgpu::RenderState>,
    renderer: Option<Renderer>,
    target: Option<Target>,
    session: Option<Session>,
    play_tree: PlayTree,
    shot_watch: Option<String>,
    /// A build that is still running (a newer one replaces it; the result of the older is thrown away).
    pending: Option<Pending>,
    mode: Mode,
    cam: FlyCam,
    grab: Grab,
    cursor_hidden: bool,
    /// Screen position the cursor is pinned to (Windows).
    os_anchor: Option<(i32, i32)>,
    focused: bool,
    focus_next: bool,
    mute: bool,
    inspecting: bool,
    captured: Option<SystemTime>,
    stale: bool,
    last_frame: Instant,
    last_error: Option<String>,
    gpu_error: Option<String>,
    /// The Profiler panel is open: the running game times its phases (a game built from now on starts with timing on).
    profiling: bool,
    pub(super) profile_gpu: bool,
    pub(super) render_history: super::profiler::RenderHistory,
    events: Vec<ViewportEvent>,
    fps: f32,
    fps_frames: u32,
    fps_timer: Instant,
}

impl Viewport {
    pub fn new(entry: &Path) -> Self {
        Self {
            entry: entry.to_path_buf(),
            gpu: None,
            maximized: false,
            output: GameFrame::Fit,
            renderer: None,
            target: None,
            session: None,
            play_tree: PlayTree::default(),
            shot_watch: None,
            pending: None,
            mode: Mode::Edit,
            cam: FlyCam::default(),
            grab: Grab::None,
            cursor_hidden: false,
            os_anchor: None,
            focused: false,
            focus_next: false,
            mute: false,
            inspecting: false,
            captured: None,
            stale: false,
            last_frame: Instant::now(),
            last_error: None,
            gpu_error: None,
            profiling: false,
            profile_gpu: false,
            render_history: Default::default(),
            events: Vec::new(),
            fps: 0.0,
            fps_frames: 0,
            fps_timer: Instant::now(),
        }
    }

    /// egui's GPU device (eframe's wgpu backend); `None` = no in-editor rendering.
    pub fn set_gpu(&mut self, gpu: Option<&egui_wgpu::RenderState>) {
        if self.gpu.is_none() {
            self.gpu = gpu.cloned();
        }
    }

    /// The game is playing and has the keyboard: editor shortcuts must not steal its keys.
    pub fn wants_keyboard(&self) -> bool {
        self.mode == Mode::Play && self.focused && !self.is_starting_play()
    }

    /// The frozen preview: nothing is running in the panel.
    pub fn is_edit(&self) -> bool {
        self.mode == Mode::Edit
    }

    /// The panel still displays the previous frame until the replacement game is ready.
    pub fn is_starting_play(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.mode != Mode::Edit)
    }

    /// Stop and Restart must target the viewport even before the first Play frame arrives.
    pub fn play_active(&self) -> bool {
        !self.is_edit() || self.is_starting_play()
    }

    /// A preview has no editable selection of its own. Never point a runtime id
    /// at an unrelated document node, particularly after returning from Play.
    pub(super) fn frozen_panel(&mut self, ui: &mut egui::Ui, hierarchy: bool, document: Option<&SceneDocument>, actions: &mut Vec<Action>) {
        if self.pending.is_some() {
            ui.weak(t("viewport.building"));
            return;
        }
        if let Some(error) = &self.last_error {
            ui.strong(t("viewport.failed"));
            Self::source_link(ui, error, actions);
            if ui.button(t("viewport.retry")).clicked() {
                actions.push(Action::ReloadViewport);
            }
            return;
        }
        let world = self.session.as_ref().map(|s| &s.world).or_else(|| document.map(|doc| &doc.world));
        if let Some(world) = world {
            if hierarchy && !world.scene.is_empty() {
                self.play_tree.ui(ui, world);
                return;
            }
            self.play_tree.refresh(world);
            if let Some(object) = self.play_tree.selected_object(world) {
                game::runtime_object(ui, &object);
                return;
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.session.is_none() {
                if document.is_some() {
                    ui.strong(t("viewport.document"));
                    ui.label(t("viewport.document_help"));
                    if ui.button(t("tab.scene_view")).clicked() {
                        actions.push(Action::ShowTab(Tab::SceneView));
                    }
                } else {
                    ui.label(t("viewport.no_document"));
                }
                Self::capture_button(ui, actions);
            } else {
                ui.strong(t("shell.frozen"));
                if let Some(target) = &self.target {
                    ui.label(format!("{} × {}", target.size.0, target.size.1));
                }
                ui.label(t("shell.frozen_help"));
            }
            ui.separator();
            if theme::command_button(ui, icon::CODE, t("shell.entry"), false, t("shell.entry")).clicked() {
                actions.push(Action::OpenFile(self.entry.clone()));
            }
            if theme::command_button(ui, icon::SETTINGS, t("project_options.title"), false, t("project_options.title")).clicked() {
                actions.push(Action::ProjectSettings);
            }
        });
    }

    pub(super) fn preview_phone(&mut self) {
        self.output = GameFrame::Pixels(720, 1280);
    }

    pub(super) fn play_hierarchy_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(session) = self.session.as_ref().filter(|_| !self.is_edit() && !self.is_starting_play()) {
            self.play_tree.ui(ui, &session.world);
        } else {
            ui.weak(t("viewport.building"));
        }
    }

    /// The Debug drawer follows the in-process session. The external devtools
    /// socket has no authority over a game running in this viewport.
    pub(super) fn watches_ui(&mut self, ui: &mut egui::Ui) {
        let Some(session) = self.session.as_ref().filter(|_| !self.is_edit() && !self.is_starting_play()) else {
            ui.weak(t("viewport.building"));
            return;
        };
        let world = &session.world;
        self.play_tree.refresh(world);
        self.play_tree.watches.ui(ui, world, &mut self.play_tree.selected);
    }

    pub(super) fn prepare_watch(&mut self, name: &str) {
        self.shot_watch = Some(name.to_owned());
    }

    pub(super) fn play_inspector_ui(&mut self, ui: &mut egui::Ui) {
        let Some(session) = self.session.as_ref().filter(|_| !self.is_edit() && !self.is_starting_play()) else {
            ui.weak(t("viewport.building"));
            return;
        };
        let world = &session.world;
        // The Inspector may draw before the Hierarchy (or without it in a split layout).
        // Reuse the same cached, generation-aware snapshot. Engine helpers are not game objects.
        self.play_tree.refresh(world);
        if let Some(object) = self.play_tree.selected_object(world) {
            if let Some(id) = self.play_tree.selected
                && self.play_tree.watches.button(ui, world, id)
            {
                self.events.push(ViewportEvent::Watch { paused: false });
            }
            game::runtime_object(ui, &object);
        } else {
            let stats = Stats {
                frame: world.time.frame,
                time: world.time.elapsed,
                fps: self.fps,
                objects: world.scene.len(),
                internal_size: self.target.as_ref().map_or((0, 0), |t| t.size),
                paused: self.is_paused(),
                ..Default::default()
            };
            egui::CollapsingHeader::new(t("shell.statistics")).default_open(true).show(ui, |ui| {
                game::runtime_summary(ui, t("status.embedded"), &stats, Some(self.play_tree.count));
            });
        }
    }

    /// A hidden panel no longer receives input events, including the key-up after switching tabs.
    pub fn release_focus(&mut self, ctx: &egui::Context) {
        if self.focused
            && let Some(session) = &mut self.session
        {
            session.world.input.release_all();
        }
        self.focused = false;
        self.focus_next = false;
        if self.grab != Grab::None {
            self.set_cursor(ctx, Grab::None);
        }
    }

    /// Playing, held on the current frame.
    pub fn is_paused(&self) -> bool {
        self.mode == Mode::Pause
    }

    /// The Profiler panel is open: a running game times its phases. Timing starts or stops at once on the current
    /// game (a disabled profile reads no clock, the numbers stay); a game built from now on starts with it. The frozen
    /// preview never runs a frame, so it is left alone; a Play build applies the switch when it arrives.
    pub fn set_profiling(&mut self, on: bool) {
        if self.profiling == on {
            return;
        }
        self.profiling = on;
        self.render_history.interrupt();
        if self.mode != Mode::Edit
            && let Some(session) = &mut self.session
        {
            apply_profiling(&mut session.world.profile, on);
        }
    }

    /// The in-editor game's frame profile: the Profiler panel reads its report (and never times anything itself).
    pub fn profile(&self) -> Option<&FrameProfile> {
        self.session.as_ref().map(|s| &s.world.profile)
    }

    /// Clears the counters (the Profiler panel's Reset). The enabled flag stays: timing goes on.
    pub fn reset_profile(&mut self) {
        self.render_history = Default::default();
        if let Some(session) = &mut self.session {
            session.world.profile.reset();
        }
    }

    pub fn take_events(&mut self) -> Vec<ViewportEvent> {
        std::mem::take(&mut self.events)
    }

    /// Engine messages (script `print`, errors) for the console.
    pub fn take_log(&mut self, clock: &Instant) -> Vec<LogLine> {
        if self.session.is_none() {
            return Vec::new();
        }
        crate::logcap::take()
            .into_iter()
            .map(|(level, text)| {
                let level = match level {
                    log::Level::Error => Level::Error,
                    log::Level::Warn => Level::Warn,
                    log::Level::Info => Level::Info,
                    _ => Level::Debug,
                };
                editor_line(JobKind::Run, level, text, clock)
            })
            .collect()
    }

    /// Watching files is not consent to run the entry script again.
    pub fn files_changed(&mut self, changes: &HashSet<PathBuf>) {
        // Files that change what the game shows (not error.log, not editor files): one list with the engine.
        if changes.iter().any(|p| engine::vfs::is_game_file(p)) {
            self.stale = true;
        }
    }

    /// Starts a fresh game; it plays as soon as it is built. A new game starts with an empty profile (the Profiler
    /// panel's numbers are this run's, never last run's).
    pub fn play(&mut self) {
        self.build(Mode::Play);
    }

    /// Build a real Play session, not the frozen Edit preview, then park on frame one.
    pub fn first_frame(&mut self) {
        self.build(Mode::Pause);
    }

    pub fn stop(&mut self) {
        self.maximized = false;
        self.discard_session();
        self.stale = false;
        self.reset_timing();
    }

    /// Explicit action only: a snapshot in Edit, a fresh session in Play.
    pub fn reload(&mut self) {
        self.build(if self.play_active() { Mode::Play } else { Mode::Edit });
    }

    pub fn toggle_pause(&mut self) {
        if self.is_starting_play() {
            return;
        }
        self.inspecting = false;
        match self.mode {
            Mode::Play => {
                self.mode = Mode::Pause;
                // Key-up events while paused are handled by the fly camera, not the game.
                if let Some(session) = &mut self.session {
                    session.world.input.release_all();
                }
            }
            Mode::Pause => {
                self.mode = Mode::Play;
                self.focus_next = true;
                self.reset_timing();
            }
            Mode::Edit => {}
        }
    }

    /// One frame of game logic while paused.
    pub fn step(&mut self) {
        if self.is_starting_play() {
            return;
        }
        if self.mode == Mode::Play {
            self.toggle_pause();
        }
        if self.mode == Mode::Pause {
            self.advance(EDIT_DT);
            if self.session.as_ref().is_some_and(|s| s.world.quit_requested()) {
                self.stop();
            }
        }
    }

    /// A fresh game (Play: hot reload + sound; Edit: `start` and one frame), built on a worker thread; see
    /// [`Self::poll_build`]. A panic anywhere in the game / engine is caught (see [`run_guarded`]): the viewport stops,
    /// the editor lives.
    fn build(&mut self, mode: Mode) {
        self.shot_watch = None;
        let play = mode != Mode::Edit;
        // Disconnect the superseded worker even if spawning its replacement fails.
        self.pending = None;
        self.inspecting = false;
        self.stale = false;
        crate::logcap::capture(true);
        let (entry, mute, size) = (self.entry.clone(), !play || self.mute, self.target.as_ref().map(|t| t.size));
        let (tx, rx) = std::sync::mpsc::channel();
        // The frozen preview never runs frames, so only a played game pays for timing.
        let profile = play && self.profiling;
        let spawned = std::thread::Builder::new().name("spark-viewport-build".into()).spawn(move || {
            let built = match run_guarded(move || build_session(entry, play, mute, size, profile)) {
                Ok(result) => result.map(Built).map_err(BuildError::Manifest),
                Err(message) => Err(BuildError::Panic(message)),
            };
            // A newer build replaced this one: the receiver is gone and the session is dropped here.
            let _ = tx.send(built);
        });
        match spawned {
            Ok(_) => self.pending = Some(Pending { rx, mode }),
            Err(e) => self.on_panic("start", format!("cannot start the build thread: {e}")),
        }
    }

    /// Takes the game of a finished build. True when one arrived.
    fn poll_build(&mut self) -> bool {
        let Some(pending) = &self.pending else { return false };
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(BuildError::Panic("the build thread ended without a game".into())),
        };
        let mode = pending.mode;
        let play = mode != Mode::Edit;
        self.pending = None;
        match result {
            Ok(Built(session)) => {
                if let Some(error) = session.game.error().map(str::to_owned) {
                    self.discard_session();
                    self.set_project_error(Some(error));
                    let _ = run_guarded(move || drop(session));
                    return true;
                }
                self.play_tree = PlayTree::default();
                self.captured = (!play).then(SystemTime::now);
                self.cam = FlyCam::from_camera(&session.world.scene.camera, self.cam.speed);
                if let Some(old) = self.session.replace(session) {
                    let _ = run_guarded(move || drop(old));
                }
                // The panel may have been opened or closed while the game was building.
                if let Some(session) = &mut self.session {
                    apply_profiling(&mut session.world.profile, play && self.profiling);
                }
                if play {
                    self.render_history = Default::default();
                    self.mode = mode;
                    self.focus_next = mode == Mode::Play;
                    if let Some(name) = self.shot_watch.take()
                        && let Some(s) = self.session.as_ref()
                    {
                        let mut matches = s.world.scene.objects().filter(|(_, o)| o.name == name);
                        if let Some((id, _)) = matches.next()
                            && matches.next().is_none()
                        {
                            self.play_tree.refresh(&s.world);
                            self.play_tree.selected = Some(id);
                            self.play_tree.watches.watch(&s.world, id);
                        }
                    }
                    if mode == Mode::Pause {
                        // Run exactly the same fixed tick as F7, with no keyboard capture
                        // and no elapsed-time step from the asynchronous build.
                        self.step();
                        if self.session.is_none() {
                            return true;
                        }
                    }
                }
            }
            Err(BuildError::Manifest(message)) => {
                // A failed restart must not resume the old game.
                self.discard_session();
                self.set_project_error(Some(format!("SPK-1104: {message}")));
                return true;
            }
            Err(BuildError::Panic(message)) => {
                self.on_panic("start", message);
                return true;
            }
        }
        self.reset_timing();
        self.report_error();
        true
    }

    fn reset_timing(&mut self) {
        self.last_frame = Instant::now();
        self.fps = 0.0;
        self.fps_frames = 0;
        self.fps_timer = self.last_frame;
    }

    fn advance(&mut self, dt: f32) {
        let Some(s) = &mut self.session else { return };
        if let Some(t) = &self.target {
            s.world.canvas.set_output_size(t.size.0, t.size.1);
        }
        s.world.debug.record_frame(dt);
        match run_guarded(|| run_frame(&mut s.game, &mut s.world, dt)) {
            Ok(()) => {
                if self.play_tree.level != s.world.level().generation {
                    self.play_tree = PlayTree { level: s.world.level().generation, ..Default::default() };
                } else if let Some(id) = self.play_tree.watches.capture(&s.world) {
                    self.play_tree.selected = Some(id);
                    if self.mode == Mode::Play {
                        self.toggle_pause();
                        self.focused = false;
                        self.focus_next = false;
                    }
                    self.events.push(ViewportEvent::Watch { paused: true });
                }
                self.report_error();
            }
            Err(message) => self.on_panic("frame", message),
        }
    }

    fn discard_session(&mut self) {
        self.pending = None;
        self.shot_watch = None;
        self.inspecting = false;
        self.captured = None;
        self.play_tree = PlayTree::default();
        if let Some(s) = self.session.take() {
            // The state may be half-updated: dropping it can panic again, which must not escape either.
            let _ = run_guarded(move || drop(s));
        }
        self.focus_next = false;
        self.mode = Mode::Edit;
    }

    /// The game (or the renderer) panicked: drop the game, show why, keep the editor alive.
    fn on_panic(&mut self, stage: &str, message: String) {
        self.discard_session();
        self.stale = false;
        let text = tf("viewport.panicked", &[("stage", &stage), ("message", &message)]);
        self.last_error = Some(text.clone());
        self.events.push(ViewportEvent::Panicked(text));
    }

    fn report_error(&mut self) {
        let error = self.session.as_ref().and_then(|s| s.game.error()).map(str::to_string);
        if error.is_some() {
            self.discard_session();
        }
        self.set_project_error(error);
    }

    fn set_project_error(&mut self, error: Option<String>) {
        if error != self.last_error {
            self.last_error = error.clone();
            self.events.push(ViewportEvent::Error(error));
        }
    }

    fn ensure_gpu(&mut self, size: (u32, u32)) -> bool {
        let Some(rs) = &self.gpu else { return false };
        if self.renderer.is_none() {
            match Renderer::from_device(rs.instance.clone(), &rs.adapter, rs.device.clone(), rs.queue.clone(), size.0, size.1) {
                Ok(r) => {
                    log::info!("viewport renderer on {}", r.info());
                    self.renderer = Some(r);
                }
                Err(e) => {
                    log::error!("viewport: {e}");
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
            label: Some("spark viewport"),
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

    /// Keep a temporary inspection pose out of both the authored scene and the
    /// paused simulation. Restore it even when the renderer panics.
    fn draw_with_camera<T>(world: &mut World, camera: Option<FlyCam>, draw: impl FnOnce(&World) -> T) -> Result<T, String> {
        let saved = world.scene.camera;
        if let Some(camera) = camera {
            world.scene.camera.position = camera.pos;
            world.scene.camera.rotation = camera.rotation();
        }
        let result = run_guarded(|| draw(world));
        world.scene.camera = saved;
        result
    }

    fn render(&mut self, document: Option<&mut SceneDocument>) {
        let world = self.session.as_mut().map(|s| &mut s.world).or_else(|| document.map(|doc| &mut doc.world));
        let (Some(r), Some(target), Some(world)) = (&mut self.renderer, &self.target, world) else { return };
        world.canvas.set_output_size(target.size.0, target.size.1);
        let camera = (self.inspecting && self.mode != Mode::Play).then_some(self.cam);
        let start = (self.profiling && self.mode == Mode::Play).then(Instant::now);
        let timer = if start.is_some() { self.render_history.gpu_timer(self.profile_gpu, r.pass_timings_supported()) } else { None };
        let result = Self::draw_with_camera(world, camera, |world| r.render_profiled_to_view(world, &target.view, VIEW_FORMAT, timer));
        if let (Some(start), Ok(Ok((stats, gpu)))) = (start, &result) {
            self.render_history.record(start.elapsed(), *stats);
            self.render_history.record_gpu(*gpu);
        } else {
            self.render_history.interrupt();
        }
        match result {
            Ok(Ok(_)) => self.gpu_error = None,
            Ok(Err(e)) => {
                if r.is_device_lost() {
                    // The device belongs to egui: nothing to recover here, eframe will fail too.
                    log::error!("viewport: {e}");
                }
                self.gpu_error = Some(e);
            }
            Err(message) => self.on_panic("render", message),
        }
    }

    fn set_cursor(&mut self, ctx: &egui::Context, grab: Grab) {
        let hide = grab != Grab::None;
        if hide != self.cursor_hidden {
            self.cursor_hidden = hide;
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!hide));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(if hide {
                egui::CursorGrab::Confined
            } else {
                egui::CursorGrab::None
            }));
        }
        if std::mem::discriminant(&grab) != std::mem::discriminant(&self.grab) {
            // New pin: the OS anchor is taken on the next motion read.
            self.os_anchor = None;
        }
        self.grab = grab;
    }

    // ------------------------------------------------------------------ ui

    fn renderer_unavailable(&mut self, ctx: &egui::Context) {
        // No frame can consume a Play result without a renderer. Don't leave the transport stuck
        // in Starting (or a screenshot waiting forever for a frame that cannot be shown).
        self.release_focus(ctx);
        self.discard_session();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, mut document: Option<&mut SceneDocument>, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let camera = self.session.as_ref().map(|s| s.world.scene.camera).or_else(|| document.as_ref().map(|doc| doc.world.scene.camera));
        self.toolbar(ui, camera, actions);
        let area = ui.available_rect_before_wrap();
        // The Play/Pause frame belongs to the editor. Reserve the same two
        // points in every mode so a state change neither masks pixels nor
        // changes the canvas size and coordinate transform.
        let (rect, size) = self.output.fit(area.shrink(2.0), ctx.pixels_per_point());
        ui.painter().rect_filled(area, 0.0, theme::BG);
        let navigable = self.mode == Mode::Play || self.inspecting;
        let response = ui.allocate_rect(rect, if navigable { egui::Sense::click_and_drag() } else { egui::Sense::hover() });
        if self.pending.is_none() && self.session.is_none() && (self.last_error.is_some() || document.is_none()) {
            self.release_focus(&ctx);
            self.preview_message(ui, rect, actions);
            return;
        }
        if self.gpu.is_none() {
            self.renderer_unavailable(&ctx);
            ui.put(rect, egui::Label::new(RichText::new(t("viewport.no_gpu")).color(theme::TEXT_DIM)));
            return;
        }

        if rect.width() < 2.0 || rect.height() < 2.0 {
            self.release_focus(&ctx);
            return;
        }
        if !self.ensure_gpu(size) {
            self.renderer_unavailable(&ctx);
            // A refused device (`SPK-1501`) builds no renderer, so the overlay never draws: show the message here.
            if let Some(e) = &self.gpu_error {
                ui.put(rect, egui::Label::new(RichText::new(e).color(theme::ERROR)).wrap());
            }
            return;
        }
        self.poll_build();
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if self.is_starting_play() {
            // A restart keeps only the old picture. Its game must not consume F5 / Ctrl+F5 or
            // request Quit and inadvertently cancel the next game while the worker is running.
            self.release_focus(&ctx);
            self.paint_frame(ui, rect);
            return;
        }

        if self.session.is_none() && (self.last_error.is_some() || document.is_none()) {
            self.release_focus(&ctx);
            self.preview_message(ui, rect, actions);
            return;
        }

        // A locked document camera must not claim shortcuts, arrows or the wheel.
        let navigable = self.mode == Mode::Play || self.inspecting;
        if navigable && (self.focus_next || response.is_pointer_button_down_on()) {
            self.focus_next = false;
            response.request_focus();
        }
        if response.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Escape)) {
            response.surrender_focus();
            self.release_focus(&ctx);
        }
        let focused = navigable && response.has_focus();
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
        }
        if self.focused && !focused {
            self.release_focus(&ctx);
        }
        self.focused = focused;

        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        let pointer_moved =
            ui.input(|i| i.events.iter().rev().find_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None }));

        if self.mode == Mode::Play {
            if self.grab != Grab::None && !matches!(self.grab, Grab::Game { .. }) {
                self.set_cursor(&ctx, Grab::None);
            }
            self.feed_input(ui, rect, pointer_moved);
            self.advance(dt);
            if self.mode == Mode::Play {
                self.game_cursor(&ctx, rect, pointer_moved);
            } else {
                self.release_focus(&ctx);
            }
            if self.session.as_ref().is_some_and(|s| s.world.quit_requested()) {
                self.stop();
            }
            self.count_fps(now);
            ctx.request_repaint();
        } else {
            if matches!(self.grab, Grab::Game { .. }) || !self.inspecting && self.grab != Grab::None {
                self.set_cursor(&ctx, Grab::None);
            }
            if self.inspecting {
                self.fly(ui, &response, rect, dt, pointer_moved);
            }
        }

        // egui sets the cursor icon (and visibility) every frame: keep it hidden while grabbed.
        if self.grab != Grab::None {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if self.last_error.is_some() && self.pending.is_none() {
            self.preview_message(ui, rect, actions);
            return;
        }
        self.render(document.as_deref_mut());
        self.paint_frame(ui, rect);
        self.overlay(ui, rect, document.as_deref().map(SceneDocument::path));
    }

    fn capture_button(ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if ui.button(t("viewport.capture")).on_hover_text(t("viewport.capture_hint")).clicked() {
            actions.push(Action::ReloadViewport);
        }
    }

    fn source_link(ui: &mut egui::Ui, error: &str, actions: &mut Vec<Action>) {
        if let Some(location) = find_location(error)
            && ui.link(format!("{}:{}", location.file, location.line)).clicked()
        {
            actions.push(Action::OpenAt(PathBuf::from(location.file), location.line));
        }
    }

    fn preview_message(&self, ui: &mut egui::Ui, rect: Rect, actions: &mut Vec<Action>) {
        let rect = rect.shrink(8.);
        if !rect.is_positive() {
            return;
        }
        let mut content = ui.new_child(egui::UiBuilder::new().id_salt("game-status").max_rect(rect));
        content.set_clip_rect(content.clip_rect().intersect(rect));
        egui::ScrollArea::vertical().show(&mut content, |ui| {
            if self.pending.is_some() {
                ui.spinner();
                ui.label(t("viewport.building"));
            } else if let Some(error) = &self.last_error {
                ui.heading(RichText::new(t("viewport.failed")).color(theme::ERROR));
                Self::source_link(ui, error, actions);
                ui.add(egui::Label::new(error).selectable(true).wrap());
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t("viewport.copy_error")).clicked() {
                        ui.ctx().copy_text(error.clone());
                    }
                    if ui.button(t("viewport.retry")).on_hover_text(t("viewport.capture_hint")).clicked() {
                        actions.push(Action::ReloadViewport);
                    }
                });
            } else {
                ui.heading(t("viewport.no_document"));
                ui.label(t("viewport.capture_hint"));
                Self::capture_button(ui, actions);
            }
        });
    }

    fn paint_frame(&self, ui: &egui::Ui, rect: Rect) {
        if let Some(target) = &self.target {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().image(target.id, rect, uv, egui::Color32::WHITE);
        }
    }

    pub(super) fn has_fps_sample(&self) -> bool {
        self.fps > 0.0
    }

    fn count_fps(&mut self, now: Instant) {
        self.fps_frames += 1;
        let elapsed = (now - self.fps_timer).as_secs_f32();
        if elapsed >= 0.5 {
            self.fps = self.fps_frames as f32 / elapsed;
            if let Some(s) = &mut self.session {
                s.world.time.fps = self.fps;
            }
            self.fps_frames = 0;
            self.fps_timer = now;
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, camera: Option<Camera>, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if self.play_active() {
                if theme::icon_button_sized(ui, icon::RELOAD, false, t("viewport.reload_hint"), 22.).clicked() {
                    actions.push(Action::ReloadViewport);
                }
            } else if self.pending.is_none() {
                if ui.available_width() >= 500. {
                    Self::capture_button(ui, actions);
                } else {
                    let capture = format!("{} · {}", t("viewport.capture"), t("viewport.capture_hint"));
                    if theme::icon_button_sized(ui, icon::RELOAD, false, &capture, 22.).clicked() {
                        actions.push(Action::ReloadViewport);
                    }
                }
                if self.session.is_some() && theme::icon_button_sized(ui, icon::SCENE, false, t("viewport.return_document"), 22.).clicked()
                {
                    self.discard_session();
                }
            }
            if self.mode != Mode::Play
                && self.pending.is_none()
                && self.last_error.is_none()
                && let Some(camera) = camera
            {
                let label = if self.inspecting { t("viewport.camera_reset") } else { t("viewport.inspect") };
                let response = if ui.available_width() > 320. {
                    ui.selectable_label(self.inspecting, label).on_hover_text(t("viewport.inspect_hint"))
                } else {
                    theme::icon_button_sized(ui, icon::CAMERA_RESET, self.inspecting, label, 22.)
                };
                if response.clicked() {
                    self.inspecting = !self.inspecting;
                    self.cam = FlyCam::from_camera(&camera, self.cam.speed);
                    self.release_focus(ui.ctx());
                }
            }
            let sound = if self.mute { icon::MUTE } else { icon::VOLUME };
            if theme::icon_button_sized(ui, sound, self.mute, t("viewport.sound_hint"), 22.0).clicked() {
                self.mute = !self.mute;
                if self.play_active() {
                    actions.push(Action::ReloadViewport);
                }
            }
            let scale = if self.maximized { t("shell.restore") } else { t("shell.expand") };
            if theme::icon_button_sized(ui, icon::FRAME, self.maximized, &format!("{scale} (F11)"), 22.0).clicked() {
                self.maximized = !self.maximized;
            }
            if ui.available_width() >= 125.0 {
                egui::ComboBox::from_id_salt("game-output")
                    .width(112.0)
                    .selected_text(self.output.label())
                    .show_ui(ui, |ui| {
                        for f in GameFrame::CHOICES {
                            ui.selectable_value(&mut self.output, f, f.label());
                        }
                    })
                    .response
                    .on_hover_text(t("shell.resolution"));
            } else {
                let frame = theme::icon_button_sized(ui, icon::VIEWPORT, false, t("shell.resolution"), 22.0);
                egui::Popup::menu(&frame).show(|ui| {
                    for f in GameFrame::CHOICES {
                        if ui.selectable_value(&mut self.output, f, f.label()).clicked() {
                            ui.close();
                        }
                    }
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.pending.is_some() {
                    ui.label(RichText::new(t("viewport.building")).size(11.5).color(theme::WARN));
                } else if self.mode == Mode::Play {
                    if ui.available_width() >= 30.0 {
                        let hint = if self.focused { t("shell.release_input") } else { t("viewport.click_to_play") };
                        let text = RichText::new(format!("{}  {hint}", icon::VIEWPORT)).size(12.0).color(if self.focused {
                            theme::INFO
                        } else {
                            theme::TEXT_DIM
                        });
                        if ui
                            .add_sized([ui.available_width(), 22.0], egui::Button::new(text).frame(false).truncate())
                            .on_hover_text(hint)
                            .clicked()
                        {
                            if self.focused {
                                self.release_focus(ui.ctx());
                            } else {
                                self.focus_next = true;
                            }
                        }
                    }
                } else if self.mode == Mode::Pause {
                    let frame = self.session.as_ref().map_or(0, |s| s.world.time.frame);
                    let status = tf("viewport.paused_frame", &[("frame", &frame)]);
                    let hint = format!("{} · F7   {} · F6", t("game.step"), t("game.resume"));
                    ui.add(egui::Label::new(RichText::new(status).size(11.5).color(theme::WARN)).truncate()).on_hover_text(&hint);
                    if ui.available_width() > 200.0 {
                        ui.add(egui::Label::new(RichText::new(hint).small().color(theme::TEXT_DIM)).truncate());
                    }
                }
            });
        });
    }

    fn preview_label(&self, document: Option<&Path>) -> String {
        let mut text = if let Some(at) = self.captured {
            let time = at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
            let stamp = format!("{:02}:{:02}:{:02} UTC", time / 3600 % 24, time / 60 % 60, time % 60);
            let name = self.entry.file_name().unwrap_or_default().to_string_lossy();
            let mut label = tf("viewport.snapshot", &[("entry", &name), ("time", &stamp)]);
            if self.stale {
                label.push_str(" · ");
                label.push_str(t("viewport.stale"));
            }
            label
        } else if self.is_paused() {
            t("viewport.mode_pause").to_owned()
        } else {
            let name = document.and_then(Path::file_name).unwrap_or_default().to_string_lossy();
            format!("{} · {name}", t("viewport.document"))
        };
        if self.inspecting {
            text.push_str(" · ");
            text.push_str(t("viewport.temporary"));
        }
        text
    }

    fn overlay(&self, ui: &mut egui::Ui, rect: Rect, document: Option<&Path>) {
        let border = ui.painter_at(rect.expand(2.0));
        // The frame distinguishes Play from ordinary scene selection.
        match self.mode {
            Mode::Play => {
                border.rect_stroke(rect, 0.0, egui::Stroke::new(1.5, theme::OK.gamma_multiply(0.68)), egui::StrokeKind::Outside);
            }
            Mode::Pause => {
                border.rect_stroke(rect, 0.0, egui::Stroke::new(2.0, theme::WARN), egui::StrokeKind::Outside);
            }
            Mode::Edit => {}
        }
        let painter = ui.painter_at(rect);
        if let Some(e) = &self.gpu_error {
            let short = if e.chars().count() > 96 { format!("{}...", e.chars().take(93).collect::<String>()) } else { e.clone() };
            let msg = format!("{} {}: {short}", icon::WARN, t("editor_ui.viewport_render_error"));
            let galley = painter.layout(msg, egui::FontId::proportional(11.5), theme::ERROR, (rect.width() - 48.0).max(120.0));
            let banner = Rect::from_center_size(
                egui::pos2(rect.center().x, rect.top() + 18.0 + galley.size().y * 0.5),
                galley.size() + egui::vec2(16.0, 8.0),
            );
            painter.rect(
                banner,
                6.0,
                egui::Color32::from_rgba_unmultiplied(0x22, 0x14, 0x16, 0xee),
                egui::Stroke::new(1.0, theme::ERROR.gamma_multiply(0.75)),
                egui::StrokeKind::Inside,
            );
            painter.galley(banner.min + egui::vec2(8.0, 4.0), galley, theme::ERROR);
        }
        if self.mode == Mode::Play || self.gpu_error.is_some() || self.last_error.is_some() {
            return;
        }
        if self.is_edit() || self.inspecting {
            let text = self.preview_label(document);
            let galley = painter.layout(text, egui::FontId::proportional(12.), theme::TEXT, (rect.width() - 34.).max(60.));
            let bg = Rect::from_min_size(rect.left_top() + egui::vec2(8., 8.), galley.size() + egui::vec2(14., 8.));
            painter.rect_filled(bg, 4., egui::Color32::from_black_alpha(205));
            painter.galley(bg.min + egui::vec2(7., 4.), galley, theme::TEXT);
        }
        if matches!(self.grab, Grab::Look { .. }) {
            let text = tf("viewport.speed", &[("speed", &format!("{:.1}", self.cam.speed))]);
            let galley = painter.layout_no_wrap(text, egui::FontId::proportional(11.5), egui::Color32::WHITE);
            let pos = rect.left_bottom() + egui::vec2(10.0, -10.0 - galley.size().y);
            let bg = Rect::from_min_size(pos - egui::vec2(6.0, 3.0), galley.size() + egui::vec2(12.0, 6.0));
            painter.rect_filled(bg, 4.0, egui::Color32::from_black_alpha(150));
            painter.galley(pos, galley, egui::Color32::WHITE);
        }
    }

    // ------------------------------------------------------------------ play input

    fn feed_input(&mut self, ui: &egui::Ui, rect: Rect, pointer_moved: Option<Pos2>) {
        let focused = self.focused;
        let locked = matches!(self.grab, Grab::Game { .. });
        let Some(s) = &mut self.session else { return };
        if !focused {
            return;
        }
        let pixels = self.target.as_ref().map_or_else(|| self.output.fit(rect, ui.ctx().pixels_per_point()).1, |target| target.size);
        let input = &mut s.world.input;
        let mut release_grab = false;
        ui.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Key { key, physical_key, pressed, .. } => {
                        if let Some(k) = map_key(physical_key.unwrap_or(*key)) {
                            input.key_event(k, *pressed);
                            if k == SKey::Escape && *pressed && locked {
                                release_grab = true;
                            }
                        }
                    }
                    egui::Event::Text(text) => input.text_event(text),
                    egui::Event::PointerButton { pos, button, pressed, .. } if !*pressed || rect.contains(*pos) => {
                        if let Some(b) = map_button(*button) {
                            input.mouse_button_event(b, *pressed);
                        }
                    }
                    egui::Event::MouseWheel { unit, delta, .. } if i.pointer.hover_pos().is_some_and(|p| rect.contains(p)) => {
                        input.wheel_event(match unit {
                            egui::MouseWheelUnit::Line => delta.y,
                            egui::MouseWheelUnit::Page => delta.y * 3.0,
                            egui::MouseWheelUnit::Point => delta.y / 40.0,
                        });
                    }
                    _ => {}
                }
            }
            sync_modifier(input, i.modifiers.shift, SKey::LShift, SKey::RShift);
            sync_modifier(input, i.modifiers.ctrl, SKey::LCtrl, SKey::RCtrl);
            sync_modifier(input, i.modifiers.alt, SKey::LAlt, SKey::RAlt);
        });
        if !locked && let Some(p) = pointer_moved {
            input.mouse_moved(GameFrame::local(rect, pixels, p));
        }
        if release_grab {
            // Esc frees the mouse (the game still sees the key, e.g. to open its menu).
            ui.ctx().memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            self.release_focus(ui.ctx());
            // Losing focus deliberately cancels pending presses. Esc was the cause,
            // not a stale control: pass its edge to this update without holding it.
            if let Some(session) = &mut self.session {
                session.world.input.key_event(SKey::Escape, true);
                session.world.input.key_event(SKey::Escape, false);
            }
        }
    }

    /// Mouse motion (physical pixels) while the cursor is pinned, and puts it back. Windows: reads
    /// and resets the OS cursor itself (exact; eframe forwards no raw motion and warping through
    /// winit events lags / loses moves). Elsewhere: egui pointer events + warp.
    fn pinned_motion(&mut self, ctx: &egui::Context, pointer_moved: Option<Pos2>) -> egui::Vec2 {
        if let Some(now) = crate::os::cursor_pos() {
            let anchor = *self.os_anchor.get_or_insert(now);
            if now != anchor {
                crate::os::set_cursor_pos(anchor);
            }
            return egui::vec2((now.0 - anchor.0) as f32, (now.1 - anchor.1) as f32);
        }
        let (Grab::Look { anchor, last } | Grab::Game { anchor, last }) = &mut self.grab else { return egui::Vec2::ZERO };
        let Some(p) = pointer_moved else { return egui::Vec2::ZERO };
        let d = last.map_or(egui::Vec2::ZERO, |l| (p - l) * ctx.pixels_per_point());
        if p != *anchor {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(*anchor));
        }
        *last = Some(*anchor);
        d
    }

    /// Hides and pins the cursor while the game wants raw mouse look; the motion becomes `mouse_delta`.
    fn game_cursor(&mut self, ctx: &egui::Context, rect: Rect, pointer_moved: Option<Pos2>) {
        let want = self.focused && self.session.as_ref().is_some_and(|s| s.world.input.lock_mouse);
        match (want, self.grab) {
            (true, Grab::Game { .. }) => {
                let d = self.pinned_motion(ctx, pointer_moved);
                if d != egui::Vec2::ZERO
                    && let Some(s) = &mut self.session
                {
                    s.world.input.mouse_motion(Vec2::new(d.x, d.y));
                }
            }
            (true, _) => {
                // Pin at the panel center (the first motion only takes the cursor there).
                let center = rect.center();
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(center));
                self.set_cursor(ctx, Grab::Game { anchor: center, last: None });
            }
            (false, Grab::Game { .. }) => self.set_cursor(ctx, Grab::None),
            (false, _) => {}
        }
    }

    // ------------------------------------------------------------------ fly camera

    fn fly(&mut self, ui: &egui::Ui, response: &egui::Response, rect: Rect, dt: f32, pointer_moved: Option<Pos2>) {
        let ctx = ui.ctx().clone();
        let (rmb_down, rmb_pressed, wheel, keys, shift) = ui.input(|i| {
            let wheel: f32 = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Page => delta.y * 3.0,
                        egui::MouseWheelUnit::Point => delta.y / 40.0,
                    }),
                    _ => None,
                })
                .sum();
            let k = |key| if i.key_down(key) { 1.0 } else { 0.0 };
            let keys = Vec3::new(k(egui::Key::D) - k(egui::Key::A), k(egui::Key::E) - k(egui::Key::Q), k(egui::Key::W) - k(egui::Key::S));
            let arrows =
                Vec3::new(k(egui::Key::ArrowRight) - k(egui::Key::ArrowLeft), 0.0, k(egui::Key::ArrowUp) - k(egui::Key::ArrowDown));
            (i.pointer.secondary_down(), i.pointer.button_pressed(egui::PointerButton::Secondary), wheel, (keys, arrows), i.modifiers.shift)
        });
        let hovered = response.hovered() || response.contains_pointer();

        // RMB: look around (cursor hidden and pinned), WASD / QE fly, wheel = speed.
        match self.grab {
            Grab::None if rmb_pressed && hovered => {
                if let Some(p) = ui.input(|i| i.pointer.press_origin().or(i.pointer.latest_pos())) {
                    response.request_focus();
                    self.set_cursor(&ctx, Grab::Look { anchor: p, last: None });
                }
            }
            Grab::Look { .. } if !rmb_down => self.set_cursor(&ctx, Grab::None),
            Grab::Look { .. } => {
                let d = self.pinned_motion(&ctx, pointer_moved);
                let sens = 0.0036;
                self.cam.yaw -= d.x * sens;
                self.cam.pitch = (self.cam.pitch - d.y * sens).clamp(-1.55, 1.55);
            }
            _ => {}
        }
        let looking = matches!(self.grab, Grab::Look { .. });
        let boost = if shift { 3.0 } else { 1.0 };
        let (wasd, arrows) = keys;
        let mut dir = Vec3::ZERO;
        if looking {
            dir += wasd;
            if wheel != 0.0 {
                self.cam.speed = (self.cam.speed * 1.2f32.powf(wheel)).clamp(0.2, 500.0);
            }
        } else if hovered && wheel != 0.0 {
            // Wheel without RMB: move along the view.
            self.cam.pos += self.cam.forward() * wheel * (self.cam.speed * 0.25).max(0.2);
        }
        if self.focused || looking {
            dir += arrows;
        }
        if dir != Vec3::ZERO {
            let world = self.cam.right() * dir.x + Vec3::Y * dir.y + self.cam.forward() * dir.z;
            self.cam.pos += world.normalize_or_zero() * self.cam.speed * boost * dt;
        }
        // MMB drag: pan.
        if response.dragged_by(egui::PointerButton::Middle) {
            let d = response.drag_delta();
            let k = self.cam.speed * 0.004;
            self.cam.pos += (-self.cam.right() * d.x + self.cam.up() * d.y) * k;
        }
        if looking || dir != Vec3::ZERO || response.dragged() {
            ctx.request_repaint();
        }
        let _ = rect;
    }
}

/// Turns timing on or off for one game. Turning it on also measures the timer's own cost once, so the report states
/// its overhead instead of guessing.
fn apply_profiling(profile: &mut FrameProfile, on: bool) {
    if on && profile.timer_overhead().is_zero() {
        profile.calibrate(PROFILE_CALIBRATION);
    }
    profile.set_enabled(on);
}

/// The game of a build (runs on the build thread). `profile`: the Profiler panel is open and this is a played game.
fn build_session(entry: PathBuf, play: bool, mute: bool, size: Option<(u32, u32)>, profile: bool) -> Result<Session, String> {
    let manifest = Manifest::load(entry.parent().unwrap_or_else(|| Path::new(".")))?;
    // The watchdog turns `while true do end` into a script error instead of a build that never ends.
    let mut game = ScriptGame::new(entry)
        .hot_reload(play)
        .network(play)
        .asset_memory_limit(manifest.asset_memory_limit_bytes())
        .timeout(Some(SCRIPT_TIMEOUT));
    let mut world = World::new();
    engine::physics::install(&mut world);
    if profile {
        apply_profiling(&mut world.profile, true);
    }
    if !mute && let Some(audio) = engine::audio::KiraBackend::new() {
        world.audio.set_backend(Box::new(audio));
    }
    if let Some(size) = size {
        world.canvas.set_output_size(size.0, size.1);
    }
    game.start(&mut world);
    if !play {
        run_frame(&mut game, &mut world, EDIT_DT);
    }
    Ok(Session { game, world })
}

impl Drop for Viewport {
    fn drop(&mut self) {
        crate::logcap::capture(false);
        if let (Some(rs), Some(target)) = (&self.gpu, &self.target) {
            rs.renderer.write().free_texture(&target.id);
        }
    }
}

/// Presses / releases a modifier from egui's modifier state (egui may not send key events for them).
fn sync_modifier(input: &mut engine::Input, on: bool, left: SKey, right: SKey) {
    if on {
        if !input.down(left) && !input.down(right) {
            input.key_event(left, true);
        }
    } else {
        for k in [left, right] {
            if input.down(k) {
                input.key_event(k, false);
            }
        }
    }
}

/// egui key (physical position) -> Spark key.
fn map_key(key: egui::Key) -> Option<SKey> {
    let name = match key.name() {
        "Equals" => "equal",
        "OpenBracket" => "bracketleft",
        "CloseBracket" => "bracketright",
        "Backtick" => "backquote",
        "ShiftLeft" => "lshift",
        "ShiftRight" => "rshift",
        "ControlLeft" => "lctrl",
        "ControlRight" => "rctrl",
        "AltLeft" => "lalt",
        "AltRight" => "ralt",
        "SuperLeft" => "lsuper",
        "SuperRight" => "rsuper",
        other => return SKey::from_name(&other.to_ascii_lowercase()),
    };
    SKey::from_name(name)
}

fn map_button(b: egui::PointerButton) -> Option<SButton> {
    Some(match b {
        egui::PointerButton::Primary => SButton::Left,
        egui::PointerButton::Secondary => SButton::Right,
        egui::PointerButton::Middle => SButton::Middle,
        egui::PointerButton::Extra1 => SButton::Back,
        egui::PointerButton::Extra2 => SButton::Forward,
    })
}

#[cfg(test)]
mod interaction;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_by_position() {
        assert_eq!(map_key(egui::Key::W), Some(SKey::W));
        assert_eq!(map_key(egui::Key::Space), Some(SKey::Space));
        assert_eq!(map_key(egui::Key::ArrowLeft), Some(SKey::Left));
        assert_eq!(map_key(egui::Key::Escape), Some(SKey::Escape));
        assert_eq!(map_key(egui::Key::Num7), Some(SKey::Num7));
        assert_eq!(map_key(egui::Key::F5), Some(SKey::F5));
        assert_eq!(map_key(egui::Key::OpenBracket), Some(SKey::BracketLeft));
        assert_eq!(map_key(egui::Key::ShiftLeft), Some(SKey::LShift));
        assert_eq!(map_key(egui::Key::PageDown), Some(SKey::PageDown));
    }

    #[test]
    fn panics_become_errors() {
        assert_eq!(run_guarded(|| 7), Ok(7));
        assert_eq!(run_guarded(|| -> u8 { panic!("boom {}", 1) }), Err("boom 1".to_string()));
        assert_eq!(run_guarded(|| -> u8 { panic!("static") }), Err("static".to_string()));
        assert_eq!(run_guarded(|| -> u8 { std::panic::panic_any(5_u32) }), Err("unknown panic".to_string()));
        // still usable afterwards
        assert_eq!(run_guarded(|| "ok"), Ok("ok"));
    }

    /// Waits for the running build (the UI thread would poll it every frame).
    fn finish(v: &mut Viewport) {
        let start = Instant::now();
        while !v.poll_build() {
            assert!(start.elapsed() < Duration::from_secs(30), "the build never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn slow_game(name: &str, start_secs: f32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("spark-viewport-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A start() that takes a while (a heavy game loading its assets).
        let main = format!(
            "function start()\n  local t = os.clock()\n  while os.clock() - t < {start_secs} do end\n  spawn(Mesh.cube(), \"red\")\nend\n"
        );
        std::fs::write(dir.join("main.luau"), main).unwrap();
        dir.join("main.luau")
    }

    /// A slow game is built off the UI thread: `build` returns at once and the old picture stays until the new one
    /// is ready (it used to freeze the editor for the whole start()).
    #[test]
    fn a_slow_game_is_built_without_blocking_the_editor() {
        let entry = slow_game("slow", 0.6);
        let mut v = Viewport::new(&entry);
        let t = Instant::now();
        v.build(Mode::Edit);
        assert!(t.elapsed() < Duration::from_millis(300), "build blocked for {:?}", t.elapsed());
        assert!(v.session.is_none() && v.pending.is_some());
        finish(&mut v);
        let s = v.session.as_ref().expect("built");
        assert_eq!(s.world.scene.len(), 1, "{:?}", s.game.error());
        assert_eq!(v.mode, Mode::Edit);
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn opening_game_and_watching_files_do_not_start_or_refresh_a_script_snapshot() {
        let entry = slow_game("explicit-snapshot", 0.);
        let mut v = Viewport::new(&entry);
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        for _ in 0..2 {
            v.files_changed(&HashSet::from([entry.clone()]));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| v.ui(ui, None, &mut actions));
            out.textures_delta.clear();
            assert!(v.session.is_none() && v.pending.is_none() && actions.is_empty());
        }
        v.reload();
        finish(&mut v);
        let session = v.session.as_ref().unwrap();
        assert_eq!(session.world.time.frame, 1);
        assert_eq!(session.world.scene.len(), 1);
        assert!(v.captured.is_some() && !v.inspecting);
        v.files_changed(&HashSet::from([entry.clone()]));
        let label = v.preview_label(None);
        assert!(label.contains("main.luau") && label.contains("UTC") && label.contains(t("viewport.stale")));
        assert!(v.pending.is_none());

        // A syntax error must replace the old snapshot, not paint a Play hint over it.
        let original = std::fs::read(&entry).unwrap();
        std::fs::write(&entry, format!("{}local speed = )", "\n".repeat(12))).unwrap();
        v.reload();
        finish(&mut v);
        assert!(v.session.is_none() && v.captured.is_none() && !v.play_active());
        let error = v.last_error.as_deref().expect("broken Luau");
        assert_eq!(find_location(error).map(|loc| loc.line), Some(13), "{error}");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| v.ui(ui, None, &mut actions));
        out.textures_delta.clear();
        let rendered =
            |needle: &str| out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(txt) if txt.galley.text().contains(needle)));
        assert!(rendered(t("viewport.failed")) && rendered("main.luau:13") && rendered(t("viewport.retry")));
        assert!(!rendered(t("editor_ui.viewport_press_play")));
        std::fs::write(&entry, original).unwrap();
        v.files_changed(&HashSet::from([entry.clone()]));
        assert!(v.last_error.is_some() && v.pending.is_none(), "a saved file is not a successful retry");
        v.reload();
        finish(&mut v);
        assert!(v.last_error.is_none() && v.captured.is_some() && v.session.is_some());
        v.stop();
        assert!(v.session.is_none() && v.pending.is_none());
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn inspecting_a_document_restores_the_authored_camera_even_on_render_failure() {
        let root = crate::preview::fixtures::temp_dir("inspect-game-camera");
        let file = root.join("camera.scene");
        let mut doc = SceneDocument::new_scene(&root, &file);
        doc.create(&crate::scene::document::NewNode::cube(), None, Vec3::ZERO).unwrap();
        doc.save().unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let authored = doc.world.scene.camera;
        let mut fly = FlyCam::from_camera(&authored, 6.);
        fly.pos += Vec3::X * 5.;
        fly.yaw += 0.6;
        let seen = Viewport::draw_with_camera(&mut doc.world, Some(fly), |w| w.scene.camera.position).unwrap();
        assert_eq!(seen, fly.pos);
        let failed = Viewport::draw_with_camera(&mut doc.world, Some(fly), |_| panic!("render failed"));
        assert!(failed.is_err());
        let returned = Viewport::draw_with_camera(&mut doc.world, None, |w| w.scene.camera).unwrap();
        assert_eq!(returned.position, authored.position);
        assert_eq!(returned.rotation, authored.rotation);
        assert!(!doc.is_dirty());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
    }

    #[test]
    fn invalid_manifest_stops_play_without_a_panic_and_a_fix_restores_preview() {
        let entry = slow_game("manifest", 0.0);
        let manifest = entry.with_file_name("game.toml");
        let mut v = Viewport::new(&entry);
        v.mute = true;
        std::fs::write(&manifest, "asset_memory_limit_kib = 3").unwrap();
        v.play();
        finish(&mut v);
        assert_eq!(v.session.as_ref().unwrap().world.assets.asset_memory_limit, Some(3072));
        std::fs::write(&manifest, "asset_memory_limit_kib = 0").unwrap();
        v.reload();
        finish(&mut v);
        assert!(v.session.is_none() && v.is_edit() && !v.play_active() && v.last_error.is_some());
        assert!(matches!(v.take_events().as_slice(), [ViewportEvent::Error(Some(e))] if e.contains("SPK-1104") && e.contains("game.toml")));

        std::fs::write(&manifest, "asset_memory_limit_kib = 4").unwrap();
        v.files_changed(&HashSet::from([manifest]));
        assert!(v.stale);
        v.reload();
        finish(&mut v);
        assert_eq!(v.session.as_ref().unwrap().world.assets.asset_memory_limit, Some(4096));
        assert!(matches!(v.take_events().as_slice(), [ViewportEvent::Error(None)]));
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    /// Play starts playing only once its game is built; a later build replaces an earlier one.
    #[test]
    fn play_waits_for_its_game_and_newer_builds_win() {
        let entry = slow_game("play", 0.2);
        let mut v = Viewport::new(&entry);
        v.mute = true;
        v.build(Mode::Edit);
        v.play();
        assert_eq!(v.mode, Mode::Edit, "not playing before the game exists");
        assert!(v.play_active() && v.is_starting_play());
        finish(&mut v);
        assert_eq!(v.mode, Mode::Play);
        assert!(v.play_active() && !v.is_starting_play());
        assert!(v.pending.is_none(), "the replaced Edit build is not applied after Play");
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn first_frame_waits_for_the_new_session_and_steps_exactly_once() {
        let entry = slow_game("first-frame", 0.0);
        let mut v = Viewport::new(&entry);
        v.mute = true;
        v.first_frame();
        assert!(v.play_active() && v.is_starting_play());
        // A key repeat during loading cannot advance a nonexistent game.
        v.step();
        finish(&mut v);
        assert!(v.is_paused() && !v.wants_keyboard());
        let frame = |v: &Viewport| v.session.as_ref().unwrap().world.time.frame;
        assert_eq!(frame(&v), 1);
        assert!(!v.poll_build());
        assert_eq!(frame(&v), 1);
        v.step();
        assert_eq!(frame(&v), 2);
        v.toggle_pause();
        assert_eq!(v.mode, Mode::Play);
        v.stop();
        assert!(v.is_edit() && !v.play_active());
        assert!(v.pending.is_none() && v.session.is_none(), "Stop must not rebuild the entry script");
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn reload_keeps_pending_play_and_stop_discards_it() {
        let entry = slow_game("restart", 0.0);
        let mut v = Viewport::new(&entry);
        v.mute = true;
        let (tx, rx) = std::sync::mpsc::channel();
        v.pending = Some(Pending { rx, mode: Mode::Play });
        v.reload();
        assert!(v.is_edit() && v.is_starting_play());
        assert!(tx.send(Err(BuildError::Panic("late".into()))).is_err());
        finish(&mut v);
        assert_eq!(v.mode, Mode::Play);

        let (tx, rx) = std::sync::mpsc::channel();
        v.focused = true;
        assert!(v.wants_keyboard());
        v.pending = Some(Pending { rx, mode: Mode::Play });
        assert!(!v.wants_keyboard(), "Ctrl+F5 and F5 must reach the editor while restarting");
        v.toggle_pause();
        v.step();
        assert_eq!(v.mode, Mode::Play, "do not pause or step the old game during a restart");
        v.stop();
        assert!(!v.play_active());
        assert!(tx.send(Err(BuildError::Panic("late".into()))).is_err());
        assert!(v.pending.is_none() && v.session.is_none());
        assert!(v.is_edit() && !v.play_active());
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn a_missing_renderer_cannot_leave_play_starting_forever() {
        let mut v = Viewport::new(Path::new("main.luau"));
        let (tx, rx) = std::sync::mpsc::channel();
        v.pending = Some(Pending { rx, mode: Mode::Play });
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| v.ui(ui, None, &mut Vec::new()));
        out.textures_delta.clear();
        assert!(!v.play_active());
        assert!(tx.send(Err(BuildError::Panic("late".into()))).is_err());
    }

    #[test]
    fn fixed_game_output_keeps_input_and_letterboxing_in_pixel_space() {
        for (extent, ppp) in [(egui::vec2(694.0, 378.0), 1.0), (egui::vec2(1088.0, 574.0), 1.5)] {
            let area = Rect::from_min_size(egui::pos2(16.0, 68.0), extent);
            for f in GameFrame::CHOICES {
                let (rect, pixels) = f.fit(area, ppp);
                assert!(area.expand(0.01).contains_rect(rect));
                if let GameFrame::Pixels(x, y) = f {
                    assert_eq!(pixels, (u32::from(x), u32::from(y)));
                }
                let max = Vec2::new(pixels.0 as f32, pixels.1 as f32);
                for (corner, expected) in [
                    (rect.left_top(), Vec2::ZERO),
                    (rect.right_top(), Vec2::new(max.x, 0.)),
                    (rect.left_bottom(), Vec2::new(0., max.y)),
                    (rect.right_bottom(), max),
                ] {
                    assert!(GameFrame::local(rect, pixels, corner).distance(expected) < 0.001);
                }
                let middle = GameFrame::local(rect, pixels, area.center());
                assert!((middle - Vec2::new(pixels.0 as f32, pixels.1 as f32) * 0.5).length() < 0.001);
                if f == GameFrame::Pixels(720, 1280) {
                    assert!(!rect.contains(area.left_center()));
                    assert!(GameFrame::local(rect, pixels, area.left_center()).x < 0.0);
                }
            }
        }
    }

    #[test]
    fn escape_releases_the_grab_and_held_input_but_reaches_the_game() {
        let mut v = Viewport::new(Path::new("main.luau"));
        v.mode = Mode::Play;
        v.focused = true;
        v.grab = Grab::Game { anchor: Pos2::ZERO, last: None };
        let mut world = World::new();
        world.input.key_event(SKey::W, true);
        world.input.mouse_button_event(SButton::Left, true);
        v.session = Some(Session { game: ScriptGame::new("main.luau"), world });
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(raw, |ui| v.feed_input(ui, ui.max_rect(), None));
        out.textures_delta.clear();
        assert!(!v.wants_keyboard());
        assert_eq!(v.grab, Grab::None);
        let input = &v.session.as_ref().unwrap().world.input;
        assert!(input.pressed(SKey::Escape) && !input.down(SKey::Escape));
        assert!(input.released(SKey::W) && !input.down(SKey::W));
        assert!(!input.mouse_down(SButton::Left));
    }

    #[test]
    fn embedded_watch_pauses_on_world_crossing_once_and_never_adopts_a_reused_slot() {
        let entry = slow_game("motion-watch", 0.);
        let mut v = Viewport::new(&entry);
        v.mute = true;
        v.play();
        finish(&mut v);
        let world = &mut v.session.as_mut().unwrap().world;
        let parent = world.scene.add(engine::Object::empty());
        let child = world.scene.add(engine::Object::empty());
        world.scene.set_parent(child, Some(parent)).unwrap();
        world.scene[child].transform.position = Vec3::Y * 2.0;
        v.play_tree.refresh(world);
        v.play_tree.watches.arm_fall(world, child, 1.);
        v.focused = true;
        v.advance(EDIT_DT);
        assert!(v.wants_keyboard());
        v.session.as_mut().unwrap().world.scene[parent].transform.position = Vec3::NEG_Y * 1.5;
        v.advance(EDIT_DT);
        assert!(v.is_paused() && !v.wants_keyboard());
        assert_eq!(v.play_tree.selected, Some(child));
        assert!(v.take_events().iter().any(|e| matches!(e, ViewportEvent::Watch { paused: true })));
        let n = v.play_tree.watches.samples(child);
        v.step();
        assert_eq!(v.play_tree.watches.samples(child), n + 1);
        assert!(v.is_paused());
        v.toggle_pause();
        v.session.as_mut().unwrap().world.scene[parent].transform.position = Vec3::Y;
        v.advance(EDIT_DT);
        v.session.as_mut().unwrap().world.scene[parent].transform.position = Vec3::NEG_Y * 2.;
        v.advance(EDIT_DT);
        assert!(!v.is_paused(), "a threshold only breaks once until re-armed");
        let world = &mut v.session.as_mut().unwrap().world;
        assert!(world.destroy_object(child));
        let replacement = world.scene.add(engine::Object::empty());
        assert_eq!(child.index(), replacement.index());
        v.advance(EDIT_DT);
        assert_eq!(v.play_tree.watches.samples(child), 0);
        assert_eq!(v.play_tree.watches.samples(replacement), 0);
        let world = &mut v.session.as_mut().unwrap().world;
        v.play_tree.watches.arm_fall(world, replacement, 1.);
        world.note_scene_loaded("another.scene", true);
        v.advance(EDIT_DT);
        assert_eq!(v.play_tree.watches.samples(replacement), 0);
        drop(v);
        let _ = std::fs::remove_dir_all(entry.parent().unwrap());
    }

    #[test]
    fn play_tree_follows_live_transforms_without_retargeting_a_reused_slot() {
        let mut world = World::new();
        let parent = world.scene.add(engine::Object::empty());
        world.scene[parent].transform.position = Vec3::X;
        let runner = world.scene.add(engine::Object::empty());
        world.scene[runner].name = "Runner".into();
        world.scene.set_parent(runner, Some(parent)).unwrap();
        let mut tree = PlayTree::default();
        let revision = world.scene.revision();
        tree.refresh(&world);
        assert_eq!(tree.rows, [(parent, 0), (runner, 1)]);
        tree.selected = Some(runner);
        assert_eq!(tree.selected_object(&world).unwrap().world_position[0], Some(1.0));
        assert_eq!(world.scene.revision(), revision, "inspection must not modify the scene");
        world.scene[runner].transform.position = Vec3::X;
        assert_eq!(tree.selected_object(&world).unwrap().world_position[0], Some(2.0));
        assert!(world.destroy_object(runner));
        let other = world.scene.add(engine::Object::empty());
        assert_eq!(other.index(), runner.index());
        assert_ne!(other, runner);
        assert!(tree.selected_object(&world).is_none());
        tree.refresh(&world);
        assert!(tree.selected.is_none());

        tree.query = "Runner".into();
        tree.selected = Some(other);
        world.note_scene_loaded("another.scene", true);
        assert!(tree.selected_object(&world).is_none());
        tree.refresh(&world);
        assert!(tree.query.is_empty() && tree.selected.is_none());
        assert_eq!(tree.rows, [(parent, 0), (other, 0)]);
    }

    #[test]
    fn play_hint_stays_above_the_game_and_side_panels_show_actual_objects() {
        let mut v = Viewport::new(Path::new("main.luau"));
        let mut world = World::new();
        let runner = world.scene.add(engine::Object::empty());
        world.scene[runner].name = "Runner".into();
        v.session = Some(Session { game: ScriptGame::new("main.luau"), world });
        v.mode = Mode::Play;
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(910.0, 512.0));
        let game_rect = Rect::from_min_max(egui::pos2(0.0, 30.0), egui::pos2(620.0, 280.0));
        let tree_rect = Rect::from_min_size(egui::pos2(640.0, 0.0), egui::vec2(260.0, 100.0));
        let details_rect = Rect::from_min_size(egui::pos2(640.0, 120.0), egui::vec2(260.0, 140.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = |name, rect| {
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(name).max_rect(rect));
                child.set_clip_rect(rect);
                child
            };
            let mut toolbar = child("toolbar", Rect::from_min_size(Pos2::ZERO, egui::vec2(620.0, 26.0)));
            v.toolbar(&mut toolbar, None, &mut Vec::new());
            v.play_hierarchy_ui(&mut child("tree", tree_rect));
            v.play_inspector_ui(&mut child("details", details_rect));
            v.overlay(ui, game_rect, None);
        });
        out.textures_delta.clear();
        for (needle, bounds) in [(t("viewport.click_to_play"), screen), ("Runner", tree_rect), (t("stats.objects"), details_rect)] {
            let mut seen = false;
            for shape in &out.shapes {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text().contains(needle)
                {
                    let rect = text.visual_bounding_rect();
                    assert!(bounds.contains_rect(rect) && !game_rect.intersects(rect), "misplaced {needle}: {rect:?}");
                    seen = true;
                }
            }
            assert!(seen, "missing {needle}");
        }
    }

    #[test]
    fn fly_cam_matches_the_game_camera() {
        let mut c = Camera { position: Vec3::new(3.0, 4.0, 5.0), ..Default::default() };
        c.look_at(Vec3::new(-2.0, 0.0, 1.0));
        let f = FlyCam::from_camera(&c, 6.0);
        assert!(f.forward().distance(c.forward()) < 1e-4, "{} vs {}", f.forward(), c.forward());
    }
}
