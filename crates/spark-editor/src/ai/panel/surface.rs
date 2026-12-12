//! Spark Lens: compose from a scene object, script line or project diagnostic.
//! Shortcuts create visible drafts or local workspace actions, never hidden prompts.

use super::{AssistantPanel, Item, PanelAction, Route, ToolState, activity};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText};

impl AssistantPanel {
    /// Append rather than replace an unsent question, even if a previous turn is running.
    pub(crate) fn suggest(&mut self, draft: String) {
        if !self.input.trim_end().ends_with(draft.trim_end()) {
            if !self.input.is_empty() && !self.input.ends_with('\n') {
                self.input.push('\n');
            }
            self.input.push_str(&draft);
        }
        self.focus_input = true;
        self.show_endpoint = false;
    }

    /// Preserve the visible, unsent draft, not the previous conversation's undo history.
    pub(crate) fn new_chat(&mut self) {
        self.items.clear();
        self.generation = super::fresh_chat_id();
        self.scene_steps = 0;
        self.agent = None;
        self.lens.new_provider = false;
        self.focus_input = true;
    }

    fn header(&mut self, ui: &mut egui::Ui, ready: bool, compact: bool, route: &mut impl FnMut(Route)) {
        if self.busy || self.has_pending() {
            ui.horizontal(|ui| {
                let stopping = self.is_stopped();
                if ui
                    .add_enabled(!stopping, egui::Button::new(format!("{}  {}", icon::STOP, t("ai.stop"))))
                    .on_hover_text(t("ai.stop_hint"))
                    .clicked()
                {
                    self.stop();
                }
                let stage = if stopping {
                    t("ai.stopping")
                } else if self.has_pending() {
                    t("ai.review")
                } else if let Some(Item::Tool { name, state: ToolState::Running, .. }) = self.items.last() {
                    activity::stage(name)
                } else {
                    t("ai.waiting")
                };
                if !self.has_pending() {
                    ui.add(egui::Spinner::new().size(14.0));
                }
                let seconds = self.started_at.map_or(0, |clock| clock.elapsed().as_secs());
                let label = format!("{}:{:02}  {stage}", seconds / 60, seconds % 60);
                ui.add(
                    egui::Label::new(RichText::new(label).color(if self.has_pending() { theme::WARN } else { theme::TEXT_DIM })).truncate(),
                )
                .on_hover_text(stage);
            });
            return;
        }

        ui.horizontal(|ui| {
            if theme::icon_button(ui, icon::SETTINGS, false, t("ai.connection")).clicked() {
                self.show_endpoint = true;
            }
            if theme::icon_button(ui, icon::BROOM_NEW, false, t("ai.new_chat")).clicked() {
                self.new_chat();
            }
            // In a short dock the same references and commands are available on demand.
            // Never reserve a full row for them at the expense of the reply itself.
            let has_context = self.lens.problems > 0 || self.lens.scene.is_some() || self.lens.script.is_some();
            let has_result = !self.lens.new_provider && self.items.iter().any(|item| matches!(item, Item::User(_)));
            if compact && (has_context || has_result) {
                ui.menu_button(icon::PLUS, |ui| {
                    ui.set_width(268.0);
                    if has_context {
                        ui.weak(t("ai.add_ref"));
                        self.context_bar(ui, route);
                    }
                    if has_result {
                        self.outcome(ui, route);
                    }
                })
                .response
                .on_hover_text(t("ai.context_menu"));
            }
            let title = if self.provider == 0 {
                if ready { format!("Claude · {}", self.model()) } else { "Claude".to_owned() }
            } else {
                // A model id alone does not say which router receives the question.
                // Keep paths, query strings and credentials out of the caption.
                let uri = self.endpoint.base_url.trim().parse::<ureq::http::Uri>().ok();
                let host = uri.as_ref().and_then(|u| u.host()).unwrap_or_else(|| t("ai.openai"));
                if ready { format!("{host} · {}", self.endpoint.model.trim()) } else { host.to_owned() }
            };
            let title = if ready { title } else { format!("{} · {title}", t("ai.offline")) };
            let color = if ready { theme::TEXT_DIM } else { theme::WARN };
            let button = egui::Button::new(RichText::new(&title).size(12.0).color(color)).frame(false).truncate();
            if ui.add(button).on_hover_text(format!("{title}\n{}", t("ai.connection"))).clicked() {
                self.show_endpoint = true;
            }
        });
    }

