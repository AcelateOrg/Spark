//! Project menu, play controls, status and command palette.

use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, RichText};

use super::palette::{self, Entry, Group};
use super::{Action, Tab, Workspace, explorer, game, insert_presets, tab_visible};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use game::GameState;

/// The work areas of the middle of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkArea {
    Scene,
    Script,
    Game,
    Asset,
}

/// One measured row for project, menus, play and global tools. The idle Play button
/// and Stop stay at the same coordinate, even when the external session starts.
#[derive(Clone, Copy)]
struct BarPlan {
    project: egui::Rect,
    menus: egui::Rect,
    play: egui::Rect,
    globals: egui::Rect,
    compact: bool,
}

const BUTTON: f32 = 28.0;
const GAP: f32 = 3.0;
const GROUP_GAP: f32 = 10.0;
const BRAND: f32 = 24.0;
const TRANSPORT: f32 = 4.0 * BUTTON + 3.0 * GAP;
const GLOBALS: f32 = 5.0 * BUTTON + 4.0 * GAP;
pub(super) const MENU_KEYS: [&str; 5] = ["menu.file", "shell.edit", "menu.game", "menu.view", "menu.help"];

impl BarPlan {
    fn fit(ui: &egui::Ui, bar: egui::Rect, project: &str) -> Self {
        let font = egui::TextStyle::Button.resolve(ui.style());
        let measure = |name: &str| ui.painter().layout_no_wrap(name.into(), font.clone(), theme::TEXT).size().x;
        // MenuBar replaces normal spacing. Account for each button's margins, not just its text.
        let menu_w: f32 = MENU_KEYS.into_iter().map(|name| measure(t(name)) + 2.0 * ui.spacing().button_padding.x + 7.0).sum();
        let global_x = bar.right() - GLOBALS;
        let latest_play = global_x - GROUP_GAP - TRANSPORT;
        let left_limit = (latest_play - GROUP_GAP - bar.left()).max(0.0);
        let compact = left_limit < menu_w + BRAND + 84.0;
        let menu_w = if compact { 0.0 } else { menu_w };
        let available = (left_limit - menu_w).max(0.0);
        let desired = BRAND + (measure(project) + 30.0).clamp(84.0, 198.0);
        let project_w = desired.min(available);
        let end = bar.left() + project_w + menu_w;
        let play_x = (bar.center().x - BUTTON - GAP * 0.5).max(end + GROUP_GAP).min(latest_play);
        let rect = |x, w| egui::Rect::from_min_size(egui::pos2(x, bar.top()), egui::vec2(w, bar.height()));
        Self {
            project: rect(bar.left(), project_w),
            menus: rect(bar.left() + project_w, menu_w),
            play: rect(play_x, TRANSPORT),
            globals: rect(global_x, GLOBALS),
            compact,
        }
    }

    fn row(ui: &mut egui::Ui, id: &str, rect: egui::Rect) -> egui::Ui {
        let mut row =
            ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        row.shrink_clip_rect(rect);
        row.spacing_mut().item_spacing.x = GAP;
        row
    }
}

struct Transport;

impl Transport {
    fn show(ui: &mut egui::Ui, state: GameState, embedded: bool, actions: &mut Vec<Action>) {
        if state == GameState::Stopped {
            let toggle = theme::icon_button_sized(ui, icon::RUN, false, &format!("{} (F5)", t("game.run")), BUTTON);
            if toggle.clicked() {
                actions.push(Action::TogglePlay);
            }
            let arrow = theme::icon_button_sized(ui, icon::CARET_DOWN, false, t("shell.launch"), BUTTON);
            egui::Popup::menu(&arrow).show(|ui| {
                let first = ui.ctx().format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::F7));
                for (glyph, label, key, action) in [
                    (icon::RUN, t("game.run"), "F5", Action::TogglePlay),
                    (icon::FIRST_FRAME, t("game.first_frame"), first.as_str(), Action::FirstFrame),
                    (icon::VIEWPORT, t("game.run_devtools"), "", Action::Run),
                    (icon::SETTINGS, t("project_options.title"), "", Action::ProjectSettings),
                ] {
                    let response = ui.add(egui::Button::new(format!("{glyph}   {label}")).shortcut_text(key));
                    if response.clicked() {
                        actions.push(action);
                        ui.close();
                    }
                }
            });
            return;
        }
        let ready = matches!(state, GameState::Running | GameState::Paused);
        let paused = state == GameState::Paused;
        let stop = if embedded { t("game.stop_embedded_hint") } else { t("game.stop_external_hint") };
        let pause = if paused { t("game.resume") } else { t("game.pause") };
        let commands = [
            (icon::STOP, format!("{stop} (Shift+F5)"), state != GameState::Stopping, Action::Stop),
            (if paused { icon::RUN } else { icon::PAUSE }, format!("{pause} (F6)"), ready, Action::TogglePause),
            (icon::STEP, format!("{} (F7)", t("game.step")), ready, Action::Step),
            (icon::RESTART, format!("{} (Ctrl+F5)", t("game.restart")), state != GameState::Stopping, Action::Restart),
        ];
        for (glyph, mut hint, enabled, action) in commands {
            if !enabled {
                hint.push('\n');
                hint.push_str(game::state_label(state).1);
            }
            ui.add_enabled_ui(enabled, |ui| {
                if theme::icon_button_sized(ui, glyph, false, &hint, BUTTON).clicked() {
                    actions.push(action);
                }
            });
        }
    }
}

