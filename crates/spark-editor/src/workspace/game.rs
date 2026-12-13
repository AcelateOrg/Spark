//! The game session: starts `spark <game> --devtools ADDR`, talks to it over the devtools link, and the two
//! panels that show what happens inside the game (Debug: state, controls, frame times; Scene: objects).
//!
//! Also handles checks, builds and single-asset cache jobs for the project.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};
use spark_devtools::{EditorCommand, GameMessage, Link, ObjectInfo, SceneSnapshot, Server, ServerEvent, Stats};

use super::Action;
use super::assets::ImportSource;
use crate::i18n::{t, tf};
use crate::process::{CheckReport, Job, JobKind, JobState, Level, LogLine, editor_line, find_location};
use crate::scene::document::SceneDocument;
use crate::theme::{self, icon};

/// Frame times kept for the graph.
const HISTORY: usize = 300;
/// How often the game sends the scene while the editor is connected.
const SCENE_INTERVAL_MS: u32 = 250;
/// `Quit` was sent: kill the game if it is still alive after this long.
const QUIT_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameState {
    Stopped,
    /// Process started, devtools link not connected yet.
    Starting,
    Running,
    Paused,
    /// `Quit` sent, waiting for the process to exit.
    Stopping,
}

/// Something the workspace reacts to.
pub enum SessionEvent {
    CheckDone(Option<CheckReport>),
    ScriptError(Option<String>),
    GameExited,
    BuildDone(bool),
    CourierDone {
        preview: bool,
        files: Result<Vec<String>, String>,
    },
    ImportDone {
        ok: bool,
        message: String,
    },
    /// The script of one object failed in the running game (node id, message); the game goes on.
    ObjectScriptFailed(String, String),
    /// The game (re)started its scripts: earlier object failures are history.
    GameConnected,
    /// The game loaded a scene (or restarted): it has what is on disk.
    LevelLoaded,
    /// The game did not take a live edit (message): it is behind the scene document.
    LiveRejected(String),
}

struct Hello {
    engine: String,
    gpu: String,
    pid: u32,
}

/// A build reads import artifacts. Keep it mutually exclusive with cache
/// replacement even when two commands are dispatched on the same frame.
enum Output {
    Build,
    Import(ImportSource),
}

/// Owned by one project session. A switch drops the handle, never forwarding a
/// result to the next project or waiting on file writes in the UI thread.
struct CourierTask {
    preview: bool,
    worker: std::thread::JoinHandle<Result<Vec<String>, String>>,
}

pub struct GameSession {
    root: PathBuf,
    run: Option<Job>,
    check: Option<Job>,
    writer: Option<(Output, Job)>,
    courier: Option<CourierTask>,
    server: Option<Server>,
    link: Option<Link<EditorCommand, GameMessage>>,
    hello: Option<Hello>,
    /// Devtools protocol the connected game speaks.
    protocol: u32,
    stats: Option<Stats>,
    frame_ms: VecDeque<f32>,
    scene: Option<SceneSnapshot>,
    paused: bool,
    overlay: bool,
    script_error: Option<String>,
    quit_sent: Option<Instant>,
    /// Start again once the current game exited (Restart).
    restart: Option<PathBuf>,
    selected: Option<u32>,
    scene_filter: String,
    /// Runtime ids and the UI state keyed by them belong to just one level of one run.
    scene_epoch: u64,
    /// Scene files the game has loaded (`None` = a game before protocol 5, or nothing said yet).
    level: Option<Vec<String>>,
    /// Number of the next `EditorCommand::Command` (answers carry it back).
    next_request: u64,
}

