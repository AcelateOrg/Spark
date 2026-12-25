//! The editor window: switches between the welcome screen and an open project, owns the settings.

use std::path::{Path, PathBuf};
use std::{cell::Cell, rc::Rc};

use eframe::egui;
use spark_project::{NotAProject, template::Template};

use crate::i18n::{self, t, tf};
use crate::settings::Settings;
use crate::theme;
use crate::toasts::Toasts;
use crate::welcome::WelcomeScreen;
use crate::workspace::Workspace;

/// The window with a project open, on the welcome screen, and at least.
pub const WORK_SIZE: [f32; 2] = [1440.0, 880.0];
pub const HUB_SIZE: [f32; 2] = [900.0, 640.0];
pub const MIN_SIZE: [f32; 2] = [820.0, 520.0];

/// What a screen asks the app to do.
#[derive(Debug)]
pub enum AppAction {
    OpenProject(PathBuf),
    /// New game from the template in `dir` (created), then open it.
    CreateProject {
        dir: PathBuf,
        title: String,
        template: Template,
        /// Make it a Git repository too.
        git: bool,
    },
    CloseProject,
    /// The welcome screen received a project from other people, who are still connected.
    OpenShared(PathBuf),
    /// Language / scale / ... changed: apply and save.
    SettingsChanged,
    Quit,
}

enum Screen {
    Welcome(WelcomeScreen),
    Workspace(Box<Workspace>),
}

pub struct EditorApp {
    settings: Settings,
    /// What this window last loaded or saved, not the live state of other windows.
    saved_settings: Option<Settings>,
    screen: Screen,
    toasts: Toasts,
    /// The window has the size for a project, not for the welcome screen.
    wide: bool,
    applied_scale: f32,
    window_title: String,
    /// The window close button was pressed with unsaved files: ask first.
    confirm_quit: bool,
    quit_origin: Option<(egui::Id, egui::LayerId)>,
    quit_confirmed: bool,
    smoke: Option<Rc<Cell<bool>>>,
    screenshot_requested: bool,
    /// `SPARK_EDITOR_SCREENSHOT=out.png`: draw a few frames, save the window as a PNG and quit (docs, UI review).
    shot: Option<Shot>,
}

/// A screenshot of the editor for the docs and for reviewing the UI.
struct Shot {
    path: PathBuf,
    /// `SPARK_EDITOR_SHOT_STATE`: comma-separated setup steps, such as `select`, `script`, `game` or `play`.
    state: String,
    frame: u32,
    requested: bool,
    /// `SPARK_EDITOR_SHOT_POINTER=x,y[,left|right]`: where the mouse rests, and a click made there early on.
    pointer: Option<(egui::Pos2, Option<egui::PointerButton>)>,
    /// `SPARK_EDITOR_SHOT_MOUSE`: what the mouse does before the picture, see [`ShotMouse`].
    mouse: Option<ShotMouse>,
    /// When everything was ready for the picture.
    ready: Option<std::time::Instant>,
}

/// Steps of the mouse for a screenshot, separated by spaces: `x,y` moves there, `down` and `up` press and release the left
/// button, `click` does both, `alt`, `shift` and `ctrl` hold a key or let it go, `key:Enter` presses one, `wait` lets a few
/// frames pass.
struct ShotMouse {
    steps: std::collections::VecDeque<String>,
    at: egui::Pos2,
    /// Frames spent on the current step.
    spent: u32,
    held: egui::Modifiers,
}

impl ShotMouse {
    /// Frames one move takes: tools see a drag, not a jump.
    const MOVE: u32 = 6;

    fn new(text: &str) -> Self {
        Self { steps: text.split_whitespace().map(str::to_owned).collect(), at: egui::Pos2::ZERO, spent: 0, held: Default::default() }
    }