impl Workspace {
    /// Play can be starting while the old preview is still visible. All transport controls must
    /// target that same session, including while a previous external process is stopping.
    pub(super) fn transport_state(&self) -> GameState {
        if self.viewport.is_starting_play() {
            GameState::Starting
        } else if self.viewport.is_paused() {
            GameState::Paused
        } else if self.viewport.play_active() {
            GameState::Running
        } else {
            self.game.state()
        }
    }

    /// One authoritative centre tab. A click in a tool dock is not a switch
    /// to another document, even in a split or in a detached window.
    pub(super) fn work_tab(&self) -> Option<&Tab> {
        let recent = self.recent_work.as_ref().filter(|tab| tab_visible(&self.dock, tab));
        let current = self.focused_work();
        if self.scene_focus && self.editing_scene_visible() {
            let scene_tab = |tab: &&Tab| matches!(tab, Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview);
            if let Some(tab) = current.filter(scene_tab).or_else(|| recent.filter(scene_tab)) {
                return Some(tab);
            }
            return self.dock.iter_all_tabs().map(|(_, tab)| tab).find(|tab| scene_tab(tab) && tab_visible(&self.dock, tab));
        }
        current.or(recent).or_else(|| {
            let mut first = None;
            for (_, leaf) in self.dock.iter_leaves() {
                if leaf.collapsed {
                    continue;
                }
                let Some(tab) = leaf.tabs.get(leaf.active.0) else {
                    continue;
                };
                match tab {
                    Tab::Doc(path) if self.active_doc.as_ref() == Some(path) => return Some(tab),
                    Tab::Viewport
                    | Tab::SceneView
                    | Tab::MaterialPreview
                    | Tab::AnimationPreview
                    | Tab::Start
                    | Tab::Doc(_)
                    | Tab::Asset(_) => {
                        first.get_or_insert(tab);
                    }
                    _ => {}
                }
            }
            first
        })
    }

    pub(super) fn context_doc(&self) -> Option<std::path::PathBuf> {
        match self.work_tab() {
            Some(Tab::Doc(path)) if self.docs.get(path).is_some() => Some(path.clone()),
            _ => None,
        }
    }

    pub(super) fn work_area(&self) -> WorkArea {
        match self.work_tab() {
            Some(Tab::Viewport) => WorkArea::Game,
            Some(Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview) => WorkArea::Scene,
            Some(Tab::Asset(_)) => WorkArea::Asset,
            _ => WorkArea::Script,
        }
    }