impl GameSession {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            run: None,
            check: None,
            writer: None,
            courier: None,
            server: None,
            link: None,
            hello: None,
            protocol: 0,
            stats: None,
            frame_ms: VecDeque::new(),
            scene: None,
            paused: false,
            overlay: false,
            script_error: None,
            quit_sent: None,
            restart: None,
            selected: None,
            scene_filter: String::new(),
            scene_epoch: 0,
            level: None,
            next_request: 0,
        }
    }

    /// The running game takes commands (devtools protocol 4 or newer): edits of the scene document can follow live.
    pub fn takes_commands(&self) -> bool {
        self.link.as_ref().is_some_and(Link::is_alive) && self.protocol >= 4
    }

    /// The running game has this scene file loaded (a game that does not say is assumed to).
    pub fn plays(&self, scene: &str) -> bool {
        self.level.as_ref().is_none_or(|l| l.iter().any(|s| s == scene))
    }

    /// Sends one command (JSON form of `spark_devtools::command_json`) about nodes of `scene` to the running game. The game
    /// answers; a rejected command comes back as [`SessionEvent::LiveRejected`]. `false` = it could not be sent.
    pub fn send_command(&mut self, json: serde_json::Value, scene: &str) -> bool {
        self.next_request += 1;
        let scene = (self.protocol >= 5).then(|| scene.to_string());
        let cmd = EditorCommand::Command { request: self.next_request, json, scene };
        self.link.as_ref().is_some_and(|l| l.send_reliable(cmd))
    }

    pub fn state(&self) -> GameState {
        match &self.run {
            Some(job) if job.is_running() => {
                if self.quit_sent.is_some() || self.restart.is_some() {
                    GameState::Stopping
                } else if self.link.is_none() {
                    GameState::Starting
                } else if self.paused {
                    GameState::Paused
                } else {
                    GameState::Running
                }
            }
            _ => GameState::Stopped,
        }
    }

    pub fn is_running(&self) -> bool {
        self.state() != GameState::Stopped
    }

    pub fn is_connected(&self) -> bool {
        self.link.is_some()
    }

    pub fn is_checking(&self) -> bool {
        self.check.as_ref().is_some_and(Job::is_running)
    }

    pub fn is_building(&self) -> bool {
        matches!(self.writer, Some((Output::Build, _)))
    }

    pub(super) fn write_blocker(&self) -> Option<&'static str> {
        if let Some(task) = &self.courier {
            return Some(if task.preview { t("courier.checking") } else { t("courier.adding") });
        }
        self.writer.as_ref().map(|_| if self.is_building() { t("game.build_running") } else { t("asset.cache_running") })
    }

    /// Anything that needs regular repaints (output, stats).
    pub fn is_busy(&self) -> bool {
        self.is_running() || self.is_checking() || self.writer.is_some() || self.courier.is_some()
    }

    pub fn fps(&self) -> Option<f32> {
        self.stats.as_ref().filter(|_| self.link.is_some()).map(|s| s.fps)
    }

    /// Starts the game (restarts it when it is already running).
    pub fn run(&mut self, spark: &Path, clock: &Instant) -> Result<Vec<LogLine>, String> {
        if self.is_running() {
            self.stop();
            self.restart = Some(spark.to_path_buf());
            return Ok(vec![editor_line(JobKind::Run, Level::Info, t("game.restarting"), clock)]);
        }
        // A restart that was asked for earlier is this start.
        self.restart = None;
        let server = Server::bind_local_authenticated().map_err(|e| format!("devtools: {e}"))?;
        let args = vec![self.root.display().to_string(), spark_devtools::FLAG.to_string(), server.addr().to_string()];
        // The token goes through the environment (argv is visible to every process).
        let token = server.token().unwrap_or_default().to_string();
        let job = Job::spawn_with_env(JobKind::Run, spark, &args, &self.root, &[(spark_devtools::TOKEN_ENV, token.as_str())])?;
        let line = editor_line(JobKind::Run, Level::Info, tf("game.started", &[("pid", &job.pid())]), clock);
        self.reset_live_state();
        self.server = Some(server);
        self.run = Some(job);
        Ok(vec![line])
    }

    fn reset_live_state(&mut self) {
        self.server = None;
        self.script_error = None;
        self.quit_sent = None;
        self.disconnect();
    }

    /// Dropping the stream must not cancel the quit timeout of a still-running process.
    fn disconnect(&mut self) {
        self.link = None;
        self.hello = None;
        self.protocol = 0;
        self.stats = None;
        self.frame_ms.clear();
        self.clear_scene();
        self.paused = false;
    }

    fn clear_scene(&mut self) {
        self.level = None;
        self.scene = None;
        self.selected = None;
        self.scene_filter.clear();
        self.scene_epoch = self.scene_epoch.wrapping_add(1);
    }

    fn accept_scene(&mut self, scene: SceneSnapshot) {
        if self.scene.as_ref().is_some_and(|old| scene.frame < old.frame) {
            // Older peers can restart without sending a Level notification.
            self.clear_scene();
        }
        if let Some(id) = self.selected {
            let before = self.scene.as_ref().and_then(|s| s.objects.iter().find(|o| o.id == id));
            let after = scene.objects.iter().find(|o| o.id == id);
            // Includes an object which fell outside the transmitted part of a truncated snapshot.
            if !matches!((before, after), (Some(a), Some(b)) if a.node_id == b.node_id) {
                self.selected = None;
            }
        }
        self.scene = Some(scene);
    }

    /// Asks the game to quit (killed after [`QUIT_GRACE`] if it does not).
    pub fn stop(&mut self) {
        self.restart = None;
        let Some(job) = self.run.as_mut().filter(|j| j.is_running()) else { return };
        match &self.link {
            Some(link) if link.send(EditorCommand::Quit) => self.quit_sent = Some(Instant::now()),
            _ => job.kill(),
        }
    }

    fn send(&self, cmd: EditorCommand) {
        if let Some(link) = &self.link {
            link.send(cmd);
        }
    }

    pub fn toggle_pause(&mut self) {
        if matches!(self.state(), GameState::Running | GameState::Paused) {
            self.send(EditorCommand::Pause { paused: !self.paused });
        }
    }

    pub fn step(&mut self) {
        if !matches!(self.state(), GameState::Running | GameState::Paused) {
            return;
        }
        if !self.paused {
            self.send(EditorCommand::Pause { paused: true });
        }
        self.send(EditorCommand::Step { frames: 1 });
    }

    pub fn reload(&mut self) {
        if matches!(self.state(), GameState::Running | GameState::Paused) {
            self.send(EditorCommand::Reload);
        }
    }

    pub fn set_overlay(&mut self, on: bool) {
        self.overlay = on;
        self.send(EditorCommand::Overlay { on });
    }

    pub fn check(&mut self, spark: &Path, clock: &Instant) -> Result<LogLine, String> {
        if self.is_checking() {
            return Err(t("game.check_running").into());
        }
        let args = vec!["check".to_string(), self.root.display().to_string(), "--json".to_string()];
        self.check = Some(Job::spawn(JobKind::Check, spark, &args, &self.root)?);
        Ok(editor_line(JobKind::Check, Level::Info, t("game.checking"), clock))
    }

    /// The preview dialog owns this read-only job. Dismissing it or changing projects
    /// drops the child and its private pipes, even if a new preview opens immediately.
    pub(super) fn export_plan(&self, spark: &Path) -> Result<Job, String> {
        if let Some(reason) = self.write_blocker() {
            return Err(reason.into());
        }
        let args = ["assets", ".", "--export-plan", "--json"].map(String::from);
        Job::spawn(JobKind::ExportPlan, spark, &args, &self.root)
    }

    pub fn build(&mut self, spark: &Path, clock: &Instant) -> Result<LogLine, String> {
        if let Some(reason) = self.write_blocker() {
            return Err(reason.into());
        }
        let args = vec!["build".to_string(), self.root.display().to_string()];
        self.writer = Some((Output::Build, Job::spawn(JobKind::Build, spark, &args, &self.root)?));
        Ok(editor_line(JobKind::Build, Level::Info, t("game.building"), clock))
    }

    pub(super) fn refresh_asset(&mut self, spark: &Path, source: ImportSource, clock: &Instant) -> Result<LogLine, String> {
        if let Some(reason) = self.write_blocker() {
            return Err(reason.into());
        }
        let job = Job::spawn(JobKind::Import, spark, &source.args(), &self.root)?;
        let message = tf("asset.cache_start", &[("path", &source.key())]);
        self.writer = Some((Output::Import(source), job));
        Ok(editor_line(JobKind::Import, Level::Info, message, clock))
    }

    /// Both the read-only destination check and the final locked publication can touch a slow disk.
    pub(super) fn courier(&mut self, preview: bool) -> Result<(), String> {
        if let Some(reason) = self.write_blocker() {
            return Err(reason.into());
        }
        let root = self.root.clone();
        let worker = std::thread::Builder::new()
            .name("spark-editor-courier".into())
            .spawn(move || spark_project::starter::courier(&root, preview))
            .map_err(|error| error.to_string())?;
        self.courier = Some(CourierTask { preview, worker });
        Ok(())
    }

    /// Output + events since the last frame. Call every frame.
    pub fn poll(&mut self, clock: &Instant) -> (Vec<LogLine>, Vec<SessionEvent>) {
        let mut lines = Vec::new();
        let mut events = Vec::new();

        // The game connects back to our server shortly after it starts.
        // Only a game that presents this run's token gets in; everything else is dropped (see `Server::poll_game`).
        if self.link.is_none()
            && let Some(server) = &mut self.server
        {
            for event in server.poll_game() {
                match event {
                    ServerEvent::Connected(link, h) => {
                        link.send(EditorCommand::WatchScene { interval_ms: Some(SCENE_INTERVAL_MS) });
                        if self.overlay {
                            link.send(EditorCommand::Overlay { on: true });
                        }
                        if !(spark_devtools::MIN_PROTOCOL_VERSION..=spark_devtools::PROTOCOL_VERSION).contains(&h.protocol) {
                            lines.push(editor_line(
                                JobKind::Run,
                                Level::Warn,
                                tf("game.protocol_mismatch", &[("game", &h.protocol), ("editor", &spark_devtools::PROTOCOL_VERSION)]),
                                clock,
                            ));
                        }
                        lines.push(editor_line(
                            JobKind::Run,
                            Level::Info,
                            tf("game.connected", &[("engine", &h.engine), ("gpu", &h.gpu)]),
                            clock,
                        ));
                        self.protocol = h.protocol;
                        self.hello = Some(Hello { engine: h.engine, gpu: h.gpu, pid: h.pid });
                        self.link = Some(link);
                        events.push(SessionEvent::GameConnected);
                        self.server = None;
                        break;
                    }
                    ServerEvent::Rejected(msg) => lines.push(editor_line(JobKind::Run, Level::Warn, format!("devtools: {msg}"), clock)),
                }
            }
        }
        if let Some(link) = &self.link {
            let messages: Vec<GameMessage> = link.drain().collect();
            let alive = link.is_alive();
            for msg in messages {
                match msg {
                    // Already handled (and authenticated) when the link was accepted.
                    GameMessage::Hello { .. } => {}
                    GameMessage::Stats(s) => {
                        self.paused = s.paused;
                        if self.frame_ms.len() >= HISTORY {
                            self.frame_ms.pop_front();
                        }
                        self.frame_ms.push_back(s.frame_ms);
                        self.stats = Some(s);
                    }
                    GameMessage::Scene(scene) => self.accept_scene(scene),
                    GameMessage::Paused { paused } => self.paused = paused,
                    // One object's script failed; the game runs on. The hierarchy marks the node.
                    GameMessage::ScriptError { message, node_id: Some(node) } => {
                        events.push(SessionEvent::ObjectScriptFailed(node, message.unwrap_or_default()));
                    }
                    GameMessage::ScriptError { message, node_id: None } => {
                        if message != self.script_error {
                            self.script_error = message.clone();
                            events.push(SessionEvent::ScriptError(message));
                        }
                    }
                    // Answers to the live edits of the scene document. A rejected one is not a problem of the
                    // document (the game may have destroyed that node), but the game no longer shows it.
                    GameMessage::CommandResult(r) => {
                        if let Some(e) = r.error {
                            events.push(SessionEvent::LiveRejected(format!("{} ({})", e.message, e.code)));
                        }
                    }
                    GameMessage::Level { scenes, .. } => {
                        self.clear_scene();
                        self.level = Some(scenes);
                        events.push(SessionEvent::LevelLoaded);
                    }
                    GameMessage::Bye => {}
                    // Messages of newer protocols this editor does not use.
                    #[allow(unreachable_patterns)]
                    _ => {}
                }
            }
            if !alive {
                self.disconnect();
            }
        }

        if let Some(job) = &mut self.run {
            let (out, finished) = job.poll(clock);
            lines.extend(out);
            if let Some(state) = finished {
                let text = match state {
                    JobState::Exited(Some(0)) => t("game.exited_ok").to_string(),
                    JobState::Exited(Some(code)) => tf("game.exited_code", &[("code", &code)]),
                    _ => t("game.exited").to_string(),
                };
                let level = if matches!(state, JobState::Exited(Some(c)) if c != 0) { Level::Error } else { Level::Info };
                lines.push(editor_line(JobKind::Run, level, text, clock));
                self.reset_live_state();
                events.push(SessionEvent::GameExited);
                if let Some(spark) = self.restart.take() {
                    self.run = None;
                    match self.run(&spark, clock) {
                        Ok(l) => lines.extend(l),
                        Err(e) => lines.push(editor_line(JobKind::Run, Level::Error, e, clock)),
                    }
                }
            } else if self.quit_sent.is_some_and(|t| t.elapsed() > QUIT_GRACE) {
                job.kill();
            }
        }

        if let Some(job) = &mut self.check {
            let (out, finished) = job.poll(clock);
            lines.extend(out);
            if let Some(state) = finished {
                let report = CheckReport::parse(job.stdout());
                let text = match &report {
                    Some(r) if r.ok => t("game.check_ok").to_string(),
                    Some(r) => tf("game.check_errors", &[("count", &r.diagnostics().count())]),
                    None => tf("game.check_broken", &[("state", &format!("{state:?}"))]),
                };
                let level = if report.as_ref().is_some_and(|r| r.ok) { Level::Info } else { Level::Error };
                lines.push(editor_line(JobKind::Check, level, text, clock));
                if let Some(r) = &report {
                    for e in &r.errors {
                        let place = match e.line {
                            Some(l) => format!("{}:{l}", e.file),
                            None => e.file.clone(),
                        };
                        lines.push(editor_line(JobKind::Check, Level::Error, format!("{place}: {}", e.message), clock));
                    }
                }
                events.push(SessionEvent::CheckDone(report));
            }
        }

        if let Some((output, job)) = &mut self.writer {
            let (out, finished) = job.poll(clock);
            lines.extend(out);
            if let Some(state) = finished {
                let ok = state == JobState::Exited(Some(0));
                let text = match output {
                    Output::Build => {
                        events.push(SessionEvent::BuildDone(ok));
                        if ok { t("game.build_ok").to_string() } else { tf("game.build_failed", &[("state", &format!("{state:?}"))]) }
                    }
                    Output::Import(source) => {
                        // The CLI prints the actual status (current/imported), options and any fallback before this line.
                        let text = match state {
                            JobState::Exited(Some(0)) => tf("asset.cache_ready", &[("path", &source.key())]),
                            JobState::Exited(Some(code)) => tf("asset.cache_failed", &[("path", &source.key()), ("code", &code)]),
                            _ => tf("asset.cache_stopped", &[("path", &source.key())]),
                        };
                        events.push(SessionEvent::ImportDone { ok, message: text.clone() });
                        text
                    }
                };
                lines.push(editor_line(job.kind, if ok { Level::Info } else { Level::Error }, text, clock));
                self.writer = None;
            }
        }
        if let Some(task) = self.courier.take_if(|task| task.worker.is_finished()) {
            let files = task.worker.join().unwrap_or_else(|_| Err(t("courier.interrupted").into()));
            events.push(SessionEvent::CourierDone { preview: task.preview, files });
        }
        (lines, events)
    }

    // ---------------------------------------------------------------- Debug panel

    pub fn debug_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let state = self.state();
        ui.horizontal(|ui| {
            let (color, text) = state_badge(state);
            ui.label(RichText::new(format!("{} {text}", icon::DOT)).color(color).strong());
            if let Some(h) = &self.hello {
                ui.label(RichText::new(format!("pid {} · {}", h.pid, h.engine)).small().color(theme::TEXT_DIM));
            }
        });
        if let Some(h) = &self.hello {
            ui.label(RichText::new(format!("GPU: {}", h.gpu)).small().color(theme::TEXT_DIM));
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let running = state != GameState::Stopped;
            if running {
                if ui.add_enabled(state != GameState::Stopping, egui::Button::new(format!("{} {}", icon::STOP, t("game.stop")))).clicked() {
                    actions.push(Action::Stop);
                }
            } else if ui.add(theme::primary_button(format!("{} {}", icon::RUN, t("game.run_devtools")))).clicked() {
                actions.push(Action::Run);
            }
            let live = matches!(state, GameState::Running | GameState::Paused);
            let pause_label =
                if self.paused { format!("{} {}", icon::RUN, t("game.resume")) } else { format!("{} {}", icon::PAUSE, t("game.pause")) };
            if ui.add_enabled(live, egui::Button::new(pause_label)).clicked() {
                actions.push(Action::TogglePause);
            }
            if ui
                .add_enabled(live, egui::Button::new(format!("{} {}", icon::STEP, t("game.step"))))
                .on_hover_text(t("game.step_hint"))
                .clicked()
            {
                actions.push(Action::Step);
            }
            if ui
                .add_enabled(live, egui::Button::new(format!("{} {}", icon::RELOAD, t("game.reload"))))
                .on_hover_text(t("game.reload_hint"))
                .clicked()
            {
                actions.push(Action::Reload);
            }
            let mut overlay = self.overlay;
            if ui.add_enabled(live, egui::Checkbox::new(&mut overlay, t("game.overlay"))).changed() {
                self.set_overlay(overlay);
            }
        });

        if let Some(err) = &self.script_error {
            ui.add_space(6.0);
            egui::Frame::new().fill(Color32::from_rgb(0x45, 0x1e, 0x22)).corner_radius(4).inner_margin(8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("{} {}", icon::ERROR, t("game.script_error"))).color(theme::ERROR).strong());
                ui.add(egui::Label::new(RichText::new(err).monospace().color(theme::TEXT)).wrap());
                if let Some(loc) = find_location(err)
                    && ui.link(tf("console.open_at", &[("file", &loc.file), ("line", &loc.line)])).clicked()
                {
                    actions.push(Action::OpenAt(PathBuf::from(&loc.file), loc.line));
                }
            });
        }

        ui.add_space(8.0);
        let Some(s) = self.stats.as_ref().filter(|_| state != GameState::Stopped) else {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if state == GameState::Starting { t("game.waiting") } else { t("game.not_running") })
                        .color(theme::TEXT_DIM),
                );
            });
            return;
        };
        egui::Grid::new("game-stats").num_columns(2).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            let row = |ui: &mut egui::Ui, k: &str, v: String| {
                ui.label(RichText::new(k).color(theme::TEXT_DIM));
                ui.label(RichText::new(v).monospace());
                ui.end_row();
            };
            row(ui, t("stats.fps"), fps_label(s.fps));
            row(ui, t("stats.frame"), format!("{:.2} ms  ({:.2} – {:.2})", s.frame_ms, s.min_frame_ms, s.max_frame_ms));
            row(ui, t("stats.engine_objects"), s.objects.to_string());
            row(ui, t("stats.draw_calls"), format!("{}  ({} {})", s.draw_calls, s.culled, t("stats.culled")));
            row(ui, t("stats.triangles"), group_digits(s.triangles));
            row(ui, t("stats.resolution"), format!("{} × {}", s.internal_size.0, s.internal_size.1));
            row(ui, t("stats.time"), format!("{:.1} s · #{}", s.time, s.frame));
        });
        ui.add_space(8.0);
        ui.label(RichText::new(t("stats.graph")).small().color(theme::TEXT_DIM));
        frame_graph(ui, &self.frame_ms);
    }

    // ---------------------------------------------------------------- Scene panel

    /// Projects without an authored scene can still inspect the external game. These side panels
    /// share the Live Scene selection; edits remain exclusive to that explicitly editable tab.
    pub(super) fn live_hierarchy_ui(&mut self, ui: &mut egui::Ui) {
        let Some(scene) = self.scene.as_ref() else {
            ui.weak(t("game.waiting"));
            return;
        };
        let panel_id = ui.make_persistent_id(("runtime-sidebar", self.hello.as_ref().map(|h| h.pid), self.scene_epoch));
        let (count, truncated) = scene_count(scene);
        let changed = runtime_filter(ui, panel_id, &mut self.scene_filter, count, truncated);
        let height = ui.available_height();
        if let Some(id) = live_tree(ui, &scene.objects, &self.scene_filter, self.selected, panel_id, height, changed) {
            self.selected = (self.selected != Some(id)).then_some(id);
        }
    }

    pub(super) fn live_inspector_ui(&self, ui: &mut egui::Ui) {
        let selected = self.scene.as_ref().and_then(|scene| scene.objects.iter().find(|obj| Some(obj.id) == self.selected));
        if let Some(object) = selected {
            runtime_object(ui, object);
        } else if let Some(stats) = &self.stats {
            let listed = self.scene.as_ref().map(game_object_count);
            runtime_summary(ui, t("status.external"), stats, listed);
        } else {
            ui.weak(t("game.waiting"));
        }
    }

    /// Unlike `plays`, navigation must have positive proof of the loaded file. Runtime slots and names are not document ids.
    fn authored_node(&self, doc: &SceneDocument) -> Option<(String, engine::NodeId)> {
        let selected = self.selected?;
        if doc.conflict || doc.kind() != engine::doc::FileKind::Scene || self.quit_sent.is_some() || self.restart.is_some() {
            return None;
        }
        let path = doc.game_path();
        if !self.level.as_ref()?.contains(&path) {
            return None;
        }
        let object = self.scene.as_ref()?.objects.iter().find(|object| object.id == selected)?;
        let id = engine::NodeId::new(object.node_id.as_deref()?).ok()?;
        doc.object(&id)?;
        Some((path, id))
    }

    /// Only the explicit reveal button returns an authoring selection. Merely inspecting a runtime row never changes the scene.
    pub fn scene_ui(&mut self, ui: &mut egui::Ui, doc: Option<&SceneDocument>, behind: bool) -> Option<engine::NodeId> {
        let target = doc.filter(|_| !behind).and_then(|doc| self.authored_node(doc));
        let mut reveal = None;
        let Self { scene, scene_filter, selected: selection, link, scene_epoch, hello, .. } = self;
        let Some(scene) = scene.as_mut() else {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(t("scene.empty")).color(theme::TEXT_DIM)));
            return None;
        };
        // A script-only project can still edit its live game. With an open document, unmatched objects are read-only.
        let editable_link = link.as_ref().filter(|_| doc.is_none() || target.is_some());
        let panel_id = ui.make_persistent_id(("scene-tree", hello.as_ref().map(|h| h.pid), *scene_epoch));
        let query_changed = ui
            .horizontal(|ui| {
                if selection.is_some() && theme::icon_button_sized(ui, icon::ARROW_LEFT, false, t("tab.scene"), 20.0).clicked() {
                    *selection = None;
                }
                if selection.is_some()
                    && let Some((path, id)) = &target
                {
                    let wide = ui.available_width() >= 410.0;
                    let button = ui.push_id((panel_id, "reveal", path, id), |ui| {
                        let label = t("scene.reveal_authored");
                        if wide {
                            ui.small_button(label).on_hover_text(format!("{path} · {id}"))
                        } else {
                            theme::icon_button_sized(ui, icon::SCENE, false, &format!("{label}\n{path} · {id}"), 20.0)
                        }
                    });
                    if button.inner.clicked() {
                        reveal = Some(id.clone());
                    }
                }
                let search_width = (ui.available_width() * 0.34).clamp(54.0, 180.0);
                let changed = ui
                    .add(
                        egui::TextEdit::singleline(scene_filter)
                            .id(panel_id.with("search"))
                            .hint_text(format!("{} {}", icon::SEARCH, t("scene.filter")))
                            .desired_width(search_width),
                    )
                    .changed();
                let c = &scene.camera;
                let camera = format!("{} {}  →  {}  · fov {:.0}°", t("scene.camera"), vec3(&c.position), vec3(&c.forward), c.fov);
                ui.label(RichText::new(icon::CAMERA).color(theme::TEXT_DIM)).on_hover_text(&camera);
                let (count, truncated) = scene_count(scene);
                let color = if truncated { theme::WARN } else { theme::TEXT_DIM };
                ui.add(egui::Label::new(RichText::new(&count).small().color(color)).truncate())
                    .on_hover_text(format!("{count}\n{}", t("stats.object_hint")));
                if ui.available_width() > 265.0 {
                    ui.add(egui::Label::new(RichText::new(camera).small().color(theme::TEXT_DIM)).truncate());
                }
                changed
            })
            .inner;
        ui.separator();

        // On a short bottom dock the properties cannot fit below the tree. Give each side its own
        // scroll area; when docked in a tiny column the back arrow returns to the list instead.
        let height = ui.available_height();
        if query_changed && ui.available_width() < 520.0 && height < 145.0 {
            // In details-only mode typing in the search bar must make the results visible.
            *selection = None;
        }
        let selected = *selection;
        let clicked = if let Some(id) = selected {
            if ui.available_width() >= 520.0 {
                ui.columns_const::<2, _>(|[tree, details]| {
                    let clicked = live_tree(tree, &scene.objects, scene_filter, selected, panel_id, height, query_changed);
                    live_inspector(details, scene, id, panel_id, editable_link);
                    clicked
                })
            } else {
                let clicked = if height >= 145.0 {
                    let result = live_tree(ui, &scene.objects, scene_filter, selected, panel_id, height * 0.42, query_changed);
                    ui.separator();
                    result
                } else {
                    None
                };
                live_inspector(ui, scene, id, panel_id, editable_link);
                clicked
            }
        } else {
            live_tree(ui, &scene.objects, scene_filter, None, panel_id, height, query_changed)
        };
        if let Some(id) = clicked {
            *selection = (selected != Some(id)).then_some(id);
            return None;
        }
        reveal.filter(|_| selection.is_some())
    }
}