    fn welcome(&mut self, ui: &mut egui::Ui, ready: bool, compact: bool) {
        let title = if !ready {
            t("ai.setup_title")
        } else if self.lens.new_provider {
            t("ai.new_chat")
        } else {
            t("ai.empty_title")
        };
        let heading = ui.strong(title);
        // An environment key skips Setup. The first Send still needs a visible scope.
        ui.add(egui::Label::new(RichText::new(t("ai.provider_scope")).small().color(theme::TEXT_DIM)).wrap());
        let hint = if ready { t("ai.empty_hint") } else { t("ai.setup_hint") };
        if compact {
            heading.on_hover_text(hint);
        } else {
            ui.add(egui::Label::new(RichText::new(hint).color(theme::TEXT_DIM)).wrap());
        }
        if !ready {
            return;
        }
        ui.add_space(2.0);
        for key in ["ai.example_1", "ai.example_2", "ai.example_3"] {
            if key == "ai.example_2" && self.lens.scene.is_none() {
                continue;
            }
            if ui.add(egui::Button::new(t(key)).wrap()).clicked() {
                self.suggest(t(key).to_owned());
            }
        }
    }

    /// The retry action copies the user's words, not tool calls that may already
    /// have taken effect. The user can amend the draft before sending it again.
    fn retry(&mut self, ui: &mut egui::Ui) {
        if self.busy {
            return;
        }
        let last_user = self.items.iter().rposition(|item| matches!(item, Item::User(_)));
        let Some(index) = last_user else {
            return;
        };
        let stopped = self.is_stopped();
        if stopped {
            ui.colored_label(theme::WARN, t("ai.stopped"));
        }
        let failed =
            self.items[index + 1..].iter().any(|item| matches!(item, Item::Error(_) | Item::Tool { state: ToolState::Failed, .. }));
        if (stopped || failed)
            && ui.button(format!("{}  {}", icon::RELOAD, t("ai.retry"))).on_hover_text(t("ai.retry_hint")).clicked()
            && let Item::User(text) = &self.items[index]
        {
            self.suggest(text.clone());
        }
    }