    /// One row. No second workspace switcher: the active document stays in the dock.
    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, profiles: &toml::Table) {
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::hover());
        let plan = BarPlan::fit(ui, bar, &self.project.title);
        let mut project = BarPlan::row(ui, "project-switch", plan.project);
        if plan.project.width() >= BRAND + 40.0 {
            crate::brand::mark(&mut project, 18.0, theme::ACCENT);
        }
        let name = if self.has_unsaved() { format!("{}  •", self.project.title) } else { self.project.title.clone() };
        let width = project.available_width().max(0.0);
        let (rect, project_button) = project.allocate_exact_size(egui::vec2(width, BUTTON), egui::Sense::click());
        let project_button =
            project_button.on_hover_text(self.project.root.display().to_string()).on_hover_cursor(egui::CursorIcon::PointingHand);
        project_button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, project.is_enabled(), &name));
        if project_button.hovered() || project_button.is_pointer_button_down_on() {
            project.painter().rect_filled(rect, theme::RADIUS, theme::RAISED);
        }
        if project_button.has_focus() {
            theme::focus_ring(&project, rect);
        }
        let bounds = egui::Rect::from_min_max(rect.min + egui::vec2(4.0, 0.0), rect.max - egui::vec2(19.0, 0.0));
        let painter = project.painter().with_clip_rect(bounds);
        let mut job = egui::text::LayoutJob::simple_singleline(name, egui::TextStyle::Button.resolve(project.style()), theme::TEXT);
        job.wrap.max_width = bounds.width().max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = project.painter().layout_job(job);
        painter.galley(bounds.left_center() - egui::vec2(0.0, galley.size().y * 0.5), galley, theme::TEXT);
        theme::symbol(project.painter(), rect.right_center() - egui::vec2(10.0, 0.0), icon::CARET_DOWN, 13.0, theme::TEXT_DIM);
        egui::Popup::menu(&project_button).show(|ui| {
            if plan.compact {
                self.menu_bar(ui, actions, true, profiles);
                ui.separator();
            }
            for (glyph, label, action) in [
                (icon::SETTINGS, t("project_options.title"), Action::ProjectSettings),
                (icon::FOLDER_OPEN, t("menu.reveal_project"), Action::Reveal(self.project.root.clone())),
                (icon::HOME, t("menu.close_project"), Action::CloseProject),
            ] {
                if ui.button(format!("{glyph}   {label}")).clicked() {
                    actions.push(action);
                    ui.close();
                }
            }
        });
        if !plan.compact {
            let mut menus = BarPlan::row(ui, "main-menu", plan.menus);
            self.menu_bar(&mut menus, actions, false, profiles);
        }
        let mut play = BarPlan::row(ui, "play-controls", plan.play);
        Transport::show(&mut play, self.transport_state(), self.viewport.play_active(), actions);

        let mut tools = BarPlan::row(ui, "global-tools", plan.globals);
        let ui = &mut tools;
        let checking = self.game.is_checking();
        let write = self.game.write_blocker();
        let pending = self.assistant.has_pending();
        let hint = if pending { t("ai.review") } else { t("tab.assistant") };
        let commands = [
            (icon::SEARCH, format!("{} (Ctrl+K)", t("palette.title")), true, Action::OpenPalette(palette::Mode::Commands)),
            (icon::CHECK, format!("{} (F8)", if checking { t("game.checking") } else { t("game.check_hint") }), !checking, Action::Check),
            (icon::BUILD, write.unwrap_or_else(|| t("game.build_hint")).to_string(), write.is_none(), Action::Build),
            (icon::ASSISTANT, format!("{hint} (Ctrl+L)"), true, Action::ShowTab(Tab::Assistant)),
            (icon::SETTINGS, format!("{} (Ctrl+,)", t("menu.settings")), true, Action::Settings),
        ];
        for (glyph, hint, enabled, action) in commands {
            let selected = glyph == icon::ASSISTANT && tab_visible(&self.dock, &Tab::Assistant);
            let button = ui.add_enabled_ui(enabled, |ui| theme::icon_button_sized(ui, glyph, selected, &hint, BUTTON)).inner;
            if button.clicked() {
                actions.push(action);
            }
            if glyph == icon::ASSISTANT && pending {
                ui.painter().circle_filled(button.rect.right_top() + egui::vec2(-4.0, 4.0), 3.0, theme::WARN);
            } else if (glyph == icon::CHECK && checking) || (glyph == icon::BUILD && self.game.is_building()) {
                let center = button.rect.right_top() + egui::vec2(-4.0, 4.0);
                ui.painter().circle_filled(center, 2.5, theme::INFO);
            }
        }
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let small = |text: String, color: egui::Color32| RichText::new(text).size(11.5).color(color);
        let clickable = |ui: &mut egui::Ui, text: RichText| {
            ui.add(egui::Label::new(text).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand)
        };
        let work_area = self.work_area();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some((_, folded)) = self.drawer_state() {
                let (glyph, hint) =
                    if folded { (icon::CARET_RIGHT, t("workbench.unfold")) } else { (icon::CARET_DOWN, t("workbench.fold")) };
                let color = if folded { theme::ACCENT_HOVER } else { theme::TEXT };
                if clickable(ui, small(format!("{glyph}  {}", t("workbench.panels")), color))
                    .on_hover_text(format!("{hint} (Ctrl+J)\n{}", t("workbench.tab_toggle")))
                    .clicked()
                {
                    actions.push(Action::ToggleDrawer);
                }
                theme::divider(ui);
            }
            let external = self.game.state();
            if external != GameState::Stopped {
                let (color, state) = game::state_label(external);
                let other_scene = self.scene.as_ref().is_some_and(|doc| !self.game.plays(&doc.game_path()));
                let hint = if self.live_behind {
                    t("status.external_outdated")
                } else if other_scene {
                    t("status.external_other_scene")
                } else {
                    t("status.external_hint")
                };
                let color = if self.live_behind || other_scene { theme::WARN } else { color };
                let speed = self
                    .game
                    .fps()
                    .filter(|_| external == GameState::Running)
                    .map_or_else(String::new, |fps| format!(" · {} FPS", game::fps_label(fps)));
                if clickable(ui, small(format!("{} · {state}{speed}", t("status.external")), color)).on_hover_text(hint).clicked() {
                    actions.push(Action::ShowTab(Tab::Debug));
                }
            }
            if self.viewport.play_active() && !tab_visible(&self.dock, &Tab::Viewport) {
                let (color, state) = game::state_label(self.transport_state());
                if clickable(ui, small(format!("{} · {state}", t("status.embedded")), color))
                    .on_hover_text(t("status.embedded_hint"))
                    .clicked()
                {
                    actions.push(Action::ShowTab(Tab::Viewport));
                }
            }
            // Report the edit target of Ctrl+S. A clean scene does not mean an open script is saved.
            let current = if work_area == WorkArea::Script {
                self.active_doc
                    .as_deref()
                    .and_then(|p| self.docs.get(p))
                    .filter(|doc| tab_visible(&self.dock, &Tab::Doc(doc.path.clone())))
                    .map(|doc| {
                        let path = doc.path.strip_prefix(&self.project.root).unwrap_or(&doc.path).to_string_lossy().replace('\\', "/");
                        let icon = if doc.is_tilemap() { icon::BODY_2D } else { icon::SCRIPT };
                        (path.clone(), doc.is_dirty(), icon, path, Tab::Doc(doc.path.clone()))
                    })
            } else if work_area == WorkArea::Scene {
                self.scene.as_ref().map(|doc| {
                    let path = doc.game_path();
                    let nodes = tf("status.nodes", &[("count", &doc.node_count())]);
                    let hint = format!("{path}\n{nodes}");
                    (path, doc.is_dirty(), icon::SCENE, hint, Tab::SceneView)
                })
            } else {
                None
            };
            if let Some((path, dirty, icon, hint, tab)) = current {
                let name = path.rsplit('/').next().unwrap_or(&path);
                let state = if dirty { t("status.unsaved") } else { t("status.saved_to_disk") };
                let text = format!("{icon} {name} · {state}");
                let max_width = (ui.available_width() - 230.0).clamp(54.0, 240.0);
                let label = small(text, if dirty { theme::WARN } else { theme::TEXT_DIM });
                if ui
                    .add_sized([max_width, 18.0], egui::Label::new(label).truncate().sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(hint)
                    .clicked()
                {
                    actions.push(Action::ShowTab(tab));
                }
            }
            let problems = self.problems.count();
            let (warnings, errors) = self.console.counts();
            let problem_color = if problems > 0 { theme::ERROR } else { theme::TEXT_DIM };
            if clickable(ui, small(format!("{} {problems}", icon::ERROR), problem_color)).on_hover_text(t("tab.problems")).clicked() {
                actions.push(Action::ShowTab(Tab::Problems));
            }
            // The console is historical. Only unresolved problems get a red badge.
            let log = tf("console.records", &[("count", &(warnings + errors))]);
            let summary = tf("status.log", &[("warnings", &warnings), ("errors", &errors)]);
            if clickable(ui, small(format!("{} {log}", icon::CONSOLE), theme::TEXT_DIM)).on_hover_text(summary).clicked() {
                actions.push(Action::ShowTab(Tab::Console));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.available_width() > 355.0 {
                    ui.label(small(format!("{} {}", t("app.name"), crate::VERSION), theme::TEXT_FAINT));
                }
                if work_area == WorkArea::Asset
                    && let Some(path) = self.visible_asset()
                    && let Some(name) = path.file_name()
                {
                    let label = format!("{}  {}", super::assets::icon_for(path), name.to_string_lossy());
                    ui.add(egui::Label::new(small(label, theme::TEXT_DIM)).truncate()).on_hover_text(path.display().to_string());
                }
                if let Some(doc) = self.active_doc.as_deref().and_then(|p| self.docs.get(p))
                    && work_area == WorkArea::Script
                    && ui.available_width() > 230.0
                {
                    if doc.is_tilemap() {
                        ui.label(small(format!("{}  {}", icon::BODY_2D, t("tiles.status")), theme::TEXT_DIM));
                    } else {
                        ui.label(small(doc.lang.name().to_string(), theme::TEXT_DIM));
                        ui.label(small("UTF-8".into(), theme::TEXT_DIM));
                        ui.label(small(tf("status.cursor", &[("line", &doc.cursor.0), ("col", &doc.cursor.1)]), theme::TEXT_DIM));
                    }
                }
            });
        });
    }

    /// The lines of the command palette in its current mode.
    pub(super) fn palette_entries(&mut self, ctx: &egui::Context) -> Vec<Entry> {
        let Some(mode) = self.palette.mode() else { return Vec::new() };
        let root = self.project.root.clone();
        let mut out = Vec::new();
        if mode == palette::Mode::Insert {
            for p in insert_presets() {
                out.push(Entry::new(p.icon, p.color, t(p.label), p.group, Action::SceneCreate(p.node)).detail(t(p.hint)));
            }
            for file in self.explorer.palette_files().filter(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("prefab"))) {
                let game_path = file.to_string_lossy().replace('\\', "/");
                let name = file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let entry = Entry::new(icon::PREFAB, theme::INFO, name, Group::Prefab, Action::ScenePrefab(game_path.clone()));
                out.push(entry.detail(game_path));
            }
            return out;
        }

        let fmt = |m: Modifiers, k: Key| ctx.format_shortcut(&KeyboardShortcut::new(m, k));
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let state = self.transport_state();
        let playing = state != GameState::Stopped;
        let command = |glyph: &'static str, label: &str, keys: String, action: Action| {
            Entry::new(glyph, theme::command_tint(glyph), label, Group::Command, action).detail(keys)
        };
        if playing {
            out.push(command(icon::STOP, t("game.stop"), "Shift+F5".into(), Action::Stop));
            if matches!(state, GameState::Running | GameState::Paused) {
                let pause = if state == GameState::Paused { t("game.resume") } else { t("game.pause") };
                let glyph = if state == GameState::Paused { icon::RUN } else { icon::PAUSE };
                out.push(command(glyph, pause, "F6".into(), Action::TogglePause));
                out.push(command(icon::STEP, t("game.step"), "F7".into(), Action::Step));
                if !self.viewport.play_active() {
                    out.push(command(icon::RELOAD, t("game.reload"), fmt(ctrl, Key::R), Action::Reload));
                }
            }
            if state != GameState::Stopping {
                out.push(command(icon::RESTART, t("game.restart"), fmt(ctrl, Key::F5), Action::Restart));
            }
        } else {
            out.push(command(icon::RUN, t("game.run"), "F5".into(), Action::TogglePlay));
            out.push(command(icon::FIRST_FRAME, t("game.first_frame"), fmt(ctrl, Key::F7), Action::FirstFrame));
            out.push(command(icon::RUN, t("game.run_devtools"), String::new(), Action::Run));
        }
        out.push(command(icon::CHECK, t("game.check"), "F8".into(), Action::Check));
        out.push(command(icon::LIST, t("export.menu"), String::new(), Action::PreviewExport));
        out.push(command(icon::BUILD, t("game.build"), String::new(), Action::Build));
        if let Some(scene) = self.scene.as_ref().filter(|_| self.scene_commands()) {
            out.push(command(icon::PLUS, t("insert.title"), fmt(ctrl_shift, Key::A), Action::OpenPalette(palette::Mode::Insert)));
            if scene.can_undo() {
                out.push(command(icon::UNDO, t("scene.undo"), fmt(ctrl, Key::Z), Action::SceneUndo));
            }
            if scene.can_redo() {
                out.push(command(icon::REDO, t("scene.redo"), fmt(ctrl, Key::Y), Action::SceneRedo));
            }
            if self.can_add_component() {
                out.push(command(icon::COMPONENT, t("inspector.add_component"), String::new(), Action::AddComponent));
            }
            if let Some(target) = self.scene_selection() {
                out.push(command(
                    icon::COPY,
                    &target.label(t("hierarchy.duplicate")),
                    fmt(ctrl, Key::D),
                    Action::SceneDuplicate(target.clone()),
                ));
                out.push(command(icon::TRASH, &target.label(t("hierarchy.delete")), "Del".into(), Action::SceneDelete(target)));
            }
            out.push(command(icon::SAVE, t("scene.save"), fmt(ctrl, Key::S), Action::SaveScene));
        }
        out.push(command(icon::SAVE, t("menu.save_all"), fmt(ctrl_shift, Key::S), Action::SaveAll));
        out.push(command(icon::CODE, t("workbench.code"), fmt(Modifiers::ALT, Key::Num3), Action::ShowScript));
        out.push(command(icon::SEARCH, t("workbench.files"), fmt(ctrl_shift, Key::E), Action::FocusProject));
        if let Some((_, folded)) = self.drawer_state() {
            out.push(command(
                icon::LAYOUT,
                if folded { t("workbench.unfold") } else { t("workbench.fold") },
                fmt(ctrl, Key::J),
                Action::ToggleDrawer,
            ));
        }
        out.push(command(icon::SCENE, t("scene.new"), String::new(), Action::NewScene(root.join("scenes"))));
        out.push(command(icon::FILE_PLUS, t("menu.new_file"), String::new(), Action::NewFile(self.explorer.target_dir())));
        out.push(command(icon::FOLDER_PLUS, t("menu.new_folder"), String::new(), Action::NewFolder(self.explorer.target_dir())));
        out.push(command(
            icon::IMPORT,
            t("intake.menu"),
            String::new(),
            Action::ImportAssets { dir: self.explorer.target_dir(), files: Vec::new() },
        ));
        out.push(command(icon::FOLDER_PLUS, t("courier.menu"), String::new(), Action::AddCourier));
        for (glyph, tab, key) in [
            (icon::SCENE, Tab::SceneView, "tab.scene_view"),
            (icon::VIEWPORT, Tab::Viewport, "tab.viewport"),
            (icon::HIERARCHY, Tab::Hierarchy, "tab.hierarchy"),
            (icon::INSPECTOR, Tab::Inspector, "tab.inspector"),
            (icon::FOLDER, Tab::Explorer, "tab.explorer"),
            (icon::CONSOLE, Tab::Console, "tab.console"),
            (icon::WARN, Tab::Problems, "tab.problems"),
            (icon::BUG, Tab::Debug, "tab.debug"),
            (icon::PROFILER, Tab::Profiler, "tab.profiler"),
            (icon::LIVE, Tab::Scene, "tab.scene"),
            (icon::MATERIAL, Tab::MaterialPreview, "tab.material_preview"),
            (icon::ANIMATOR, Tab::AnimationPreview, "tab.animation_preview"),
            (icon::PARTICLES, Tab::ParticlePreview, "tab.particle_preview"),
            (icon::ASSISTANT, Tab::Assistant, "tab.assistant"),
        ] {
            let shortcut = match tab {
                Tab::SceneView => fmt(Modifiers::ALT, Key::Num1),
                Tab::Viewport => fmt(Modifiers::ALT, Key::Num2),
                Tab::Assistant => fmt(ctrl, Key::L),
                _ => String::new(),
            };
            out.push(command(glyph, &tf("palette.show", &[("panel", &t(key))]), shortcut, Action::ShowTab(tab)));
        }
        out.push(command(icon::SAVE, t("layouts.save_as"), String::new(), Action::SaveLayoutAs));
        out.push(command(icon::LAYOUT, t("layouts.manage"), String::new(), Action::ManageLayouts));
        out.push(command(icon::LAYOUT, t("menu.reset_layout"), String::new(), Action::ResetLayout));
        out.push(command(icon::SETTINGS, t("project_options.title"), String::new(), Action::ProjectSettings));
        out.push(command(icon::SETTINGS, t("settings.title"), fmt(ctrl, Key::Comma), Action::Settings));
        out.push(command(icon::EXTERNAL, t("menu.reveal_project"), String::new(), Action::Reveal(root.clone())));
        out.push(command(icon::HOME, t("menu.close_project"), String::new(), Action::CloseProject));

        if let Some(doc) = &self.scene {
            for row in crate::scene::hierarchy::build_rows(doc, |_, _| true) {
                let name = doc.name(&row.id);
                let label = if name.is_empty() { row.id.to_string() } else { name };
                let (glyph, color) = crate::scene::hierarchy::kind_icon(doc, &row.id);
                out.push(Entry::new(glyph, color, label, Group::Node, Action::SceneSelect(row.id.clone())).detail(row.id.to_string()));
            }
        }
        for file in self.explorer.palette_files() {
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let dir = file.parent().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let (glyph, color) = explorer::path_icon(file);
            out.push(Entry::new(glyph, color, name, Group::File, Action::OpenFile(root.join(file))).detail(dir));
        }
        out
    }
}