// Snapshots omit transient render/physics helpers. A large snapshot can be
// truncated, in which case its total is still the authoritative game count.
fn game_object_count(scene: &SceneSnapshot) -> usize {
    scene.total.max(scene.objects.len())
}

fn scene_count(scene: &SceneSnapshot) -> (String, bool) {
    let shown = scene.objects.len();
    if scene.total > shown {
        (tf("scene.count_truncated", &[("shown", &shown), ("total", &scene.total)]), true)
    } else {
        (tf("scene.count", &[("count", &shown)]), false)
    }
}

pub(super) fn runtime_filter(ui: &mut egui::Ui, id: egui::Id, filter: &mut String, count: String, truncated: bool) -> bool {
    ui.horizontal(|ui| {
        let width = (ui.available_width() * 0.53).clamp(54.0, 210.0);
        let changed = ui
            .add(
                egui::TextEdit::singleline(filter)
                    .id(id.with("filter"))
                    .hint_text(format!("{} {}", icon::SEARCH, t("scene.filter")))
                    .desired_width(width),
            )
            .changed();
        let color = if truncated { theme::WARN } else { theme::TEXT_DIM };
        ui.add(egui::Label::new(RichText::new(&count).small().color(color)).truncate())
            .on_hover_text(format!("{count}\n{}", t("stats.object_hint")));
        changed
    })
    .inner
}

