//! Spark Lens: compose from a scene object, script line or project diagnostic.
//! Shortcuts create visible drafts or local workspace actions, never hidden prompts.

use super::{AssistantPanel, Item, PanelAction, Route, Scope, ToolState, activity};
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
        // A stopped read-only worker may still be inside a blocking call. Drop
        // its receiver now: a late result cannot enter the new conversation.
        // Editing workers must reach Idle so their undo group closes normally.
        if self.busy && !self.can_leave_stopped_turn() {
            return;
        }
        self.items.clear();
        self.sent_scope = None;
        self.retry_draft = None;
        self.busy = false;
        self.started_at = None;
        self.attempt = 0;
        self.preview_index = None;
        self.scene_target = None;
        self.files_read.clear();
        self.generation = super::fresh_chat_id();
        self.scene_steps = 0;
        self.agent = None;
        self.lens.new_provider = false;
        self.focus_input = true;
    }

    fn can_leave_stopped_turn(&self) -> bool {
        self.is_stopped() && self.active_scope() != Scope::Propose && !self.has_pending()
    }

    pub(super) fn status(&self) -> String {
        if self.is_stopped() {
            t("ai.stopping").into()
        } else if self.has_pending() {
            t("ai.review").into()
        } else if let Some(Item::Tool { name, state: ToolState::Running, .. }) = self.items.last() {
            activity::stage(name).into()
        } else if self.preview_index.is_some_and(|(_, attempt)| attempt == self.attempt) {
            t("ai.receiving").into()
        } else if self.attempt > 1 {
            tf("ai.retrying", &[("n", &self.attempt)])
        } else if self.attempt == 0 {
            t("ai.preparing").into()
        } else {
            t("ai.waiting").into()
        }
    }

    fn host_button(&self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) {
        let Some(document) = self.document_host else { return };
        let (glyph, hint) = if document { (icon::LAYOUT, "ai.to_sidebar") } else { (icon::SCALE, "ai.to_document") };
        if theme::icon_button(ui, glyph, false, t(hint)).clicked() {
            route(Route::ToggleHost);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, ready: bool, compact: bool, route: &mut impl FnMut(Route)) {
        if self.busy || self.has_pending() {
            ui.horizontal(|ui| {
                self.host_button(ui, route);
                let stopping = self.is_stopped();
                if ui
                    .add_enabled(!stopping, egui::Button::new(format!("{}  {}", icon::STOP, t("ai.stop"))))
                    .on_hover_text(t("ai.stop_hint"))
                    .clicked()
                {
                    self.stop();
                }
                if self.can_leave_stopped_turn() && theme::icon_button(ui, icon::BROOM_NEW, false, t("ai.stop_new")).clicked() {
                    self.new_chat();
                    return;
                }
                let stage = self.status();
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
            self.host_button(ui, route);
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
        let access = match self.scope {
            Scope::Chat => t("ai.scope_chat_hint"),
            Scope::Read => t("ai.scope_read_hint"),
            Scope::Propose => t("ai.provider_scope"),
        };
        ui.add(egui::Label::new(RichText::new(access).small().color(theme::TEXT_DIM)).wrap());
        let hint = if !ready {
            t("ai.setup_hint")
        } else if self.scope == Scope::Chat {
            t("ai.chat_intro")
        } else {
            t("ai.empty_hint")
        };
        if compact {
            heading.on_hover_text(hint);
        } else {
            ui.add(egui::Label::new(RichText::new(hint).color(theme::TEXT_DIM)).wrap());
        }
        if !ready {
            return;
        }
        ui.add_space(2.0);
        if self.scope == Scope::Chat {
            if ui.button(t("ai.allow_read")).clicked() {
                self.change_scope(Scope::Read);
            }
            return;
        }
        for key in ["ai.example_1", "ai.example_2", "ai.example_3"] {
            if self.scope == Scope::Read && key != "ai.example_1" {
                continue;
            }
            if key == "ai.example_2" && self.lens.scene.is_none() {
                continue;
            }
            if ui.add(egui::Button::new(t(key)).wrap()).clicked() {
                self.suggest(t(key).to_owned());
            }
        }
    }

    /// Restore only an empty composer, and only in the same conversation.
    /// No send, approval or tool execution is implied by Retry.
    fn can_restore_request(&self) -> bool {
        !self.busy
            && !self.has_pending()
            && !self.lens.new_provider
            && self.sent_scope == Some(self.scope)
            && self.input.is_empty()
            && self.attachments.is_empty()
            && self.retry_draft.is_some()
    }

    pub(super) fn restore_request(&mut self) {
        if self.can_restore_request()
            && let Some((text, attachments)) = &self.retry_draft
        {
            self.input.clone_from(text);
            self.attachments.clone_from(attachments);
            self.focus_input = true;
        }
    }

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
            && self.retry_draft.is_some()
            && ui
                .add_enabled(self.can_restore_request(), egui::Button::new(format!("{}  {}", icon::RELOAD, t("ai.retry"))).wrap())
                .on_hover_text(t("ai.retry_hint"))
                .on_disabled_hover_text(t("ai.retry_draft"))
                .clicked()
        {
            self.restore_request();
        }
    }

    fn scope_menu(&mut self, ui: &mut egui::Ui) {
        let options = [
            (Scope::Chat, "ai.scope_chat", "ai.scope_chat_hint"),
            (Scope::Read, "ai.scope_read", "ai.scope_read_hint"),
            (Scope::Propose, "ai.scope_edit", "ai.provider_scope"),
        ];
        let (_, label, hint) = options.iter().find(|(scope, _, _)| *scope == self.scope).unwrap();
        ui.menu_button(format!("{} {}", t(label), icon::CARET_DOWN), |ui| {
            ui.set_width(250.);
            for (scope, label, detail) in options {
                if ui.selectable_label(self.scope == scope, t(label)).clicked() {
                    self.change_scope(scope);
                    ui.close();
                }
                ui.add(egui::Label::new(RichText::new(t(detail)).small().color(theme::TEXT_DIM)).wrap());
            }
            ui.separator();
            ui.add(egui::Label::new(t("ai.scope_thread")).wrap());
        })
        .response
        .on_hover_text(t(hint));
    }

    fn preview_button(&mut self, ui: &mut egui::Ui) {
        let label = if self.attachments.is_empty() { icon::EYE.to_string() } else { format!("{} {}", icon::EYE, self.attachments.len()) };
        let response = ui.button(label).on_hover_text(t("ai.preview_message"));
        egui::Popup::from_toggle_button_response(&response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(305.).show(
            |ui| {
                ui.set_width(305.);
                ui.strong(t("ai.preview_message"));
                ui.add(
                    egui::Label::new(
                        RichText::new(t(match self.scope {
                            Scope::Chat => "ai.scope_chat_hint",
                            Scope::Read => "ai.scope_read_hint",
                            Scope::Propose => "ai.provider_scope",
                        }))
                        .small()
                        .color(theme::TEXT_DIM),
                    )
                    .wrap(),
                );
                egui::ScrollArea::vertical().id_salt("message-preview").max_height(280.).show(ui, |ui| {
                    let mut remove = None;
                    for (i, anchor) in self.attachments.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if theme::icon_button_sized(ui, icon::CLOSE, false, t("ai.detach"), 22.).clicked() {
                                remove = Some(i);
                            }
                            ui.add(egui::Label::new(&anchor.label).truncate()).on_hover_text(&anchor.draft);
                        });
                    }
                    if let Some(index) = remove {
                        self.attachments.remove(index);
                    }
                    ui.separator();
                    ui.add(egui::Label::new(self.payload()).wrap().selectable(true));
                });
            },
        );
    }

    fn context_bar(&mut self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) {
        if self.scope == Scope::Chat {
            return;
        }
        let anchors = [(icon::SCENE, &self.lens.scene), (icon::SCRIPT, &self.lens.script)];
        let problems = self.lens.problems;
        if anchors.iter().all(|(_, a)| a.is_none()) && problems == 0 && self.attachments.is_empty() {
            return;
        }
        let mut attach = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            if problems > 0 {
                let title = format!("{} {problems}", icon::ERROR);
                if ui.button(RichText::new(title).color(theme::ERROR)).on_hover_text(t("ai.to_problems")).clicked() {
                    route(Route::Problems);
                }
            }
            if anchors.iter().any(|(_, a)| a.is_some()) {
                let compact = ui.available_width() < 260.;
                let label = if compact { icon::PLUS.to_owned() } else { format!("{} {}", icon::PLUS, t("ai.attach_pick")) };
                ui.menu_button(label, |ui| {
                    ui.set_width(250.);
                    ui.add(egui::Label::new(t("ai.add_ref")).wrap());
                    for (glyph, anchor) in anchors {
                        if let Some(anchor) = anchor {
                            let line = format!("{glyph}  {}", anchor.label);
                            if ui.add(egui::Button::new(line).truncate()).on_hover_text(&anchor.draft).clicked() {
                                attach = Some(anchor.clone());
                                ui.close();
                            }
                        }
                    }
                })
                .response
                .on_hover_text(t("ai.attach_pick"));
            }
            if let Some(first) = self.attachments.first() {
                let n = self.attachments.len();
                let title = if n > 1 { format!("+{} · {}", n - 1, first.label) } else { first.label.clone() };
                let width = (ui.available_width() - 28.).max(1.);
                ui.add_sized([width, 22.], egui::Label::new(RichText::new(title).color(theme::ACCENT)).truncate())
                    .on_hover_text(&first.draft);
                if theme::icon_button_sized(ui, icon::CLOSE, false, t("ai.detach"), 22.).clicked() {
                    self.attachments.remove(0);
                }
            } else {
                ui.add(egui::Label::new(RichText::new(t("ai.no_attachments")).small().color(theme::TEXT_DIM)).truncate());
            }
        });
        if let Some(anchor) = attach {
            self.attach(anchor);
        }
    }

    /// Reuse Check and Play. Check can save every dirty document: the button
    /// itself says so (a disabled hover tip or an icon is not consent).
    fn outcome(&self, ui: &mut egui::Ui, route: &mut impl FnMut(Route)) {
        if self.scope == Scope::Chat || self.busy || !self.items.iter().any(|item| matches!(item, Item::User(_))) {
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

    fn composer(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        compact: bool,
        draft_height: f32,
        route: &mut impl FnMut(Route),
    ) -> Option<PanelAction> {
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
                    .max_height(draft_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let mut edit = egui::TextEdit::multiline(&mut self.input)
                            .id_salt("ai-input")
                            .hint_text(t(if self.scope == Scope::Chat { "ai.chat_input" } else { "ai.input_hint" }))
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
                                        !self.input.trim().is_empty() || !self.attachments.is_empty(),
                                        theme::primary_button(format!("{}  {}", icon::SEND, t("ai.send"))),
                                    )
                                    .on_hover_text(t("ai.input_keys"));
                                if (send.clicked() || enter) && (!self.input.trim().is_empty() || !self.attachments.is_empty()) {
                                    action = Some(PanelAction::Send(self.payload()));
                                }
                            }
                        }
                        if !self.busy {
                            self.scope_menu(ui);
                        }
                        if ui.available_width() > 33. || !self.attachments.is_empty() {
                            self.preview_button(ui);
                        }
                        if ui.available_width() > 45.
                            && let Some(local) = self.actions(ui, route)
                        {
                            action = Some(local);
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
            let has_context =
                !self.attachments.is_empty() || self.lens.problems > 0 || self.lens.scene.is_some() || self.lens.script.is_some();
            let draft_height = if compact {
                25.
            } else if ui.available_height() >= 430. && self.input.lines().nth(2).is_some() {
                66.
            } else {
                42.
            };
            let reserve = if compact {
                70.0
            } else if has_context {
                78. + draft_height
            } else {
                48. + draft_height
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
            ui.push_id(("ai-composer", self.generation, self.lens.new_provider), |ui| {
                self.composer(ui, ready, compact, draft_height, &mut route)
            })
            .inner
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
    fn attachments_freeze_the_clicked_context_and_plain_chat_drops_it_before_send() {
        let mut panel = AssistantPanel { provider: 0, ..Default::default() };
        assert_eq!(panel.scope, Scope::Chat);
        panel.suggest("Что здесь?".into());
        let attached =
            Anchor { label: "старая камера".repeat(12), draft: "level.scene · Camera #left".into(), ..Default::default() };
        panel.attach(attached.clone());
        panel.attach(attached);
        panel.lens.scene = Some(Anchor { label: "new".into(), draft: "level.scene · Camera #right".into(), ..Default::default() });
        assert_eq!(panel.scope, Scope::Read);
        assert_eq!(panel.attachments.len(), 1);
        assert_eq!(panel.payload(), "Что здесь?\n\nlevel.scene · Camera #left");
        for width in [220., 420.] {
            let text = render_at(&mut panel, width, 310., true);
            assert!(text.iter().any(|label| label.contains(t("ai.send"))), "{text:?}");
            assert!(text.iter().any(|label| label.contains(t("ai.scope_read"))), "{text:?}");
        }
        let first = panel.payload();
        panel.started(first.clone(), None);
        assert!(matches!(panel.items.as_slice(), [Item::User(text)] if *text == first));
        assert!(panel.attachments.is_empty() && panel.input.is_empty());
        panel.event(&egui::Context::default(), crate::ai::Event::Idle);
        panel.suggest("привет".into());
        panel.attach(Anchor { label: "line".into(), draft: "secret.luau:9".into(), ..Default::default() });
        panel.change_scope(Scope::Chat);
        assert_eq!(panel.payload(), "привет");
        assert!(panel.attachments.is_empty() && panel.scope_changed());
        panel.change_scope(Scope::Read);
        assert!(!panel.scope_changed(), "returning before send should preserve the earlier conversation");
    }

    #[test]
    fn chat_shows_the_question_answer_context_and_three_line_draft_at_large_scale() {
        let mut panel = AssistantPanel { provider: 0, document_host: Some(false), scope: Scope::Read, ..Default::default() };
        panel.items.push(Item::User("Где камера?".into()));
        panel.items.push(Item::Text("Первый абзац.\n\nВторой абзац.\n\nТретий абзац.".into()));
        panel.attach(Anchor { label: "level.scene · Camera".into(), draft: "level.scene · Camera #left".into(), ..Default::default() });
        panel.lens.script = Some(Anchor { label: "рычаг".repeat(90), draft: "src/рычаг.luau:17".into(), ..Default::default() });
        let draft = "Ещё вопрос\nВторая строка\nТретья строка";
        panel.suggest(draft.into());
        for (width, document) in [(410., false), (615., true), (410., false)] {
            panel.document_host = Some(document);
            let visible = render_at(&mut panel, width, 520., true).join("\n");
            for want in ["Где камера?", "Первый абзац.", "Третий абзац.", "Camera", "Третья строка", t("ai.send")]
            {
                assert!(visible.contains(want), "missing {want} @ {width}: {visible}");
            }
            assert_eq!(panel.input, draft);
            assert_eq!(panel.attachments.len(), 1);
        }
    }

    #[test]
    fn narrow_panel_keeps_the_draft_and_primary_action_with_long_context() {
        for width in [220., 260., 360., 460.] {
            let mut panel = AssistantPanel { provider: 0, scope: Scope::Propose, ..Default::default() };
            panel.lens.scene = Some(Anchor { label: "камера".repeat(50), draft: "Camera".into(), ..Default::default() });
            panel.lens.script = Some(Anchor { label: "script".repeat(50), draft: "src/scene.luau:42".into(), ..Default::default() });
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

    #[test]
    fn sent_attachments_and_successful_reads_remain_distinct_on_screen() {
        use crate::ai::{Event, mcp::ToolOutput};
        use serde_json::json;
        let ctx = egui::Context::default();
        let mut panel = AssistantPanel { provider: 0, ..Default::default() };
        panel.suggest("Что здесь?".into());
        panel.attach(Anchor {
            label: "Камера #left".into(), draft: "scenes/level.scene · Camera #left".into(), ..Default::default()
        });
        panel.lens.scene =
            Some(Anchor { label: "Камера #right".into(), draft: "scenes/level.scene · Camera #right".into(), ..Default::default() });
        let before = render_at(&mut panel, 350., 650., true).join("\n");
        assert!(before.contains("#left") && !before.contains("#right"), "{before}");
        let target = super::super::SceneTarget {
            path: "game/scenes/level.scene".into(),
            label: "scenes/level.scene".into(),
            revision: (0, 0),
            disk: None,
        };
        panel.started(panel.payload(), Some(target));
        for (i, (name, input)) in [
            ("editor_state", json!({})),
            ("list_files", json!({"dir":"src"})),
            ("scene_read", json!({})),
            ("read_file", json!({"path":"src/дверь.luau"})),
            ("read_file", json!({"path":"absent.luau"})),
        ]
        .into_iter()
        .enumerate()
        {
            let id = i.to_string();
            panel.event(&ctx, Event::ToolStarted { id: id.clone(), name: name.into(), input });
            let output = if i == 4 { ToolOutput::error("not found") } else { ToolOutput::ok("не для квитанции") };
            panel.event(&ctx, Event::ToolFinished { id, output });
        }
        panel.event(&ctx, Event::Text("Готово.".into()));
        panel.event(&ctx, Event::Idle);
        let after = render_at(&mut panel, 350., 720., true).join("\n");
        for label in [t("ai.read_receipt"), t("ai.read_state"), "src/", "scenes/level.scene · ", "src/дверь.luau", "Готово."] {
            assert!(after.contains(label), "missing {label}: {after}");
        }
        assert!(!after.contains("absent.luau") && !after.contains("не для квитанции"));
        assert!(!after.contains("#right"));
    }
}