/// Exercise real clicks, including the idle split button. Starting Play cannot move
/// Stop under another target when a long title forces compact menus.
#[cfg(test)]
#[test]
fn transport_targets_survive_collapse_and_play_state() {
    for (width, scale) in [(1920.0, 1.0), (1536.0, 1.0), (1280.0, 1.0), (1000.0, 1.0), (1366.0 / 1.5, 1.5), (780.0, 1.0), (528.0, 1.0)] {
        let ctx = egui::Context::default();
        theme::apply(&ctx, scale);
        let frame = |state, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 420.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let mut positions = [egui::Pos2::ZERO; 4];
            let mut out = ctx.run_ui(input, |ui| {
                let rect = egui::Rect::from_min_size(egui::pos2(9.0, 4.0), egui::vec2(width - 18.0, 32.0));
                let plan = BarPlan::fit(ui, rect, "Тестовая сцена с длинным именем / Shop / 02");
                assert!(plan.project.width() >= 84.0, "title at {width}");
                assert!(plan.menus.right() <= plan.play.left() && plan.play.right() < plan.globals.left());
                assert!(plan.project.right() <= plan.play.left());
                let mut strip = BarPlan::row(ui, "play-controls", plan.play);
                Transport::show(&mut strip, state, true, &mut actions);
                for (i, p) in positions.iter_mut().enumerate() {
                    *p = plan.play.left_center() + egui::vec2(BUTTON * 0.5 + (BUTTON + GAP) * i as f32, 0.0);
                }
            });
            out.textures_delta.clear();
            let first = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(txt) if txt.galley.text().contains(t("game.first_frame")) => Some(txt.visual_bounding_rect().center()),
                _ => None,
            });
            (positions, actions, first)
        };
        let (positions, _, _) = frame(GameState::Stopped, vec![]);
        let click = |state, pos: egui::Pos2| {
            let event =
                |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
            assert_eq!(frame(state, vec![egui::Event::PointerMoved(pos)]).0, positions);
            frame(state, vec![event(true)]);
            frame(state, vec![event(false)]).1
        };
        assert!(matches!(click(GameState::Stopped, positions[0]).as_slice(), [Action::TogglePlay]));
        assert!(click(GameState::Stopped, positions[2]).is_empty());
        assert!(click(GameState::Stopped, positions[3]).is_empty());
        assert!(click(GameState::Stopped, positions[1]).is_empty());
        let mut entry = None;
        for _ in 0..3 {
            entry = frame(GameState::Stopped, vec![]).2;
        }
        let entry = entry.expect("Play menu exposes the paused-first-frame command");
        assert!(matches!(click(GameState::Stopped, entry).as_slice(), [Action::FirstFrame]));
        assert!(matches!(click(GameState::Running, positions[1]).as_slice(), [Action::TogglePause]));
        assert!(matches!(click(GameState::Paused, positions[1]).as_slice(), [Action::TogglePause]));
        assert!(matches!(click(GameState::Paused, positions[2]).as_slice(), [Action::Step]));
        assert!(matches!(click(GameState::Running, positions[3]).as_slice(), [Action::Restart]));
        assert!(matches!(click(GameState::Running, positions[0]).as_slice(), [Action::Stop]));
        for pos in positions {
            assert!(click(GameState::Stopping, pos).is_empty());
        }
    }
}