fn runtime_properties(ui: &mut egui::Ui, title: String, rows: &[(&str, String)]) {
    egui::ScrollArea::vertical()
        .id_salt(("runtime-properties", &title))
        .auto_shrink(false)
        .min_scrolled_height(ui.spacing().interact_size.y)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            let heading = format!("{}  {title}", icon::LIVE);
            ui.add(egui::Label::new(RichText::new(heading).strong().color(theme::OK)).truncate()).on_hover_text(title);
            for (name, value) in rows {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() * 0.37).min(128.0);
                    ui.add_sized([width, 18.0], egui::Label::new(RichText::new(*name).small().color(theme::TEXT_DIM)).truncate())
                        .on_hover_text(*name);
                    ui.add(egui::Label::new(RichText::new(value).monospace().size(11.0)).truncate()).on_hover_text(value);
                });
            }
        });
}

pub(super) fn runtime_object(ui: &mut egui::Ui, object: &ObjectInfo) {
    let name = if object.name.is_empty() { format!("#{}", object.id) } else { format!("{}  ·  #{}", object.name, object.id) };
    runtime_properties(
        ui,
        name,
        &[
            (t("scene.position"), vec3(&object.position)),
            (t("scene.rotation"), vec3(&object.rotation_deg)),
            (t("scene.scale"), vec3(&object.scale)),
            (t("scene.world_position"), vec3(&object.world_position)),
        ],
    );
}

