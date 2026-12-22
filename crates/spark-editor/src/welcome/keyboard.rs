//! The keyboard page of the settings: every command, its keys, recording a new combination, conflicts and resets.

use eframe::egui::{self, RichText};

use crate::i18n::{t, tf};
use crate::keys::{self, Binding, COMMANDS, Category, Cmd, Keymap};
use crate::settings::Settings;
use crate::theme::{self, icon};

#[derive(Default)]
pub(super) struct KeyPage {
    /// Shows only commands on this combination.
    by_key: Option<Binding>,
    listening: bool,
    /// The command waiting for a combination, and which of its keys is being replaced (`None` = one more).
    recording: Option<(Cmd, Option<usize>)>,
    /// A combination that is already taken: `(command, slot, binding, owner)`.
    conflict: Option<(Cmd, Option<usize>, Binding, Cmd)>,
}

fn store(keymap: &mut Keymap, settings: &Settings, cmd: Cmd, bindings: Vec<Binding>) {
    if bindings == keys::defaults(cmd, settings.play_key) {
        keymap.remove(cmd.spec().id);
    } else {
        keymap.insert(cmd.spec().id.to_owned(), bindings.into_iter().map(Binding::store).collect());
    }
}

impl KeyPage {
    pub(super) fn matches(query: &str) -> bool {
        COMMANDS.iter().any(|spec| found(spec.cmd, query))
    }

    fn assign(&mut self, draft: &mut Settings, cmd: Cmd, slot: Option<usize>, binding: Binding) {
        let mut list = keys::resolve(&draft.keymap, cmd, draft.play_key);
        list.retain(|b| *b != binding);
        match slot {
            Some(i) if i < list.len() => list[i] = binding,
            _ => list.push(binding),
        }
        let mut map = std::mem::take(&mut draft.keymap);
        store(&mut map, draft, cmd, list);
        draft.keymap = map;
    }

