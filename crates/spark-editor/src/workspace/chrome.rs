//! Menu, workspace switcher, play controls, status and command palette.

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

/// Keep target positions identical across game-state changes. Only the captions are conditional:
/// first Restart, then Step, Pause and finally Play collapse to symbols as the window shrinks.
struct Transport {
    slots: [f32; 4],
}

impl Transport {
    fn fit(ui: &egui::Ui, width: f32) -> Self {
        let mut slots = [
            theme::command_width(ui, t("viewport.play")).max(theme::command_width(ui, t("viewport.stop"))),
            theme::command_width(ui, t("game.pause")).max(theme::command_width(ui, t("game.resume"))),
            theme::command_width(ui, t("game.step")).max(theme::command_width(ui, t("symbols.frame_one"))),
            theme::command_width(ui, t("game.restart")),
        ];
        let mut needed = (Self { slots }).width();
        for slot in slots.iter_mut().rev() {
            if needed <= width {
                break;
            }
            needed -= *slot - 22.0;
            *slot = 22.0;
        }
        Self { slots }
    }

    fn width(&self) -> f32 {
        // Four controls, three 2-point gaps and the group frame.
        self.slots.iter().sum::<f32>() + 12.0
    }

    fn show(&self, ui: &mut egui::Ui, state: GameState, embedded: bool, actions: &mut Vec<Action>) {
        let stopped = state == GameState::Stopped;
        let paused = state == GameState::Paused;
        let ready = matches!(state, GameState::Running | GameState::Paused);
        let stop = if embedded { t("game.stop_embedded_hint") } else { t("game.stop_external_hint") };
        let play = if stopped {
            (icon::RUN, t("viewport.play"), format!("{} (F5)", t("game.run")), Action::TogglePlay)
        } else {
            (icon::STOP, t("viewport.stop"), format!("{stop} (Shift+F5)"), Action::Stop)
        };
        let pause = if paused { t("game.resume") } else { t("game.pause") };
        let step = if stopped {
            let key = ui.ctx().format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::F7));
            (icon::FIRST_FRAME, t("symbols.frame_one"), format!("{} ({key})", t("game.first_frame")), Action::FirstFrame)
        } else {
            (icon::STEP, t("game.step"), format!("{} (F7)", t("game.step")), Action::Step)
        };
        let commands = [
            (play, state != GameState::Stopping, false),
            ((if paused { icon::RUN } else { icon::PAUSE }, pause, format!("{pause} (F6)"), Action::TogglePause), ready, paused),
            (step, stopped || ready, false),
            (
                (icon::RESTART, t("game.restart"), format!("{} (Ctrl+F5)", t("game.restart")), Action::Restart),
                !stopped && state != GameState::Stopping,
                false,
            ),
        ];
        theme::group(ui, |ui| {
            for (((glyph, label, mut hint, action), enabled, on), slot) in commands.into_iter().zip(self.slots) {
                if !enabled {
                    let why = if stopped { t("symbols.play_first") } else { game::state_label(state).1 };
                    hint.push('\n');
                    hint.push_str(why);
                }
                let caption = if slot > 22.0 { label } else { "" };
                ui.add_enabled_ui(enabled, |ui| {
                    if theme::command_slot(ui, glyph, caption, on, &hint, slot).clicked() {
                        actions.push(action);
                    }
                });
            }
        });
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

    /// Which work area the middle of the window shows.
    pub(super) fn work_area(&self) -> WorkArea {
        if self.scene_focus && self.editing_scene_visible() {
            WorkArea::Scene
        } else if let Some(tab) = self.focused_work() {
            match tab {
                Tab::Viewport => WorkArea::Game,
                Tab::SceneView | Tab::MaterialPreview | Tab::AnimationPreview => WorkArea::Scene,
                Tab::Asset(_) => WorkArea::Asset,
                _ => WorkArea::Script,
            }
        } else if tab_visible(&self.dock, &Tab::Viewport) {
            WorkArea::Game
        } else if self.editing_scene_visible() {
            WorkArea::Scene
        } else if self.visible_asset().is_some() {
            WorkArea::Asset
        } else {
            WorkArea::Script
        }
    }

    /// The menu, play controls and project tools each have a reserved rectangle.
    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let height = 28.0;
        let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
        let state = self.transport_state();
        let viewport_active = self.viewport.play_active();
        // Preserve the menu and the project tools before opting into longer localized captions.
        let transport = Transport::fit(ui, (bar.width() - 700.0).max(100.0));
        let center_w = transport.width();
        let ideal_center_left = bar.center().x - center_w * 0.5;
        let min_left_w = 240.0_f32.min(bar.width() * 0.42);
        let center_left = ideal_center_left.max(bar.left() + min_left_w + 6.0);
        let center_right = (center_left + center_w).min(bar.right() - 120.0);
        let center_rect =
            egui::Rect::from_min_max(egui::pos2(center_left, bar.top()), egui::pos2(center_right.max(center_left), bar.bottom()));
        let left_rect = egui::Rect::from_min_max(bar.min, egui::pos2((center_rect.left() - 6.0).max(bar.left()), bar.bottom()));
        let right_rect = egui::Rect::from_min_max(egui::pos2((center_rect.right() + 6.0).min(bar.right()), bar.top()), bar.max);

        let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        left_ui.set_clip_rect(left_rect);
        left_ui.spacing_mut().item_spacing.x = 3.0;
        if left_rect.width() > 284.0 {
            crate::brand::mark(&mut left_ui, 16.0, theme::ACCENT);
            left_ui.add_space(2.0);
        }
        // MenuBar otherwise consumes all available width even when only five short entries are painted.
        let font = egui::TextStyle::Button.resolve(left_ui.style());
        let menus = ["menu.file", "menu.scene", "menu.game", "menu.view", "menu.help"];
        let menu_width: f32 = menus
            .into_iter()
            .map(|name| {
                left_ui.painter().layout_no_wrap(t(name).into(), font.clone(), theme::TEXT).size().x
                    + 2.0 * left_ui.spacing().button_padding.x
                    + 5.0
            })
            .sum();
        left_ui.allocate_ui_with_layout(
            egui::vec2(menu_width.min(left_ui.available_width()), 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| self.menu_bar(ui, actions),
        );
        let area = self.work_area();
        let modes = [
            (
                WorkArea::Scene,
                icon::SCENE,
                t("workspace.mode_scene"),
                t("workbench.scene_return"),
                "Alt+1",
                Action::ShowTab(Tab::SceneView),
            ),
            (
                WorkArea::Game,
                icon::VIEWPORT,
                t("workspace.mode_game"),
                t("workbench.game_preview"),
                "Alt+2",
                Action::ShowTab(Tab::Viewport),
            ),
            (WorkArea::Script, icon::CODE, t("workbench.code"), t("workspace.mode_script_hint"), "Alt+3", Action::ShowScript),
        ];
        if left_ui.available_width() >= 88.0 {
            theme::divider(&mut left_ui);
            let labels = modes.iter().map(|m| theme::command_width(&left_ui, m.2) + 3.0).sum::<f32>() <= left_ui.available_width();
            for (mode, glyph, caption, hint, key, action) in modes {
                let text = if labels { caption } else { "" };
                if theme::command_button(&mut left_ui, glyph, text, mode == area, &format!("{hint} ({key})")).clicked() {
                    actions.push(action);
                }
            }
        }
        if left_ui.available_width() > 44.0 {
            theme::divider(&mut left_ui);
            left_ui.add_enabled_ui(self.has_unsaved(), |ui| {
                if theme::icon_button_sized(ui, icon::SAVE, false, &format!("{} (Ctrl+S)", t("menu.save")), 22.0).clicked() {
                    actions.push(Action::SaveActive);
                }
            });
        }
        if area == WorkArea::Scene
            && self.scene_commands()
            && left_ui.available_width() > 54.0
            && let Some(scene) = &self.scene
        {
            for (glyph, name, detail, enabled, keys, action) in [
                (icon::UNDO, t("scene.undo"), scene.undo_label(), scene.can_undo(), "Ctrl+Z", Action::SceneUndo),
                (icon::REDO, t("scene.redo"), scene.redo_label(), scene.can_redo(), "Ctrl+Y", Action::SceneRedo),
            ] {
                let caption = detail.map_or_else(|| name.to_owned(), |d| format!("{name}: {d}"));
                left_ui.add_enabled_ui(enabled, |ui| {
                    if theme::icon_button_sized(ui, glyph, false, &format!("{caption} ({keys})"), 22.0).clicked() {
                        actions.push(action);
                    }
                });
            }
        }
        if left_ui.available_width() > 80.0 {
            theme::divider(&mut left_ui);
            left_ui
                .add(egui::Label::new(RichText::new(&self.project.title).size(12.5).strong().color(theme::TEXT_DIM)).truncate())
                .on_hover_text(self.project.root.display().to_string());
        }

        // Center zone: single unified Play / Stop / Pause / Step / Restart group.
        let mut center_ui = ui.new_child(
            egui::UiBuilder::new().max_rect(center_rect).layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        center_ui.set_clip_rect(center_rect);
        transport.show(&mut center_ui, state, viewport_active, actions);

        // Right zone: right-to-left with responsive progressive disclosure so items never overflow left.
        let mut right_ui =
            ui.new_child(egui::UiBuilder::new().max_rect(right_rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
        right_ui.set_clip_rect(right_rect);
        right_ui.spacing_mut().item_spacing.x = 4.0;
        let ui = &mut right_ui;
        if theme::icon_button_sized(ui, icon::SETTINGS, false, &format!("{} (Ctrl+,)", t("menu.settings")), 22.0).clicked() {
            actions.push(Action::Settings);
        }
        let pending = self.assistant.has_pending();
        let hint = if pending { t("ai.review") } else { t("tab.assistant") };
        let assistant =
            theme::icon_button_sized(ui, icon::ASSISTANT, tab_visible(&self.dock, &Tab::Assistant), &format!("{hint} (Ctrl+L)"), 22.0);
        if pending {
            let at = assistant.rect.right_top() + egui::vec2(-3.0, 3.0);
            ui.painter().circle_filled(at, 3.0, theme::WARN);
        }
        if assistant.clicked() {
            actions.push(Action::ShowTab(Tab::Assistant));
        }
        if ui.available_width() > 140.0 {
            let search = egui::Frame::new()
                .fill(theme::INPUT_BG)
                .stroke(egui::Stroke::new(1.0, theme::INPUT_BORDER))
                .corner_radius(egui::CornerRadius::same(theme::RADIUS))
                .inner_margin(egui::Margin::symmetric(6, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        theme::key_chip(ui, "Ctrl+K");
                        ui.add_space(6.0);
                        ui.label(RichText::new(t("palette.search")).size(12.0).color(theme::TEXT_DIM));
                        theme::symbol_label(ui, icon::SEARCH, 14.0, theme::TEXT_FAINT);
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_text(format!("{} (Ctrl+K)", t("palette.title")))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            search.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), t("palette.title")));
            if search.has_focus() {
                theme::focus_ring(ui, search.rect);
            }
            if search.clicked() {
                actions.push(Action::OpenPalette(palette::Mode::Commands));
            }
        } else if theme::icon_button_sized(ui, icon::SEARCH, false, &format!("{} (Ctrl+K)", t("palette.title")), 22.0).clicked() {
            actions.push(Action::OpenPalette(palette::Mode::Commands));
        }
        if ui.available_width() > 72.0 {
            theme::divider(ui);
            let writing = self.game.write_blocker();
            let checking = self.game.is_checking();
            let busy = checking || writing.is_some();
            let captions =
                ui.available_width() >= theme::command_width(ui, t("game.build")) + theme::command_width(ui, t("game.check")) + 32.0;
            ui.add_enabled_ui(writing.is_none(), |ui| {
                let hint = writing.unwrap_or_else(|| t("game.build_hint"));
                let caption = if captions { t("game.build") } else { "" };
                if theme::command_button(ui, icon::BUILD, caption, false, hint).clicked() {
                    actions.push(Action::Build);
                }
            });
            ui.add_enabled_ui(!checking, |ui| {
                let hint = if checking { t("game.checking") } else { t("game.check_hint") };
                let caption = if captions { t("game.check") } else { "" };
                if theme::command_button(ui, icon::CHECK, caption, false, &format!("{hint} (F8)")).clicked() {
                    actions.push(Action::Check);
                }
            });
            if busy && ui.available_width() >= 20.0 {
                ui.spinner();
            }
        }
        if ui.available_width() > 120.0 {
            theme::divider(ui);
            let (color, label) = match state {
                GameState::Paused if viewport_active => (theme::WARN, t("viewport.mode_pause")),
                GameState::Running if viewport_active => (theme::OK, t("viewport.mode_play")),
                _ => game::state_label(state),
            };
            let text = match self.game.fps() {
                Some(fps) if !viewport_active && state == GameState::Running => format!("{label} · {} FPS", game::fps_label(fps)),
                _ => label.to_string(),
            };
            let chip = egui::Frame::new()
                .fill(color.gamma_multiply(0.14))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(7, 1))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(RichText::new(text).size(11.5).color(color));
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0, color);
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_text(if viewport_active { t("tab.viewport") } else { t("tab.debug") })
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if chip.clicked() {
                actions.push(Action::ShowTab(if viewport_active { Tab::Viewport } else { Tab::Debug }));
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
                ui.label(small(format!("{} · {state}", t("status.external")), color)).on_hover_text(hint);
            }
            if self.viewport.play_active() {
                let (color, state) = game::state_label(self.transport_state());
                ui.label(small(format!("{} · {state}", t("status.embedded")), color)).on_hover_text(t("status.embedded_hint"));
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
            let log_color = if errors > 0 {
                theme::ERROR
            } else if warnings > 0 {
                theme::WARN
            } else {
                theme::TEXT_DIM
            };
            let log = tf("status.log", &[("warnings", &warnings), ("errors", &errors)]);
            if clickable(ui, small(format!("{} {log}", icon::CONSOLE), log_color)).on_hover_text(t("tab.console")).clicked() {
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
            if scene.primary().is_some() {
                out.push(command(icon::COPY, t("hierarchy.duplicate"), fmt(ctrl, Key::D), Action::SceneDuplicate));
                out.push(command(icon::TRASH, t("hierarchy.delete"), "Del".into(), Action::SceneDelete));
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

/// A caption changing to an icon, or Pause changing to Resume, must never move a command
/// under the pointer or leave a disabled command clickable. Exercise actual egui input.
#[cfg(test)]
#[test]
fn transport_targets_survive_collapse_and_play_state() {
    for (width, scale) in [(1920.0, 1.0), (1536.0, 1.0), (1280.0, 1.0), (1366.0 / 1.5, 1.5), (780.0, 1.0)] {
        let ctx = egui::Context::default();
        theme::apply(&ctx, scale);
        let frame = |state, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 60.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let mut targets = [egui::Pos2::ZERO; 4];
            let mut out = ctx.run_ui(input, |ui| {
                let transport = Transport::fit(ui, (width - 700.0).max(100.0));
                let bar = egui::Rect::from_center_size(egui::pos2(width * 0.5, 30.0), egui::vec2(transport.width(), 28.0));
                let mut strip = ui.new_child(
                    egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
                );
                strip.set_clip_rect(bar);
                transport.show(&mut strip, state, true, &mut actions);
                let mut x = bar.left() + 3.0;
                for (target, slot) in targets.iter_mut().zip(transport.slots) {
                    *target = egui::pos2(x + slot * 0.5, 30.0);
                    x += slot + 2.0;
                }
            });
            out.textures_delta.clear();
            (targets, actions)
        };
        let (targets, _) = frame(GameState::Stopped, vec![]);
        let click = |state, index: usize| {
            let pos = targets[index];
            let button =
                |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
            assert_eq!(frame(state, vec![egui::Event::PointerMoved(pos)]).0, targets);
            frame(state, vec![button(true)]);
            frame(state, vec![button(false)]).1
        };
        assert!(matches!(click(GameState::Stopped, 0).as_slice(), [Action::TogglePlay]));
        assert!(click(GameState::Stopped, 1).is_empty());
        assert!(matches!(click(GameState::Stopped, 2).as_slice(), [Action::FirstFrame]));
        assert!(click(GameState::Stopped, 3).is_empty());
        assert!(matches!(click(GameState::Running, 1).as_slice(), [Action::TogglePause]));
        assert!(matches!(click(GameState::Paused, 1).as_slice(), [Action::TogglePause]));
        assert!(matches!(click(GameState::Paused, 2).as_slice(), [Action::Step]));
        assert!(matches!(click(GameState::Running, 3).as_slice(), [Action::Restart]));
        assert!(matches!(click(GameState::Running, 0).as_slice(), [Action::Stop]));
    }
}