    fn play(&mut self, events: &mut Vec<egui::Event>) {
        let Some(step) = self.steps.front().cloned() else { return };
        let (pos, modifiers) = (self.at, self.held);
        let press = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
        self.spent += 1;
        let mut last = 2;
        if let Some((to, _)) = shot_pointer(&step) {
            self.at += (to - self.at) / (Self::MOVE + 1).saturating_sub(self.spent).max(1) as f32;
            events.push(egui::Event::PointerMoved(self.at));
            last = Self::MOVE;
        } else if self.spent == 1 {
            match step.as_str() {
                "down" | "click" => events.push(press(true)),
                "up" => events.push(press(false)),
                "alt" => self.held.alt = !self.held.alt,
                "shift" => self.held.shift = !self.held.shift,
                "ctrl" => {
                    self.held.ctrl = !self.held.ctrl;
                    self.held.command = self.held.ctrl;
                }
                "wait" => {}
                // `_` stands for a space.
                step if step.starts_with("text:") => events.push(egui::Event::Text(step[5..].replace('_', " "))),
                step => match step.strip_prefix("key:").and_then(egui::Key::from_name) {
                    Some(key) => events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }),
                    None => log::warn!("unknown mouse step: {step}"),
                },
            }
        } else if step == "click" {
            events.push(press(false));
        }
        if step == "wait" {
            last = 15;
        }
        if self.spent >= last {
            self.spent = 0;
            self.steps.pop_front();
        }
    }
}