    fn owner(draft: &Settings, cmd: Cmd, binding: Binding) -> Option<Cmd> {
        let scope = cmd.spec().scope;
        COMMANDS
            .iter()
            .filter(|spec| spec.cmd != cmd && spec.scope.overlaps(scope))
            .find(|spec| keys::resolve(&draft.keymap, spec.cmd, draft.play_key).contains(&binding))
            .map(|spec| spec.cmd)
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, draft: &mut Settings, query: &str) {
        // The recorder takes the keys before any field or the dialog itself sees them.
        if self.recording.is_some() || self.listening {
            let pressed = ui.input_mut(keys::record);
            ui.ctx().request_repaint();
            if let Some(binding) = pressed {
                let escape = binding == Binding::new(egui::Modifiers::NONE, egui::Key::Escape);
                if self.listening {
                    self.listening = false;
                    self.by_key = (!escape).then_some(binding);
                } else if let Some((cmd, slot)) = self.recording.take()
                    && !escape
                {
                    match Self::owner(draft, cmd, binding) {
                        Some(owner) => self.conflict = Some((cmd, slot, binding, owner)),
                        None => self.assign(draft, cmd, slot, binding),
                    }
                }
            }
        }
        ui.horizontal(|ui| {
            theme::section_bar(ui, icon::KEYBOARD, t("keys.title"));
        });
        ui.horizontal_wrapped(|ui| {
            let label = match (&self.by_key, self.listening) {
                (_, true) => t("keys.press").to_owned(),
                (Some(binding), _) => tf("keys.showing", &[("keys", &binding.label())]),
                _ => t("keys.find_by_key").to_owned(),
            };
            if ui.add(egui::Button::selectable(self.listening || self.by_key.is_some(), label)).clicked() {
                self.recording = None;
                if self.by_key.take().is_none() {
                    self.listening = !self.listening;
                }
            }
            if ui.add_enabled(!draft.keymap.is_empty(), egui::Button::new(t("keys.reset_all"))).clicked() {
                draft.keymap.clear();
                self.conflict = None;
            }
        });
        if let Some((cmd, slot, binding, owner)) = self.conflict {
            egui::Frame::new().fill(theme::SURFACE).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                let text = tf("keys.conflict", &[("keys", &binding.label()), ("owner", &owner.label()), ("command", &cmd.label())]);
                ui.add(egui::Label::new(RichText::new(text).color(theme::WARN)).wrap());
                ui.horizontal(|ui| {
                    if ui.button(t("keys.take_over")).clicked() {
                        let mut rest = keys::resolve(&draft.keymap, owner, draft.play_key);
                        rest.retain(|b| *b != binding);
                        let mut map = std::mem::take(&mut draft.keymap);
                        store(&mut map, draft, owner, rest);
                        draft.keymap = map;
                        self.assign(draft, cmd, slot, binding);
                        self.conflict = None;
                    }
                    if ui.button(t("keys.keep_both")).on_hover_text(t("keys.keep_both_hint")).clicked() {
                        self.assign(draft, cmd, slot, binding);
                        self.conflict = None;
                    }
                    if ui.button(t("common.cancel")).clicked() {
                        self.conflict = None;
                    }
                });
            });
        }
        let mut change: Option<(Cmd, Option<Vec<Binding>>)> = None;
        for category in Category::ALL {
            let rows: Vec<_> = COMMANDS
                .iter()
                .filter(|spec| spec.category == category && (query.is_empty() || found(spec.cmd, query)))
                .map(|spec| (spec, keys::resolve(&draft.keymap, spec.cmd, draft.play_key)))
                .filter(|(_, bindings)| self.by_key.is_none_or(|key| bindings.contains(&key)))
                .collect();
            if rows.is_empty() {
                continue;
            }
            ui.add_space(5.);
            theme::subsection(ui, category.label());
            for (spec, bindings) in rows {
                let cmd = spec.cmd;
                ui.push_id(spec.id, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.;
                        let changed = draft.keymap.contains_key(spec.id);
                        let width = (ui.available_width() * 0.46).max(90.);
                        let ink = if changed { theme::ACCENT_HOVER } else { theme::TEXT };
                        ui.allocate_ui_with_layout(egui::vec2(width, 23.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(width);
                            ui.add(egui::Label::new(RichText::new(cmd.label()).color(ink)).truncate()).on_hover_text(format!(
                                "{}\n{}",
                                cmd.label(),
                                spec.scope.label()
                            ));
                        });
                        for (i, binding) in bindings.iter().enumerate() {
                            let recording = self.recording == Some((cmd, Some(i)));
                            let text = if recording { t("keys.press").to_owned() } else { binding.label() };
                            let clash = Self::owner(draft, cmd, *binding);
                            let mut text = RichText::new(text).monospace().size(12.);
                            if clash.is_some() {
                                text = text.color(theme::WARN);
                            }
                            let chip = ui.add(egui::Button::selectable(recording, text).stroke((1., theme::INPUT_BORDER)));
                            let hint =
                                clash.map_or_else(|| t("keys.change").to_owned(), |other| tf("keys.also", &[("command", &other.label())]));
                            if chip.on_hover_text(hint).clicked() {
                                self.recording = if recording { None } else { Some((cmd, Some(i))) };
                                self.listening = false;
                            }
                            if theme::icon_button_sized(ui, icon::CLOSE, false, t("keys.remove"), 16.).clicked() {
                                let mut rest = bindings.clone();
                                rest.remove(i);
                                change = Some((cmd, Some(rest)));
                            }
                        }
                        let adding = self.recording == Some((cmd, None));
                        if adding {
                            ui.label(RichText::new(t("keys.press")).color(theme::ACCENT));
                        }
                        if theme::icon_button_sized(ui, icon::PLUS, adding, t("keys.add"), 20.).clicked() {
                            self.recording = if adding { None } else { Some((cmd, None)) };
                            self.listening = false;
                        }
                        if changed && theme::icon_button_sized(ui, icon::UNDO, false, t("keys.reset"), 20.).clicked() {
                            change = Some((cmd, None));
                        }
                    });
                });
            }
        }
        match change {
            Some((cmd, Some(rest))) => {
                let mut map = std::mem::take(&mut draft.keymap);
                store(&mut map, draft, cmd, rest);
                draft.keymap = map;
            }
            Some((cmd, None)) => {
                draft.keymap.remove(cmd.spec().id);
            }
            None => {}
        }
        ui.add_space(6.);
        ui.add(egui::Label::new(RichText::new(t("keys.note")).small().color(theme::TEXT_DIM)).wrap());
    }
}

fn found(cmd: Cmd, query: &str) -> bool {
    let spec = cmd.spec();
    crate::i18n::Lang::ALL.iter().any(|lang| crate::i18n::t_in(*lang, spec.label).to_lowercase().contains(query))
        || keys::bindings(cmd).iter().any(|b| b.label().to_lowercase().contains(query))
        || spec.category.label().to_lowercase().contains(query)
}