    fn context_bar(&mut self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) {
        let anchors = [(icon::SCENE, &self.lens.scene), (icon::SCRIPT, &self.lens.script)];
        let n = anchors.iter().filter(|(_, anchor)| anchor.is_some()).count();
        let problems = self.lens.problems;
        if n == 0 && problems == 0 {
            return;
        }
        let mut draft = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if problems > 0 {
                let title = format!("{} {problems}", icon::ERROR);
                if ui.button(RichText::new(title).color(theme::ERROR)).on_hover_text(t("ai.to_problems")).clicked() {
                    route(Route::Problems);
                }
            }
            let width = ((ui.available_width() + 4.0) / n.max(1) as f32 - 4.0).max(1.0);
            for (glyph, anchor) in anchors {
                if let Some(anchor) = anchor {
                    let label = format!("{glyph}  {}", anchor.label);
                    let button = egui::Button::new(RichText::new(label).size(12.0)).truncate();
                    if ui.add_sized([width, 22.0], button).on_hover_text(format!("{}\n{}", t("ai.add_ref"), anchor.draft)).clicked() {
                        draft = Some(anchor.draft.clone());
                    }
                }
            }
        });
        if let Some(text) = draft {
            self.suggest(text);
        }
    }

    /// Reuse Check and Play. Check can save every dirty document: the button
    /// itself says so (a disabled hover tip or an icon is not consent).
    fn outcome(&self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) {
        if self.busy || !self.items.iter().any(|item| matches!(item, Item::User(_))) {
            return;
        }
        ui.separator();
        if self.lens.checking {
            ui.label(t("problems.checking"));
        } else if let Some((ok, frames, objects)) = self.lens.last_check {
            let last = if ok { tf("ai.last_ok", &[("frames", &frames), ("objects", &objects)]) } else { t("ai.last_failed").to_owned() };
            let button =
                egui::Button::new(RichText::new(last).small().color(if ok { theme::TEXT_DIM } else { theme::ERROR })).frame(false).wrap();
            if ui.add(button).on_hover_text(t("ai.to_problems")).clicked() {
                route(Route::Problems);
            }
        }
        if let Some(reason) = self.lens.blocked {
            ui.weak(reason);
        } else if self.lens.external {
            ui.weak(t("ai.external"));
        }
        let can_run = self.lens.blocked.is_none() && !self.lens.checking && !self.lens.external;
        ui.horizontal_wrapped(|ui| {
            let title = if self.lens.dirty { t("ai.save_check") } else { t("game.check") };
            // Save-all and Check are a single explicitly labelled local command.
            if ui.add_enabled(can_run, egui::Button::new(title).wrap()).clicked() {
                route(Route::Check);
            }
            if self.lens.playing {
                if ui.button(t("menu.game")).on_hover_text(t("ai.to_game")).clicked() {
                    route(Route::Game);
                }
            } else if !self.lens.dirty
                && ui
                    .add_enabled(can_run, egui::Button::new(format!("{}  {}", icon::RUN, t("viewport.play"))))
                    .on_hover_text(t("ai.play"))
                    .clicked()
            {
                route(Route::Play);
            }
        });
    }

    fn actions(&self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) -> Option<PanelAction> {
        if self.busy {
            ui.add(egui::Label::new(RichText::new(t("ai.next_draft")).small().color(theme::TEXT_DIM)).truncate());
        } else if self.scene_steps == 1 && !self.lens.new_provider {
            let label = format!("{}  {}", icon::UNDO, t("scene.undo"));
            if ui.add(egui::Button::new(label).truncate()).on_hover_text(t("ai.undo_turn")).clicked() {
                return Some(PanelAction::UndoTurn);
            }
        } else if self.lens.scene.is_some()
            && ui.add(egui::Button::new(t("menu.scene")).frame(false).truncate()).on_hover_text(t("ai.to_scene")).clicked()
        {
            route(Route::Scene);
        }
        None
    }

    fn composer(&mut self, ui: &mut egui::Ui, ready: bool, compact: bool, route: &mut impl FnMut(Route)) -> Option<PanelAction> {
        let mut action = None;
        if !compact {
            self.context_bar(ui, route);
        }
        egui::Frame::new()
            .fill(theme::INPUT_BG)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .corner_radius(theme::RADIUS)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let can_send = ready && !self.busy;
                let response = egui::ScrollArea::vertical()
                    .id_salt("ai-draft")
                    .min_scrolled_height(0.)
                    .max_height(if compact { 25.0 } else { 42.0 })
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let mut edit = egui::TextEdit::multiline(&mut self.input)
                            .id_salt("ai-input")
                            .hint_text(t("ai.input_hint"))
                            .desired_rows(1)
                            .frame(egui::Frame::NONE)
                            .desired_width(f32::INFINITY);
                        if can_send {
                            edit = edit.return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter));
                        }
                        ui.add(edit).on_hover_text(t("ai.input_keys"))
                    })
                    .inner;
                // Don't send on the same keystroke that selected an example or a context link.
                let enter = !self.focus_input
                    && response.has_focus()
                    && ui.input(|i| {
                        i.events.iter().any(|event| {
                            matches!(
                                event,
                                egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
                                    if modifiers.is_none()
                            )
                        })
                    });
                if self.focus_input {
                    response.request_focus();
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                        let end = egui::text::CCursor::new(self.input.chars().count());
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                        egui::TextEdit::store_state(ui.ctx(), response.id, state);
                    }
                    self.focus_input = false;
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 26.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if !self.busy {
                            if !ready {
                                if ui.button(t("ai.connect")).clicked() {
                                    self.show_endpoint = true;
                                }
                            } else {
                                let send = ui
                                    .add_enabled(
                                        !self.input.trim().is_empty(),
                                        theme::primary_button(format!("{}  {}", icon::SEND, t("ai.send"))),
                                    )
                                    .on_hover_text(t("ai.input_keys"));
                                if (send.clicked() || enter) && !self.input.trim().is_empty() {
                                    action = Some(PanelAction::Send(self.input.trim().to_owned()));
                                }
                            }
                        }
                        let local = self.actions(ui, route);
                        if local.is_some() {
                            action = local;
                        }
                    },
                );
            });
        action
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, credentials: Result<(), &str>, mut route: impl FnMut(Route)) -> Option<PanelAction> {
        let width = ui.available_width();
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.y = 4.0;
            if self.show_endpoint && !self.busy && !self.has_pending() {
                ui.push_id(("ai-setup", self.generation), |ui| self.provider_ui(ui, credentials));
                return None;
            }
            let ready = credentials.is_ok() && self.model_ready();
            let compact = ui.available_height() < 260.0;
            self.header(ui, ready, compact, &mut route);
            if !compact {
                ui.separator();
            }
            if self.has_pending() {
                return self.review(ui);
            }
            let has_context = self.lens.problems > 0 || self.lens.scene.is_some() || self.lens.script.is_some();
            let reserve = if compact {
                70.0
            } else if has_context {
                120.0
            } else {
                90.0
            };
            let height = (ui.available_height() - reserve).max(12.0);
            // Don't imply another provider knows this history. Returning to the original
            // settings before Send restores it; only sending starts the new conversation.
            let welcome = self.items.is_empty() || self.lens.new_provider;
            egui::ScrollArea::vertical()
                .id_salt(("ai-thread", self.generation, self.lens.new_provider))
                .min_scrolled_height(0.0)
                .max_height(height)
                .auto_shrink([false, false])
                .stick_to_bottom(!welcome)
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(1.0));
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if welcome {
                        self.welcome(ui, ready, compact);
                    } else {
                        ui.push_id(self.generation, |ui| activity::transcript(ui, &self.items, &mut route));
                        self.retry(ui);
                        if !compact {
                            self.outcome(ui, &mut route);
                        }
                    }
                });
            // Isolate cursor, Ctrl+Z stack, scroll and Send focus across chats and projects.
            ui.push_id(("ai-composer", self.generation, self.lens.new_provider), |ui| self.composer(ui, ready, compact, &mut route)).inner
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::super::context::Anchor;
    use super::*;
    fn render(panel: &mut AssistantPanel, width: f32, ready: bool) -> Vec<String> {
        render_at(panel, width, 350.0, ready)
    }

    fn render_at(panel: &mut AssistantPanel, width: f32, height: f32, ready: bool) -> Vec<String> {
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            child.set_clip_rect(dock);
            let auth = if ready { Ok(()) } else { Err("not connected") };
            let action = panel.ui(&mut child, auth, |_| panic!("opening a tab must be explicit"));
            assert!(action.is_none());
            assert!(child.min_rect().right() <= dock.right() + 1.0, "panel too wide: {:?}", child.min_rect());
        });
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(text) if s.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()) => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .collect()
    }
    #[test]
    fn narrow_panel_keeps_the_draft_and_primary_action_with_long_context() {
        for width in [220., 260., 360., 460.] {
            let mut panel = AssistantPanel { provider: 0, ..Default::default() };
            panel.lens.scene = Some(Anchor { label: "камера".repeat(50), draft: "Camera".into() });
            panel.lens.script = Some(Anchor { label: "script".repeat(50), draft: "src/scene.luau:42".into() });
            panel.lens.problems = 999;
            panel.suggest("look here".into());
            panel.suggest("src/scene.luau:42".into());
            let text = render(&mut panel, width, false);
            assert!(text.iter().any(|label| label.contains(t("ai.connect"))), "{text:?}");
            assert_eq!(panel.input, "look here\nsrc/scene.luau:42");
            panel.error("offline".into());
            panel.scene_steps = 1;
            let text = render(&mut panel, width, true);
            assert!(text.iter().any(|label| label.contains(t("ai.send"))), "{text:?}");
            assert_eq!(panel.input, "look here\nsrc/scene.luau:42");
            panel.lens.new_provider = true;
            panel.provider = 1;
            panel.endpoint.base_url = "https://models.invalid/api/private".into();
            panel.endpoint.model = "long-id".repeat(30);
            let fresh = render(&mut panel, width, true);
            assert!(fresh.iter().any(|label| label.contains(t("ai.provider_scope"))), "{fresh:?}");
            assert!(fresh.iter().any(|label| label.contains(t("ai.new_chat"))));
            assert!(fresh.iter().any(|label| label.contains("models.invalid")));
            assert!(!fresh.iter().any(|label| label.contains("offline") || label.contains("/api/private")));
            panel.provider = 0;
            panel.lens.new_provider = false;
            assert!(render(&mut panel, width, true).iter().any(|label| label.contains("offline")));
            let short = render_at(&mut panel, width, 180.0, true);
            assert!(short.iter().any(|label| label.contains("offline")), "{short:?}");
            assert!(short.iter().any(|label| label.contains(t("ai.send"))), "{short:?}");
            assert_eq!(panel.input, "look here\nsrc/scene.luau:42");
            panel.started(panel.input.clone(), None);
            assert!(panel.input.is_empty());
            let text = render(&mut panel, width, true);
            assert!(text.iter().any(|label| label.contains(t("ai.stop"))), "{text:?}");
            panel.busy = false;
            panel.lens.dirty = true;
            let text = render(&mut panel, width, true);
            assert!(text.iter().any(|label| label.contains(t("ai.save_check"))), "{text:?}");
            assert!(!text.iter().any(|label| label.contains(t("viewport.play"))), "{text:?}");
        }
    }
}