fn shot_pointer(text: &str) -> Option<(egui::Pos2, Option<egui::PointerButton>)> {
    let mut parts = text.split(',').map(str::trim);
    let at = egui::pos2(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let button = match parts.next() {
        Some("left") => Some(egui::PointerButton::Primary),
        Some("right") => Some(egui::PointerButton::Secondary),
        _ => None,
    };
    Some((at, button))
}

impl EditorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, target: Option<PathBuf>, smoke: Option<Rc<Cell<bool>>>) -> Self {
        let screenshot = std::env::var_os("SPARK_EDITOR_SCREENSHOT");
        let saved_settings = if smoke.is_some() || screenshot.is_some() { None } else { Settings::load() };
        engine::blend::choose(saved_settings.as_ref().and_then(|s| s.blender_path.clone()));
        let mut settings = saved_settings.clone().unwrap_or_default();
        if screenshot.is_some() {
            if let Some(paths) = std::env::var_os("SPARK_EDITOR_SHOT_RECENT") {
                for path in std::env::split_paths(&paths) {
                    if let Some(title) = path.file_name() {
                        settings.touch_recent(&path, &title.to_string_lossy());
                    }
                }
            }
            settings.language =
                std::env::var("SPARK_EDITOR_SHOT_LANG").ok().and_then(|code| i18n::Lang::ALL.into_iter().find(|lang| lang.code() == code));
            if let Some(scale) = std::env::var("SPARK_EDITOR_SHOT_SCALE").ok().and_then(|scale| scale.parse::<f32>().ok())
                && (0.75..=2.5).contains(&scale)
            {
                settings.ui_scale = scale;
            }
        }
        i18n::set_lang(settings.language());
        crate::keys::install(&settings.keymap, settings.play_key);
        theme::apply(&cc.egui_ctx, settings.ui_scale);
        let mut app = Self {
            screen: Screen::Welcome(WelcomeScreen::new(&settings)),
            applied_scale: settings.ui_scale,
            wide: target.is_some(),
            settings,
            saved_settings,
            toasts: Toasts::default(),
            window_title: String::new(),
            confirm_quit: false,
            quit_origin: None,
            quit_confirmed: false,
            smoke,
            screenshot_requested: false,
            shot: screenshot.map(|p| Shot {
                path: PathBuf::from(p),
                state: std::env::var("SPARK_EDITOR_SHOT_STATE").unwrap_or_default(),
                frame: 0,
                requested: false,
                mouse: std::env::var("SPARK_EDITOR_SHOT_MOUSE").ok().map(|text| ShotMouse::new(&text)),
                pointer: std::env::var("SPARK_EDITOR_SHOT_POINTER").ok().and_then(|text| shot_pointer(&text)),
                ready: None,
            }),
        };
        if let Some(path) = target {
            app.open_project(&path, None);
            if path.is_file()
                && let Screen::Workspace(ws) = &mut app.screen
            {
                ws.open_startup_file(&path, &mut app.toasts);
            }
        }
        app
    }

    fn open_project(&mut self, path: &Path, created: Option<Template>) {
        let root = spark_project::find_root(path);
        match spark_project::detect(&root) {
            Ok(project) => {
                self.close_project();
                for w in &project.warnings {
                    self.toasts.warning(w.clone());
                }
                self.settings.touch_recent(&project.root, &project.title);
                self.save_settings();
                let mut ws = Workspace::open(project, &self.settings, &mut self.toasts);
                if let Some(template) = created {
                    ws.start_template(template, &mut self.settings, &mut self.toasts);
                }
                self.screen = Screen::Workspace(Box::new(ws));
            }
            Err(e) => {
                self.toasts.error(describe(&e));
                if let Screen::Welcome(w) = &mut self.screen {
                    w.refresh(&self.settings);
                }
            }
        }
    }

    /// The welcome screen is a small window, a project a large one. A size the person chose stays as it is.
    fn fit_window(&mut self, ctx: &egui::Context) {
        let work = matches!(self.screen, Screen::Workspace(_));
        if self.wide == work || self.smoke.is_some() || self.shot.is_some() {
            return;
        }
        self.wide = work;
        let (from, to) = if work { (HUB_SIZE, WORK_SIZE) } else { (WORK_SIZE, HUB_SIZE) };
        let (size, outer, screen, free) = ctx.input(|i| {
            let v = i.viewport();
            let free = !v.maximized.unwrap_or(false) && !v.fullscreen.unwrap_or(false);
            (v.inner_rect.map(|r| r.size()), v.outer_rect, v.monitor_size, free)
        });
        // The viewport counts in points of the interface, the first size was given in points of the system.
        let zoom = ctx.zoom_factor();
        let (from, to) = (egui::Vec2::from(from) / zoom, egui::Vec2::from(to) / zoom);
        let untouched = size.is_some_and(|size| (size - from).abs().max_elem() < 3.0);
        if !free || !untouched {
            return;
        }
        let to = screen.map_or(to, |screen| to.min(screen * 0.94));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(to));
        if let Some(outer) = outer {
            let at = (outer.center() - to * 0.5).max(egui::pos2(0.0, 0.0));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
        }
    }

    fn create_project(&mut self, dir: PathBuf, title: String, template: Template, git: bool) {
        match spark_project::create_from(&dir, &title, template) {
            Ok(dir) => {
                if let Some(parent) = dir.parent() {
                    self.settings.projects_dir = Some(parent.to_path_buf());
                }
                if git && let Err(e) = crate::os::git_init(&dir) {
                    self.toasts.error(tf("welcome.git_failed", &[("error", &e)]));
                }
                self.toasts.success(tf("welcome.created", &[("name", &title)]));
                self.open_project(&dir, Some(template));
            }
            Err(e) => self.toasts.error(tf("welcome.create_failed", &[("error", &e)])),
        }
    }

    /// Remembers the open files and leaves the project (the game is stopped by `Workspace::drop`).
    fn close_project(&mut self) {
        if let Screen::Workspace(ws) = &mut self.screen {
            ws.remember(&mut self.settings);
            self.save_settings();
        }
        self.screen = Screen::Welcome(WelcomeScreen::new(&self.settings));
    }

    fn save_settings(&mut self) {
        if self.smoke.is_none()
            && self.shot.is_none()
            && let Err(error) = self.settings.save(&mut self.saved_settings)
        {
            log::warn!("cannot save editor settings: {error}");
            self.toasts.error(tf("preferences.not_saved", &[("error", &error)]));
        }
    }

    /// The release smoke check waits for a screenshot from the native renderer.
    fn smoke_frame(&mut self, ctx: &egui::Context) {
        let Some(rendered) = &self.smoke else { return };
        if !matches!(&self.screen, Screen::Workspace(ws) if ws.has_open_scene()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Screenshot { image, .. } if !image.pixels.is_empty()))) {
            // A GPU error card is a nonempty editor screenshot too: require
            // the scene renderer to have produced the view, not only egui.
            rendered.set(matches!(&self.screen, Screen::Workspace(ws) if ws.rendered_scene()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.screenshot_requested {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }

    fn shot_frame(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.shot else { return };
        shot.frame += 1;
        ctx.request_repaint();
        if shot.frame == 3
            && let Screen::Welcome(w) = &mut self.screen
        {
            w.prepare_shot(shot.state.trim(), &self.settings);
        }
        if shot.frame == 3
            && let Screen::Workspace(ws) = &mut self.screen
        {
            // `ask:` takes the rest of the state (it may contain commas).
            let (steps, ask) = match shot.state.split_once("ask:") {
                Some((before, text)) => (before, Some(text.trim().to_string())),
                None => (shot.state.as_str(), None),
            };
            for step in steps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                ws.prepare_shot(step, &mut self.settings, &mut self.toasts);
            }
            if let Some(text) = ask {
                ws.shot_ask = Some(text);
            }
        }
        // Wait for the requested content, not a placeholder or the first isolated timing sample.
        let waiting = shot.frame < 60 * 600
            && match &self.screen {
                Screen::Workspace(ws) => ws.shot_waiting(shot.frame < 600),
                Screen::Welcome(hub) => hub.shot_waiting(),
            };
        if waiting {
            shot.ready = None;
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        if shot.mouse.as_ref().is_some_and(|m| !m.steps.is_empty()) {
            // The picture waits for the last step.
            shot.frame = shot.frame.min(20);
            return;
        }
        // Tooltips need a moment under a resting mouse.
        if shot.ready.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f32() < 1. && shot.pointer.is_some() {
            return;
        }
        let image = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            let [w, h] = image.size;
            let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            match image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|img| img.save(&shot.path)) {
                Some(Ok(())) => log::info!("screenshot: {}", shot.path.display()),
                Some(Err(e)) => log::error!("screenshot: {e}"),
                None => log::error!("screenshot: bad image size"),
            }
            // `SPARK_EDITOR_SHOT_UNDO=1`: press Ctrl+Z once and take a second picture (`<name>-undo.png`).
            if std::env::var_os("SPARK_EDITOR_SHOT_UNDO").is_some()
                && !shot.path.to_string_lossy().contains("-undo")
                && let Screen::Workspace(ws) = &mut self.screen
            {
                ws.prepare_shot("undo", &mut self.settings, &mut self.toasts);
                let stem = shot.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                shot.path = shot.path.with_file_name(format!("{stem}-undo.png"));
                shot.requested = false;
                shot.frame = 10;
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if shot.frame >= 40 && !shot.requested {
            shot.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }

    fn apply_settings(&mut self, ctx: &egui::Context) {
        i18n::set_lang(self.settings.language());
        crate::keys::install(&self.settings.keymap, self.settings.play_key);
        if self.settings.ui_scale != self.applied_scale {
            ctx.set_zoom_factor(self.settings.ui_scale);
            self.applied_scale = self.settings.ui_scale;
        }
        self.save_settings();
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.screen {
            Screen::Welcome(_) => t("app.welcome_title").to_string(),
            Screen::Workspace(ws) => format!("{} — {}", ws.title(), t("app.name")),
        };
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.quit_confirmed || self.shot.is_some() {
            return;
        }
        if let Screen::Workspace(ws) = &self.screen
            && ws.has_unsaved()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
    }

    fn quit_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_quit {
            return;
        }
        use crate::theme::dialog::{self, Actions, Choice, Sheet};
        let decision =
            Sheet::new(theme::icon::WARN, t("app.unsaved_title"), 512.0).warning().show(ctx, egui::Id::new("confirm-quit"), |ui| {
                dialog::body(ui, 200.0, |ui| {
                    ui.add(egui::Label::new(t("app.unsaved_body")).wrap());
                    if let Screen::Workspace(ws) = &self.screen {
                        for path in ws.pending_summary() {
                            ui.add(egui::Label::new(path).wrap().selectable(true));
                        }
                    }
                });
                Actions::new(t("app.save_and_quit")).discard(t("app.quit_without_saving")).show(ui)
            });
        let save = match decision {
            Some(Choice::Primary) => true,
            Some(Choice::Secondary) => false,
            Some(Choice::None) => return,
            _ => {
                self.confirm_quit = false;
                return;
            }
        };
        if let Screen::Workspace(ws) = &mut self.screen
            && save
            && !ws.save_all(&mut self.toasts)
        {
            // Let the user correct a rejected field or resolve the file conflict.
            self.confirm_quit = false;
            ctx.request_repaint();
            return;
        }
        if let Screen::Workspace(ws) = &self.screen
            && !save
        {
            ws.discard_drafts();
        }
        self.confirm_quit = false;
        self.quit_confirmed = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for EditorApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        // The desktop pointer may be over any dock when an automated capture starts. Do not let
        // an unrelated hover tooltip cover the scene, or move the user's actual pointer.
        if let Some(shot) = &mut self.shot {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseMoved(_)
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Touch { .. }
                        | egui::Event::PointerGone
                        | egui::Event::WindowFocused(false)
                )
            });
            input.focused = true;
            if let Some(mouse) = &mut shot.mouse
                && shot.frame >= 15
            {
                input.events.push(egui::Event::ModifiersChanged(mouse.held));
                mouse.play(&mut input.events);
            }
            if let Some((pos, button)) = shot.pointer
                && shot.frame >= 10
            {
                input.events.push(egui::Event::PointerMoved(pos));
                if let Some(button) = button
                    && matches!(shot.frame, 20 | 21)
                {
                    let modifiers = egui::Modifiers::NONE;
                    input.events.push(egui::Event::PointerButton { pos, button, pressed: shot.frame == 20, modifiers });
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let quiet = self.shot.is_some() || self.smoke.is_some();
        crate::crash::guard(self, quiet, |app| app.frame(ui, frame), Self::keep_unsaved);
    }

    fn on_exit(&mut self) {
        if let Screen::Workspace(ws) = &mut self.screen {
            ws.remember(&mut self.settings);
        }
        self.save_settings();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

impl EditorApp {
    /// After a crash: the drafts are written, and leaving the project ends the game it started.
    fn keep_unsaved(&mut self) {
        if let Screen::Workspace(ws) = &mut self.screen {
            ws.write_drafts();
        }
        self.screen = Screen::Welcome(WelcomeScreen::new(&self.settings));
    }

    fn frame(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0)) {
            self.settings.ui_scale = 1.;
            self.apply_settings(&ctx);
        }
        // The workspace commits the active field on a native close request,
        // before the confirmation sheet gets a chance to remember its focus.
        if !self.confirm_quit && ctx.input(|i| i.viewport().close_requested()) {
            self.quit_origin = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| (r.id, r.layer_id));
        }
        let action = match &mut self.screen {
            Screen::Welcome(w) => w.ui(ui, &mut self.settings, &mut self.toasts),
            Screen::Workspace(ws) => ws.ui(ui, frame.wgpu_render_state(), &mut self.settings, &mut self.toasts),
        };
        match action {
            Some(AppAction::OpenProject(p)) => self.open_project(&p, None),
            Some(AppAction::CreateProject { dir, title, template, git }) => self.create_project(dir, title, template, git),
            Some(AppAction::OpenShared(p)) => {
                let collab = if let Screen::Welcome(w) = &mut self.screen { w.take_collab() } else { None };
                self.open_project(&p, None);
                if let (Screen::Workspace(ws), Some(collab)) = (&mut self.screen, collab) {
                    ws.take_collab(collab);
                }
            }
            Some(AppAction::CloseProject) => self.close_project(),
            Some(AppAction::SettingsChanged) => self.apply_settings(&ctx),
            Some(AppAction::Quit) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            None => {}
        }
        self.fit_window(&ctx);
        let zoom = ctx.data_mut(|d| d.remove_temp::<f32>(egui::Id::new("scale-preview"))).unwrap_or(self.settings.ui_scale);
        if !ctx.input(|i| i.pointer.any_down()) && self.applied_scale != zoom {
            self.applied_scale = zoom;
            ctx.set_zoom_factor(zoom);
        }
        self.handle_close_request(&ctx);
        self.quit_dialog(&ctx);
        theme::dialog::finish_frame(&ctx);
        if !self.confirm_quit
            && !self.quit_confirmed
            && let Some((id, layer)) = self.quit_origin.take()
            && let Some(r) = ctx.read_response(id)
            && r.layer_id == layer
            && r.enabled()
        {
            r.request_focus();
            ctx.request_repaint();
        }
        self.update_title(&ctx);
        self.toasts.show(&ctx);
        self.smoke_frame(&ctx);
        self.shot_frame(&ctx);
    }
}

/// "Not a Spark game" in the user's language.
pub fn describe(e: &NotAProject) -> String {
    match e {
        NotAProject::Missing(p) => tf("project.missing", &[("path", &p.display())]),
        NotAProject::NotADirectory(p) => tf("project.not_a_folder", &[("path", &p.display())]),
        NotAProject::NoEntry(p) => tf("project.no_entry", &[("path", &p.display())]),
        NotAProject::BadManifest(err) => tf("project.bad_manifest", &[("error", err)]),
        NotAProject::NotSpark(p) => tf("project.not_spark", &[("path", &p.display())]),
    }
}