pub(super) fn runtime_summary(ui: &mut egui::Ui, source: &str, stats: &Stats, listed: Option<usize>) {
    // Before the first external scene arrives only the raw engine count is known.
    // Stats and Scene can arrive on separate frames. Never estimate a helper count
    // by subtracting values from unrelated frames.
    let count = match listed {
        Some(n) => (t("stats.objects"), n.to_string()),
        None => (t("stats.engine_objects"), stats.objects.to_string()),
    };
    let state = if stats.paused { GameState::Paused } else { GameState::Running };
    runtime_properties(
        ui,
        format!("{source} · {}", state_label(state).1),
        &[
            count,
            (t("stats.time"), format!("{:.1} s · #{}", stats.time, stats.frame)),
            (t("stats.resolution"), format!("{} × {}", stats.internal_size.0, stats.internal_size.1)),
            (t("stats.fps"), fps_label(stats.fps)),
        ],
    );
}

/// Reserve a fixed gutter for a single virtualized row, even at great depth.
pub(super) fn tree_gutter(ui: &mut egui::Ui, depth: usize, open: Option<bool>, filtered: bool) -> bool {
    ui.add_space((depth as f32 * 12.0).min(ui.available_width() * 0.45));
    if let Some(open) = open {
        let glyph = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
        let hint = if open { t("game.collapse_children") } else { t("game.expand_children") };
        theme::icon_button_sized(ui, glyph, false, hint, 18.0).clicked()
    } else {
        if !filtered {
            ui.add_space(18.0);
        }
        false
    }
}

fn live_inspector(
    ui: &mut egui::Ui,
    scene: &mut SceneSnapshot,
    id: u32,
    panel_id: egui::Id,
    link: Option<&Link<EditorCommand, GameMessage>>,
) {
    if let Some(obj) = scene.objects.iter_mut().find(|o| o.id == id) {
        egui::ScrollArea::both()
            .id_salt(panel_id.with(("details", id)))
            .auto_shrink([false, false])
            .min_scrolled_height(ui.spacing().interact_size.y)
            .show(ui, |ui| ui.push_id((panel_id, id), |ui| inspector(ui, obj, link)));
    }
}

fn live_tree(
    ui: &mut egui::Ui,
    objects: &[ObjectInfo],
    query: &str,
    selected: Option<u32>,
    panel_id: egui::Id,
    height: f32,
    reset_scroll: bool,
) -> Option<u32> {
    let mut clicked = None;
    let filter = query.trim().to_lowercase();
    let rows = if filter.is_empty() {
        scene_rows(objects, |id, depth| ui.data(|data| data.get_temp(panel_id.with(id))).unwrap_or(depth == 0))
    } else {
        objects.iter().filter(|o| display_name(o).to_lowercase().contains(&filter)).map(|o| (o, 0, false)).collect()
    };
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(panel_id)
        .auto_shrink([false, false])
        .min_scrolled_height(ui.spacing().interact_size.y)
        .max_height(height);
    if reset_scroll {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    // Keep the list at the selected row when it moves between a full-width panel and a column.
    ui.scope_builder(egui::UiBuilder::new().id(panel_id.with("tree-layout")), |ui| {
        scroll.show_rows(ui, ui.spacing().interact_size.y, rows.len(), |ui, range| {
            for &(object, depth, has_children) in &rows[range] {
                ui.push_id(panel_id.with(object.id), |ui| {
                    ui.horizontal(|ui| {
                        let id = panel_id.with(object.id);
                        let open = has_children.then(|| ui.data(|data| data.get_temp(id)).unwrap_or(depth == 0));
                        if tree_gutter(ui, depth, open, !filter.is_empty())
                            && let Some(open) = open
                        {
                            ui.data_mut(|data| data.insert_temp(id, !open));
                        }
                        if object_row(ui, object, selected == Some(object.id), has_children).clicked() {
                            clicked = Some(object.id);
                        }
                    });
                });
            }
        });
    });
    clicked
}

impl Drop for GameSession {
    /// Closing the project closes its game: politely first, then the hard way.
    fn drop(&mut self) {
        if let (Some(job), Some(link)) = (self.run.as_mut(), self.link.as_ref())
            && job.is_running()
            && link.send(EditorCommand::Quit)
        {
            let clock = Instant::now();
            let until = Instant::now() + Duration::from_millis(800);
            while Instant::now() < until && job.is_running() {
                let _ = job.poll(&clock);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // `Job::drop` kills whatever is still running.
    }
}

fn state_badge(state: GameState) -> (Color32, &'static str) {
    match state {
        GameState::Stopped => (theme::TEXT_DIM, t("game.state_stopped")),
        GameState::Starting => (theme::INFO, t("game.state_starting")),
        GameState::Running => (theme::OK, t("game.state_running")),
        GameState::Paused => (theme::WARN, t("game.state_paused")),
        GameState::Stopping => (theme::TEXT_DIM, t("game.state_stopping")),
    }
}

pub fn state_label(state: GameState) -> (Color32, &'static str) {
    state_badge(state)
}

/// Zero is the initial counter before the first timing sample, not a measured frame rate.
pub(super) fn fps_label(fps: f32) -> String {
    if !fps.is_finite() || fps <= 0.0 {
        "—".into()
    } else if fps < 1.0 {
        "<1".into()
    } else {
        format!("{fps:.0}")
    }
}

fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Frame times as bars, with 60 and 30 FPS lines.
fn frame_graph(ui: &mut egui::Ui, samples: &VecDeque<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().max(120.0), 90.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, theme::SURFACE);
    let max_ms = samples.iter().copied().fold(40.0_f32, f32::max).min(250.0);
    let y = |ms: f32| rect.bottom() - (ms / max_ms).clamp(0.0, 1.0) * rect.height();
    for (ms, label) in [(1000.0 / 60.0, "60"), (1000.0 / 30.0, "30")] {
        let yy = y(ms);
        painter.line_segment([pos2(rect.left(), yy), pos2(rect.right(), yy)], Stroke::new(1.0, Color32::from_gray(70)));
        painter.text(
            pos2(rect.left() + 3.0, yy - 1.0),
            egui::Align2::LEFT_BOTTOM,
            label,
            egui::FontId::proportional(10.0),
            Color32::from_gray(110),
        );
    }
    if samples.is_empty() {
        return;
    }
    let w = rect.width() / HISTORY as f32;
    let start = HISTORY - samples.len();
    for (i, &ms) in samples.iter().enumerate() {
        let x = rect.left() + (start + i) as f32 * w;
        let color = if ms > 1000.0 / 30.0 {
            theme::ERROR
        } else if ms > 1000.0 / 60.0 + 0.5 {
            theme::WARN
        } else {
            theme::OK
        };
        painter.rect_filled(egui::Rect::from_min_max(pos2(x, y(ms)), pos2(x + w.max(1.0), rect.bottom())), 0.0, color);
    }
}

fn display_name(o: &ObjectInfo) -> String {
    if o.name.is_empty() { format!("#{}", o.id) } else { o.name.clone() }
}

fn object_row(ui: &mut egui::Ui, o: &ObjectInfo, selected: bool, has_children: bool) -> egui::Response {
    let kind = if o.light {
        icon::POINT_LIGHT
    } else if o.body.is_some() {
        icon::BODY
    } else if o.mesh.is_some() {
        icon::MODEL
    } else if has_children {
        icon::FOLDER
    } else {
        icon::EMPTY
    };
    let mut text = RichText::new(format!("{kind} {}", display_name(o)));
    if !o.visible {
        text = text.color(theme::TEXT_DIM).italics();
    }
    // show_rows assumes a constant row height, even for long names in a deeply nested branch.
    ui.add(egui::Button::selectable(selected, text).truncate()).on_hover_text(display_name(o))
}

fn scene_rows(objects: &[ObjectInfo], is_open: impl Fn(u32, usize) -> bool) -> Vec<(&ObjectInfo, usize, bool)> {
    let ids: HashSet<u32> = objects.iter().map(|object| object.id).collect();
    let mut children: BTreeMap<Option<u32>, Vec<&ObjectInfo>> = BTreeMap::new();
    for object in objects {
        // A truncated snapshot can omit the parent while carrying one of its children.
        let parent = object.parent.filter(|id| ids.contains(id));
        children.entry(parent).or_default().push(object);
    }
    let mut pending = Vec::new();
    let mut rows = Vec::new();
    let mut visited = HashSet::new();
    if let Some(roots) = children.get(&None) {
        pending.extend(roots.iter().rev().map(|&object| (object, 0)));
    }
    while let Some((object, depth)) = pending.pop() {
        if !visited.insert(object.id) {
            continue;
        }
        let direct_children = children.get(&Some(object.id));
        rows.push((object, depth, direct_children.is_some()));
        if let Some(direct_children) = direct_children
            && is_open(object.id, depth)
        {
            pending.extend(direct_children.iter().rev().map(|&child| (child, depth + 1)));
        }
    }
    rows
}

#[cfg(test)]
#[test]
fn live_scene_can_expand_the_full_scene_depth() {
    let objects: Vec<_> =
        (0..engine::doc::MAX_DEPTH as u32).map(|id| ObjectInfo { id, parent: id.checked_sub(1), ..Default::default() }).collect();
    let rows = scene_rows(&objects, |_, _| true);
    assert_eq!(rows.len(), objects.len());
    assert_eq!(rows.last().map(|(object, depth, _)| (object.id as usize, *depth)), Some((objects.len() - 1, objects.len() - 1)));
    assert_eq!(scene_rows(&objects, |_, _| false).len(), 1);
}

#[cfg(test)]
#[test]
fn live_scene_only_keeps_selection_for_the_same_object() {
    let mut game = GameSession::new(Path::new("."));
    let object = ObjectInfo { id: 7, node_id: Some("cube".into()), ..Default::default() };
    let mut snapshot = SceneSnapshot { frame: 10, objects: vec![object.clone()], ..Default::default() };
    assert!(!scene_count(&snapshot).1);
    assert_eq!(game_object_count(&snapshot), 1);
    game.accept_scene(snapshot.clone());
    game.selected = Some(7);
    snapshot.frame += 1;
    game.accept_scene(snapshot.clone());
    assert_eq!(game.selected, Some(7));

    snapshot.objects[0].node_id = Some("different".into());
    game.accept_scene(snapshot.clone());
    assert_eq!(game.selected, None, "a recycled runtime id must not receive edits");
    game.selected = Some(7);
    snapshot.objects = vec![ObjectInfo { id: 8, parent: Some(7), ..Default::default() }];
    snapshot.total = 20_001;
    assert_eq!(game_object_count(&snapshot), 20_001);
    let (label, truncated) = scene_count(&snapshot);
    assert!(truncated && label.contains("20001"), "{label}");
    assert_eq!(scene_rows(&snapshot.objects, |_, _| true)[0].1, 0, "orphan must remain reachable");
    game.accept_scene(snapshot.clone());
    assert_eq!(game.selected, None);
    snapshot.objects.push(object);
    game.accept_scene(snapshot);
    assert_eq!(game.selected, None, "a hidden selection must not reappear later");
}

#[cfg(test)]
#[test]
fn live_scene_resets_identity_and_filters_on_level_change_or_restart() {
    let mut game = GameSession::new(Path::new("."));
    let object = ObjectInfo { id: 1, ..Default::default() };
    let snapshot = SceneSnapshot { frame: 50, objects: vec![object], ..Default::default() };
    for boundary in [GameSession::clear_scene, GameSession::reset_live_state] {
        game.accept_scene(snapshot.clone());
        game.selected = Some(1);
        game.scene_filter = "old".into();
        let epoch = game.scene_epoch;
        boundary(&mut game);
        assert!(game.scene.is_none() && game.selected.is_none() && game.scene_filter.is_empty());
        assert_ne!(game.scene_epoch, epoch);
    }

    game.accept_scene(snapshot.clone());
    game.selected = Some(1);
    game.accept_scene(SceneSnapshot { frame: 0, ..snapshot });
    assert_eq!(game.selected, None, "older protocols can restart without Level");
}

#[cfg(test)]
#[test]
fn live_reveal_requires_a_matching_file_stable_node_and_explicit_click() {
    let root = Path::new("game");
    let doc = SceneDocument::from_text(
        root,
        &root.join("levels/main.scene"),
        "[scene]\nformat_version = 2\n\n[[node]]\nid = \"hero\"\nname = \"Player\"\n",
    )
    .unwrap();
    let mut game = GameSession::new(root);
    let object = ObjectInfo { id: 7, name: "Player".into(), node_id: Some("hero".into()), ..Default::default() };
    let snapshot = SceneSnapshot { frame: 50, objects: vec![object], ..Default::default() };
    game.accept_scene(snapshot.clone());
    game.selected = Some(7);
    assert!(game.authored_node(&doc).is_none(), "old peers without a Level cannot prove ownership");
    game.level = Some(vec!["other/main.scene".into()]);
    assert!(game.authored_node(&doc).is_none(), "a matching basename is insufficient");
    game.level = Some(vec!["levels/main.scene".into()]);
    for wrong in [None, Some("runtime".into()), Some("invalid id".into())] {
        game.scene.as_mut().unwrap().objects[0].node_id = wrong;
        assert!(game.authored_node(&doc).is_none(), "a name and a runtime slot are not an authored id");
    }
    game.scene = Some(snapshot.clone());
    let ctx = egui::Context::default();
    theme::apply(&ctx, 1.5);
    let mut frame = |events, behind| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(820.0, 120.0))),
            events,
            ..Default::default()
        };
        let mut choice = None;
        let mut out = ctx.run_ui(input, |ui| {
            choice = game.scene_ui(ui, Some(&doc), behind);
        });
        out.textures_delta.clear();
        let button = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text) if text.galley.text() == t("scene.reveal_authored") => Some(text.visual_bounding_rect().center()),
            _ => None,
        });
        (choice, button)
    };
    assert_eq!(frame(vec![], true), (None, None), "an out-of-sync game cannot navigate the document");
    let (choice, point) = frame(vec![], false);
    assert!(choice.is_none(), "viewing a row must not replace the authored selection");
    let pos = point.expect("matching node offers Show in scene");
    let click = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    assert!(frame(vec![egui::Event::PointerMoved(pos), click(true)], false).0.is_none());
    assert_eq!(frame(vec![click(false)], false).0, Some(engine::NodeId::new("hero").unwrap()));
    assert!(!doc.is_dirty() && doc.selection().is_empty());
    assert_eq!(game.scene.as_ref(), Some(&snapshot), "navigation never copies runtime edits");
    game.accept_scene(SceneSnapshot { frame: 0, ..snapshot });
    assert!(game.level.is_none(), "a restart invalidates the previous Level confirmation");
}

#[cfg(test)]
#[test]
fn live_scene_details_are_reachable_in_short_docks() {
    let mut game = GameSession::new(Path::new("."));
    let object = ObjectInfo { id: 7, name: "Player".into(), ..Default::default() };
    game.accept_scene(SceneSnapshot { objects: vec![object], ..Default::default() });
    game.selected = Some(7);
    let ctx = egui::Context::default();
    theme::apply(&ctx, 1.5);
    for width in [820.0, 250.0] {
        let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 120.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            child.set_clip_rect(dock);
            assert!(game.scene_ui(&mut child, None, false).is_none());
        });
        out.textures_delta.clear();
        assert!(
            out.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text().contains("id 7") && shape.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()))
            }),
            "selected object hidden in {width} × 120 dock"
        );
    }
}

#[cfg(test)]
#[test]
fn live_side_panels_show_the_shared_selection_without_writing_to_the_scene() {
    let mut game = GameSession::new(Path::new("."));
    let object = ObjectInfo { id: 8, name: "Runner".into(), position: [Some(1.0); 3], ..Default::default() };
    let scene = SceneSnapshot { objects: vec![object], ..Default::default() };
    game.accept_scene(scene.clone());
    game.selected = Some(8);
    let ctx = egui::Context::default();
    theme::apply(&ctx, 1.5);
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let mut tree = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(260.0, 100.0))));
        game.live_hierarchy_ui(&mut tree);
        let mut details = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(pos2(0.0, 125.0), vec2(260.0, 140.0))));
        game.live_inspector_ui(&mut details);
    });
    out.textures_delta.clear();
    for label in ["Runner", "#8", t("scene.position")] {
        assert!(
            out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(label))),
            "missing {label}"
        );
    }
    assert_eq!(game.scene.as_ref(), Some(&scene));
    assert_eq!(game.selected, Some(8));
}

#[cfg(test)]
#[test]
fn fps_label_does_not_report_zero_before_the_first_sample() {
    assert_eq!(fps_label(0.0), "—");
    assert_eq!(fps_label(f32::NAN), "—");
    assert_eq!(fps_label(0.1), "<1");
    assert_eq!(fps_label(59.9), "60");
}

fn num(v: Option<f32>) -> String {
    match v {
        Some(v) => format!("{v:.2}"),
        None => "NaN".into(),
    }
}

fn vec3(v: &[Option<f32>; 3]) -> String {
    format!("({}, {}, {})", num(v[0]), num(v[1]), num(v[2]))
}

/// An editable x / y / z row. `Some(values)` when the user changed one of them to a finite number.
/// (`NaN` components of the snapshot show as 0; nothing is sent unless the user edits.)
fn vec3_edit_row(ui: &mut egui::Ui, label: &str, v: &mut [Option<f32>; 3], speed: f64, enabled: bool) -> Option<[f32; 3]> {
    ui.label(RichText::new(label).color(theme::TEXT_DIM));
    let mut vals = [v[0].unwrap_or(0.0), v[1].unwrap_or(0.0), v[2].unwrap_or(0.0)];
    let mut changed = false;
    ui.horizontal(|ui| {
        for x in vals.iter_mut() {
            changed |= ui.add_enabled(enabled, egui::DragValue::new(x).speed(speed).max_decimals(3)).changed();
        }
    });
    ui.end_row();
    if changed && vals.iter().all(|x| x.is_finite()) {
        *v = vals.map(Some);
        Some(vals)
    } else {
        None
    }
}

/// Which field of an object an inspector edit changes.
enum Edit {
    Position([f32; 3]),
    Rotation([f32; 3]),
    Scale([f32; 3]),
    Visible(bool),
}

/// The `SetObject` command for one edit (all other fields stay `None` = unchanged).
fn set_object(id: u32, edit: Edit) -> EditorCommand {
    let (mut position, mut rotation_deg, mut scale, mut visible) = (None, None, None, None);
    match edit {
        Edit::Position(v) => position = Some(v),
        Edit::Rotation(v) => rotation_deg = Some(v),
        Edit::Scale(v) => scale = Some(v),
        Edit::Visible(v) => visible = Some(v),
    }
    EditorCommand::SetObject { id, name: None, position, rotation_deg, scale, visible }
}

/// Inspector of the selected object. Transform and visibility are editable while the game is linked: every edit is
/// sent as `SetObject` (a runtime change, undone by Reload; no undo yet).
fn inspector(ui: &mut egui::Ui, o: &mut ObjectInfo, link: Option<&Link<EditorCommand, GameMessage>>) {
    ui.label(RichText::new(format!("{}  ·  id {}", display_name(o), o.id)).strong());
    let live = link.is_some_and(Link::is_alive);
    let id = o.id;
    let mut cmd: Option<EditorCommand> = None;
    egui::Grid::new("inspector").num_columns(2).spacing([12.0, 3.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(theme::TEXT_DIM));
            ui.label(RichText::new(v).monospace());
            ui.end_row();
        };
        if let Some(p) = vec3_edit_row(ui, t("scene.position"), &mut o.position, 0.05, live) {
            cmd = Some(set_object(id, Edit::Position(p)));
        }
        row(ui, t("scene.world_position"), vec3(&o.world_position));
        if let Some(r) = vec3_edit_row(ui, t("scene.rotation"), &mut o.rotation_deg, 0.5, live) {
            cmd = Some(set_object(id, Edit::Rotation(r)));
        }
        if let Some(s) = vec3_edit_row(ui, t("scene.scale"), &mut o.scale, 0.01, live) {
            cmd = Some(set_object(id, Edit::Scale(s)));
        }
        ui.label(RichText::new(t("scene.visible")).color(theme::TEXT_DIM));
        let mut visible = o.visible;
        if ui.add_enabled(live, egui::Checkbox::without_text(&mut visible)).changed() {
            o.visible = visible;
            cmd = Some(set_object(id, Edit::Visible(visible)));
        }
        ui.end_row();
        if let Some(m) = o.mesh {
            row(ui, t("scene.mesh"), format!("#{m}"));
        }
        if let Some([min, max]) = &o.bounds {
            row(ui, t("scene.bounds"), format!("{} … {}", vec3(min), vec3(max)));
        }
        if let Some(b) = &o.body {
            row(ui, t("scene.body"), format!("{} · v = {}", b.kind, vec3(&b.velocity)));
        }
        if let Some(p) = o.parent {
            row(ui, t("scene.parent"), format!("#{p}"));
        }
    });
    if let (Some(cmd), Some(link)) = (cmd, link) {
        link.send(cmd);
    }
}
